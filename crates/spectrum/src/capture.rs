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
//! from a second once a child has delivered sound. The first exit of a
//! streak is a warning with its status; the sound coming back is said too.
//!
//! The bytes are framed here, one carry per child: a partial frame left by
//! a child that died belongs to no other child's stream.

use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::frames::Frames;

/// What to run, and how long to wait before running it again.
#[derive(Debug, Clone)]
pub(crate) struct Spawn {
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
    /// A child has exited since sound last came: the warning is said.
    failing: bool,
    /// The partial frame the current child's last read ended in.
    frames: Frames,
    /// Children started, and tries at starting one.
    pub(crate) starts: u32,
    pub(crate) attempts: u32,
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
            failing: false,
            frames: Frames::default(),
            starts: 0,
            attempts: 0,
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
        self.attempts += 1;
        match self.start() {
            Ok(child) => {
                self.starts += 1;
                self.child = Some(child);
                self.frames = Frames::default();
                self.next = None;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                log::warn!(
                    "spectrum: no {} on PATH, so no spectrum this run",
                    self.program()
                );
                self.missing = true;
            }
            Err(e) => {
                log::warn!("spectrum: could not start {}: {e}", self.program());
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

    /// Waits up to [`POLL`] for the child's sound and appends what is
    /// there to `out` as mono samples, using `buf` for the bytes. A child
    /// that has exited is reaped and its restart scheduled.
    pub fn read(&mut self, buf: &mut [u8], out: &mut Vec<f32>) {
        let Some(child) = self.child.as_mut() else {
            std::thread::sleep(POLL);
            return;
        };
        let Some(stdout) = child.stdout.as_mut() else {
            // Never: stdout is piped at the spawn. Reap rather than spin.
            self.reap();
            return;
        };
        let mut fd = libc::pollfd {
            fd: stdout.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, for the length given.
        let ready = unsafe { libc::poll(&mut fd, 1, POLL.as_millis() as libc::c_int) };
        if ready == 0
            || (ready < 0 && std::io::Error::last_os_error().kind() == ErrorKind::Interrupted)
        {
            return;
        }
        if ready < 0 {
            self.reap();
            return;
        }
        match stdout.read(buf) {
            // The child exited, or its pipe broke: reap it, try again later.
            Ok(0) | Err(_) => self.reap(),
            Ok(n) => {
                self.backoff = self.spawn.first;
                if self.failing {
                    self.failing = false;
                    log::info!("spectrum: {} is delivering sound again", self.program());
                }
                self.frames.push(&buf[..n], out);
            }
        }
    }

    /// The child is gone or broken: kill and wait for it, say so if it is
    /// the first of a streak, and schedule the next.
    fn reap(&mut self) {
        let status = self.child.take().map(|mut child| {
            let _ = child.kill();
            child.wait()
        });
        let wait = self.backoff;
        self.schedule_restart();
        if !self.failing {
            self.failing = true;
            let how = match status {
                Some(Ok(status)) => status.to_string(),
                Some(Err(e)) => format!("could not be waited for: {e}"),
                None => "is gone".into(),
            };
            log::warn!(
                "spectrum: {} stopped ({how}); starting it again in {wait:?}, doubling to {:?}",
                self.program(),
                self.spawn.max
            );
        }
    }

    fn program(&self) -> std::borrow::Cow<'_, str> {
        self.spawn.program.to_string_lossy()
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
