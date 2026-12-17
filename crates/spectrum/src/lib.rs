//! The spectrum of what the speakers play: one level a frequency band,
//! with peaks, for a picture that rises with the music.
//!
//! The sound is the monitor of PipeWire's default sink, the tap a desktop
//! visualiser uses, read through `pw-record` as a child process. A worker
//! thread turns it into band levels: two windowed FFTs (a long one for the
//! bass, a short one for the rest), bands spaced evenly in log frequency, a
//! gate for silence, a tilt toward the treble, and an auto-gain so the
//! picture does not depend on the volume. The latest levels wait under a
//! mutex. [`Analyzer::read`] takes them and moves the bars, peaks and
//! presence to the time it is handed, so the motion is the same at any
//! frame rate.
//!
//! ```no_run
//! use spectrum::{Analyzer, Frame, Settings, Source};
//! let mut analyzer = Analyzer::start(Settings::default(), Source::Capture)?;
//! analyzer.listen(true);
//! let mut frame = Frame::default();
//! // Once a frame, with the seconds on the caller's clock:
//! # let now = 0.0;
//! analyzer.read(now, &mut frame);
//! println!("{:?} {:?} {}", frame.levels, frame.peaks, frame.presence);
//! # Ok::<(), spectrum::Error>(())
//! ```
//!
//! The crate knows nothing of what shows the result: no graphics. Its
//! dependencies are `rustfft`, `libc` and `log`.

#![warn(missing_docs)]

mod analysis;
mod capture;
mod frames;
mod motion;
mod synth;
#[cfg(test)]
mod tests;

pub use synth::{Synth, UnknownSynth};

use std::fmt;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use analysis::{Analysis, HOP, RATE, Raw};
use capture::{Capture, Spawn};
use frames::Frames;
use motion::Motion;
use synth::Generator;

/// How the sound is turned into bands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// How many bands, 96 unless told otherwise, and at least 1.
    pub bands: usize,
    /// Decibels an octave added above 1 kHz and taken away below it, so the
    /// treble, which music has less of, still lights.
    pub tilt: f32,
    /// How many decibels below the loudest band still show.
    pub range: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            bands: 96,
            tilt: 4.5,
            range: 40.0,
        }
    }
}

/// Where the sound comes from.
pub enum Source {
    /// What the speakers play: `pw-record` on the default sink's monitor.
    Capture,
    /// A synthetic sound, made in real time.
    Synth(Synth),
    /// Raw f32 stereo at 48 kHz, as `pw-record` writes it, read as fast as
    /// it comes. Reads block, so [`Analyzer::listen`] and dropping wait
    /// for the next read to return.
    Reader(Box<dyn Read + Send>),
}

/// What the worker is started on: a [`Source`], or, in the tests, a
/// stand-in command for `pw-record` with a backoff of its own.
enum Input {
    Source(Source),
    #[cfg(test)]
    Command(Spawn),
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Capture => f.write_str("Capture"),
            Source::Synth(s) => write!(f, "Synth({s:?})"),
            Source::Reader(_) => f.write_str("Reader"),
        }
    }
}

/// The bands as of a moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    /// Each band's level, 0 to 1, low frequencies first.
    pub levels: Vec<f32>,
    /// Each band's peak, at or above its level.
    pub peaks: Vec<f32>,
    /// Each band's peak that landed since the last read (the level turned
    /// down from it), at the height it was thrown to; 0 for the rest.
    pub hits: Vec<f32>,
    /// How much to show it all, 0 to 1: in with the music, out with the
    /// silence.
    pub presence: f32,
    /// Whether there is sound now: listening, and the latest analysis
    /// passed the gate. Its fall is the moment the music stops.
    pub sound: bool,
}

/// What can go wrong.
#[derive(Debug)]
pub enum Error {
    /// The worker thread could not be started.
    Thread(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Thread(e) => write!(f, "worker thread: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Thread(e) => Some(e),
        }
    }
}

/// What the worker publishes.
#[derive(Debug, Default)]
struct Latest {
    raw: Raw,
    generation: u64,
    /// The capture child, and how many have been started.
    child: Option<u32>,
    starts: u32,
    /// Every frame published, with the child that made it: what a test
    /// needs to see a child's very first frame.
    #[cfg(test)]
    history: Vec<(u32, Raw)>,
}

