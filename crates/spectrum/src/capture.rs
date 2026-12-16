//! The capture: `pw-record` reading the monitor of PipeWire's default sink,
//! as a child process whose stdout is the sound.
//!
//! The child must never outlive the program. Stopping kills it and waits
//! for it; a crash or a `kill -9` of the program takes it too, by the death
//! signal the child asks the kernel for before it runs. That signal is tied
//! to the thread that spawned the child, not the process, so every spawn
//! comes from the analyzer's one long-lived worker thread.
//!
//! A child that exits on its own (PipeWire restarted, say) is started again
//! after a backoff that doubles from a second to thirty, and starts again
//! from a second once a child has delivered sound.

use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// What to run, and how long to wait before running it again.
#[derive(Debug, Clone)]
pub struct Spawn {
    /// The program, found on PATH.
    pub program: OsString,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// The first wait before a restart.
    pub first: Duration,
    /// The longest.
    pub max: Duration,
}

impl Spawn {
    /// `pw-record` on the default sink's monitor: f32 stereo at 48 kHz,
    /// raw, to stdout.
    pub fn pw_record() -> Self {
        let args = [
            "-P",
            "{ stream.capture.sink = true }",
            "--format",
            "f32",
            "--rate",
            "48000",
            "--channels",
            "2",
            "--latency",
            "20ms",
            "--raw",
            "-",
        ];
        Self {
            program: "pw-record".into(),
            args: args.iter().map(OsString::from).collect(),
            first: Duration::from_secs(1),
            max: Duration::from_secs(30),
        }
    }
}

/// How long one [`Capture::read`] waits for the child to say something.
const POLL: Duration = Duration::from_millis(50);

/// The child, and when to start the next one.
#[derive(Debug)]
pub struct Capture {
    spawn: Spawn,
    child: Option<Child>,
    backoff: Duration,
    /// Not before this, when the last child exited on its own.
    next: Option<Instant>,
    /// The program is not there: off for the run.
    missing: bool,
    /// When each child was started: for the tests, through the analyzer.
    pub(crate) started: Vec<Instant>,
}

/// What one read got.
pub enum Got {
    /// This many bytes.
    Bytes(usize),
    /// Nothing yet, or no child to read.
    Nothing,
}

impl Capture {
    /// A capture that has not started.
    pub fn new(spawn: Spawn) -> Self {
        let backoff = spawn.first;
        Self {
            spawn,
            child: None,
            backoff,
            next: None,
            missing: false,
            started: Vec::new(),
        }
    }

    /// The child's process id, while there is one.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// Starts a child if there is none and the backoff allows.
    pub fn ensure(&mut self) {
        if self.child.is_some() || self.missing || self.next.is_some_and(|at| Instant::now() < at) {
            return;
        }
        match self.start() {
            Ok(child) => {
                self.started.push(Instant::now());
                self.child = Some(child);
                self.next = None;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                log::warn!(
                    "spectrum: no {} on PATH, so no spectrum this run",
                    self.spawn.program.to_string_lossy()
                );
                self.missing = true;
            }
            Err(e) => {
                log::warn!(
                    "spectrum: could not start {}: {e}",
                    self.spawn.program.to_string_lossy()
                );
                self.schedule_restart();
            }
        }
    }

    fn start(&self) -> std::io::Result<Child> {
        let parent = std::process::id();
        let mut command = Command::new(&self.spawn.program);
        command
            .args(&self.spawn.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // SAFETY: between fork and exec, only async-signal-safe calls:
        // prctl, getppid, _exit.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // The parent may have died before the signal was asked for.
                if libc::getppid() as u32 != parent {
                    libc::_exit(0);
                }
                Ok(())
            });
        }
        command.spawn()
    }

    /// Kills the child, if any, and waits for it. The backoff is cleared:
    /// a stop asked for is not a failure.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.next = None;
        self.backoff = self.spawn.first;
    }

    /// Waits up to [`POLL`] for the child's sound and reads what is there
    /// into `buf`. A child that has exited is reaped and its restart
    /// scheduled.
    pub fn read(&mut self, buf: &mut [u8]) -> Got {
        let Some(child) = self.child.as_mut() else {
            std::thread::sleep(POLL);
            return Got::Nothing;
        };
        let Some(stdout) = child.stdout.as_mut() else {
            return Got::Nothing;
        };
        let mut fd = libc::pollfd {
            fd: stdout.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, for the length given.
        let ready = unsafe { libc::poll(&mut fd, 1, POLL.as_millis() as libc::c_int) };
        if ready <= 0 {
            return Got::Nothing;
        }
        match stdout.read(buf) {
            Ok(0) | Err(_) => {
                // The child exited, or its pipe broke: reap it, try again later.
                if let Some(mut child) = self.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                self.schedule_restart();
                Got::Nothing
            }
            Ok(n) => {
                self.backoff = self.spawn.first;
                Got::Bytes(n)
            }
        }
    }

    fn schedule_restart(&mut self) {
        self.next = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(self.spawn.max);
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}
