//! Synthetic sound, made in real time: for working on the picture with no
//! music, and for checking it against a known input.

use crate::analysis::{F_HI, F_LO, RATE};

/// A sound to make in place of the capture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Synth {
    /// A sine at this many hertz, at half of full scale.
    Tone(f32),
    /// A sine sweeping from 40 Hz to 16 kHz over eight seconds, evenly in
    /// log frequency, again and again.
    Sweep,
    /// Pink noise: equal energy an octave, as music roughly is.
    Pink,
    /// Nothing.
    Silence,
    /// Pink noise for six seconds, then four of silence, again and again:
    /// the music stopping and starting.
    Pulse,
}

impl Synth {
    /// The names a synthetic sound goes by, for a message.
    pub const NAMES: &'static str = "tone=HZ, sweep, pink, pulse or silence";
}

/// A name that is no synthetic sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownSynth(pub String);

impl std::fmt::Display for UnknownSynth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} is not {}", self.0, Synth::NAMES)
    }
}

impl std::error::Error for UnknownSynth {}

impl std::str::FromStr for Synth {
    type Err = UnknownSynth;

    /// A synthetic sound by its name: `tone=HZ`, `sweep`, `pink`, `pulse`
    /// or `silence`.
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "sweep" => Ok(Synth::Sweep),
            "pink" => Ok(Synth::Pink),
            "pulse" => Ok(Synth::Pulse),
            "silence" => Ok(Synth::Silence),
            _ => name
                .strip_prefix("tone=")
                .and_then(|hz| hz.parse().ok())
                .map(Synth::Tone)
                .ok_or_else(|| UnknownSynth(name.into())),
        }
    }
}

/// A pulse's sound and its silence, in seconds.
const PULSE_ON: f32 = 6.0;
const PULSE_OFF: f32 = 4.0;

/// How long one sweep takes, in seconds.
const SWEEP: f32 = 8.0;

/// A [`Synth`] running.
#[derive(Debug)]
pub struct Generator {
    synth: Synth,
    /// Frames made so far.
    at: u64,
    phase: f32,
    seed: u32,
    /// Paul Kellet's pink filter state.
    pink: [f32; 7],
}

impl Generator {
    /// A generator at its start.
    pub fn new(synth: Synth) -> Self {
        Self {
            synth,
            at: 0,
            phase: 0.0,
            seed: 0x1234_5678,
            pink: [0.0; 7],
        }
    }

    /// The next `count` mono samples.
    pub fn fill(&mut self, count: usize, out: &mut Vec<f32>) {
        for _ in 0..count {
            let t = self.at as f32 / RATE;
            self.at += 1;
            let s = match self.synth {
                Synth::Tone(hz) => self.sine(hz),
                Synth::Sweep => {
                    let (lo, hi) = (F_LO.ln(), F_HI.ln());
                    let hz = (lo + (hi - lo) * (t % SWEEP) / SWEEP).exp();
                    self.sine(hz)
                }
                Synth::Pink => self.pink(),
                Synth::Silence => 0.0,
                Synth::Pulse => {
                    let noise = self.pink();
                    if t % (PULSE_ON + PULSE_OFF) < PULSE_ON {
                        noise
                    } else {
                        0.0
                    }
                }
            };
            out.push(s);
        }
    }

    fn sine(&mut self, hz: f32) -> f32 {
        self.phase = (self.phase + std::f32::consts::TAU * hz / RATE) % std::f32::consts::TAU;
        0.5 * self.phase.sin()
    }

    fn pink(&mut self) -> f32 {
        self.seed = self
            .seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let white = (self.seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0;
        let b = &mut self.pink;
        b[0] = 0.99886 * b[0] + white * 0.0555179;
        b[1] = 0.99332 * b[1] + white * 0.0750759;
        b[2] = 0.96900 * b[2] + white * 0.153852;
        b[3] = 0.86650 * b[3] + white * 0.3104856;
        b[4] = 0.55000 * b[4] + white * 0.5329522;
        b[5] = -0.7616 * b[5] - white * 0.0168980;
        let pink = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + white * 0.5362;
        b[6] = white * 0.115926;
        pink * 0.11
    }
}