impl Latest {
    /// Bands of nothing: no levels, no sound.
    fn quiet(&mut self) {
        self.raw.levels.fill(0.0);
        self.raw.signal = false;
    }
}

enum Control {
    Listen(bool),
    Stop,
}

/// Reads the sound on a thread of its own and keeps the latest bands.
///
/// It is `Send + Sync`, so it can live in a resource. [`Analyzer::read`]
/// copies the latest bands from under a mutex and never waits on the sound.
/// Nothing is captured until [`Analyzer::listen`] says so. Dropping it stops
/// the capture and the thread.
pub struct Analyzer {
    latest: Arc<Mutex<Latest>>,
    control: Sender<Control>,
    listening: AtomicBool,
    worker: Option<JoinHandle<()>>,
    motion: Motion,
    raw: Raw,
}

const _: () = {
    const fn shareable<T: Send + Sync>() {}
    shareable::<Analyzer>();
};

impl Analyzer {
    /// Starts the worker thread for `source`. Fails only when there is no
    /// thread to be had; a capture that cannot start is a warning in the log
    /// and bands of nothing.
    pub fn start(settings: Settings, source: Source) -> Result<Self, Error> {
        Self::launch(settings, Input::Source(source))
    }

    fn launch(settings: Settings, input: Input) -> Result<Self, Error> {
        let bands = settings.bands.max(1);
        let latest = Arc::new(Mutex::new(Latest {
            raw: Raw {
                levels: vec![0.0; bands],
                signal: false,
            },
            ..Latest::default()
        }));
        let (control, rx) = mpsc::channel();
        let shared = Arc::clone(&latest);
        let worker = std::thread::Builder::new()
            .name("spectrum".into())
            .spawn(move || work(settings, input, rx, shared))
            .map_err(Error::Thread)?;
        Ok(Self {
            latest,
            control,
            listening: AtomicBool::new(false),
            worker: Some(worker),
            motion: Motion::default(),
            raw: Raw {
                levels: vec![0.0; bands],
                signal: false,
            },
        })
    }

    /// Capture on or off. Idempotent: on twice is one capture. Off stops the
    /// child.
    pub fn listen(&self, on: bool) {
        if self.listening.swap(on, Ordering::Relaxed) != on {
            let _ = self.control.send(Control::Listen(on));
        }
    }

    /// Whether it was last asked to listen.
    pub fn listening(&self) -> bool {
        self.listening.load(Ordering::Relaxed)
    }

    /// The bands as of `now`, seconds on the caller's clock, written into
    /// `frame`. Never waits on the sound. With capture off, the levels and
    /// peaks are 0 and the presence goes out.
    pub fn read(&mut self, now: f32, frame: &mut Frame) {
        {
            let latest = lock(&self.latest);
            self.raw.levels.clone_from(&latest.raw.levels);
            self.raw.signal = latest.raw.signal;
        }
        let listening = self.listening.load(Ordering::Relaxed);
        self.motion
            .update(now, &self.raw.levels, self.raw.signal, listening);
        frame.levels.clear();
        frame.levels.extend_from_slice(self.motion.levels());
        frame.peaks.clear();
        frame.peaks.extend_from_slice(self.motion.peaks());
        frame.hits.clear();
        frame.hits.extend_from_slice(self.motion.hits());
        frame.presence = self.motion.presence();
        frame.sound = self.motion.sound();
    }

    /// A counter that moves with every analysis, a hundred a second while
    /// there is sound to analyse.
    pub fn generation(&self) -> u64 {
        lock(&self.latest).generation
    }

    /// The capture child's process id, while there is one.
    #[cfg(test)]
    fn child(&self) -> Option<u32> {
        lock(&self.latest).child
    }

    /// How many capture children have been started.
    #[cfg(test)]
    fn starts(&self) -> u32 {
        lock(&self.latest).starts
    }
}

impl fmt::Debug for Analyzer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Analyzer")
            .field("listening", &self.listening.load(Ordering::Relaxed))
            .field("generation", &self.generation())
            .finish_non_exhaustive()
    }
}

impl Drop for Analyzer {
    fn drop(&mut self) {
        let _ = self.control.send(Control::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn lock(latest: &Mutex<Latest>) -> MutexGuard<'_, Latest> {
    latest
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The feed the worker reads from.
enum Feed {
    Capture(Capture),
    Synth(Generator, Option<Instant>),
    Reader(Box<dyn Read + Send>, Frames, bool),
}

/// The worker: waits to be told to listen, then reads, analyses and
/// publishes until told otherwise.
fn work(settings: Settings, input: Input, rx: Receiver<Control>, latest: Arc<Mutex<Latest>>) {
    let mut analysis = Analysis::new(settings.bands, settings.tilt, settings.range);
    let mut feed = match input {
        Input::Source(Source::Capture) => Feed::Capture(Capture::new(Spawn::pw_record())),
        Input::Source(Source::Synth(synth)) => Feed::Synth(Generator::new(synth), None),
        Input::Source(Source::Reader(reader)) => Feed::Reader(reader, Frames::default(), false),
        #[cfg(test)]
        Input::Command(spawn) => Feed::Capture(Capture::new(spawn)),
    };
    let mut on = false;
    // The child whose sound the analysis holds: a new one starts it clean.
    let mut heard_from = 0;
    let mut bytes = vec![0u8; 16 * 1024];
    let mut mono = Vec::with_capacity(4096);
    loop {
        // What we are told: everything waiting, or, while off, the next word.
        let word = if on {
            match rx.try_recv() {
                Ok(word) => Some(word),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Control::Stop),
            }
        } else {
            Some(rx.recv().unwrap_or(Control::Stop))
        };
        match word {
            Some(Control::Stop) => {
                stop(&mut feed, &latest);
                return;
            }
            Some(Control::Listen(want)) => {
                if !want {
                    stop(&mut feed, &latest);
                }
                on = want;
                continue;
            }
            None => {}
        }

        mono.clear();
        match &mut feed {
            Feed::Capture(capture) => {
                capture.ensure();
                if capture.starts != heard_from {
                    // Every new child, a respawn after a crash included.
                    analysis.reset();
                    heard_from = capture.starts;
                }
                publish(capture, &latest);
                capture.read(&mut bytes, &mut mono);
                publish(capture, &latest);
            }
            Feed::Synth(generator, next) => {
                // A hop's worth every hop's time, on the wall clock.
                let at = *next.get_or_insert_with(Instant::now);
                let now = Instant::now();
                if at > now {
                    std::thread::sleep(at - now);
                }
                generator.fill(HOP, &mut mono);
                *next = Some(at + Duration::from_secs_f32(HOP as f32 / RATE));
            }
            Feed::Reader(reader, frames, done) => {
                if *done {
                    std::thread::sleep(Duration::from_millis(50));
                } else {
                    match reader.read(&mut bytes) {
                        Ok(0) | Err(_) => *done = true,
                        Ok(n) => frames.push(&bytes[..n], &mut mono),
                    }
                }
            }
        }
        if !mono.is_empty() {
            analysis.push(&mono, |raw| {
                let mut l = lock(&latest);
                l.raw.clone_from(raw);
                l.generation += 1;
                #[cfg(test)]
                {
                    let starts = l.starts;
                    l.history.push((starts, raw.clone()));
                }
            });
        }
    }
}

/// Says which child is up and how many have been; and with none, leaves
/// bands of nothing, so what the last one heard does not stand as sound
/// until the next one starts.
fn publish(capture: &Capture, latest: &Mutex<Latest>) {
    let child = capture.pid();
    let mut l = lock(latest);
    (l.child, l.starts) = (child, capture.starts);
    if child.is_none() && l.raw.signal {
        l.quiet();
    }
}

/// Stops the feed and leaves bands of nothing behind it.
fn stop(feed: &mut Feed, latest: &Mutex<Latest>) {
    match feed {
        Feed::Capture(capture) => capture.stop(),
        Feed::Synth(_, next) => *next = None,
        Feed::Reader(..) => {}
    }
    let mut l = lock(latest);
    l.child = None;
    l.quiet();
}
