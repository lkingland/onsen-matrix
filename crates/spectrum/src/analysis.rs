//! From samples to band levels: the part that is a pure function of the
//! sound. Two windowed FFTs over a ring of the last samples, log-spaced
//! bands, a gate for silence, decibels with a tilt toward the treble, and an
//! auto-gain that makes the picture independent of the volume knob.
//!
//! Time here is counted in samples, never read from a clock: an analysis
//! runs every [`HOP`] frames, and the ceiling falls by the samples that
//! passed. So a test that feeds a second of sound gets the same answer
//! however fast it is fed.

use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

/// Frames a second: what `pw-record` is asked for, and what the synthetic
/// sources make.
pub const RATE: f32 = 48_000.0;
/// The long window, for the bass: 8192 samples, 5.9 Hz a bin.
pub const LONG: usize = 8192;
/// The short window, for the rest: 2048 samples, 23 Hz a bin, 43 ms.
pub const SHORT: usize = 2048;
/// An analysis every this many frames: 10 ms.
pub const HOP: usize = 480;
/// Bands centred below this many hertz read the long window.
pub const SPLIT: f32 = 300.0;
/// The lowest band's centre, in hertz.
pub const F_LO: f32 = 40.0;
/// The highest band's centre, in hertz.
pub const F_HI: f32 = 16_000.0;
/// A frame whose loudest band (before the tilt) is below this, in dB, is
/// silence.
pub const GATE: f32 = -55.0;
/// How fast the ceiling comes down, in dB a second.
pub const CEIL_FALL: f32 = 3.0;
/// The ceiling never goes below this, in dB, so a quiet passage is not blown
/// up to full height.
pub const CEIL_MIN: f32 = -40.0;
/// The tilt pivots here, in hertz.
const TILT_PIVOT: f32 = 1000.0;

/// The bands: centres spaced evenly in log frequency, each with its edges
/// halfway (in log frequency) to its neighbours.
#[derive(Debug, Clone)]
pub struct Bands {
    /// Each band's centre, in hertz, low to high.
    pub centres: Vec<f32>,
    /// Each band's lower and upper edge, in hertz.
    pub edges: Vec<(f32, f32)>,
}

impl Bands {
    /// `count` bands from [`F_LO`] to [`F_HI`]; at least one.
    pub fn new(count: usize) -> Self {
        let count = count.max(1);
        let (lo, hi) = (F_LO.ln(), F_HI.ln());
        let step = if count > 1 {
            (hi - lo) / (count - 1) as f32
        } else {
            hi - lo
        };
        let centres: Vec<f32> = (0..count)
            .map(|i| {
                if count > 1 {
                    (lo + step * i as f32).exp()
                } else {
                    ((lo + hi) / 2.0).exp()
                }
            })
            .collect();
        let half = (step / 2.0).exp();
        let edges = centres.iter().map(|&c| (c / half, c * half)).collect();
        Self { centres, edges }
    }

    /// How many bands.
    pub fn len(&self) -> usize {
        self.centres.len()
    }
}

/// One analysis: a level 0 to 1 for each band, and whether the sound passed
/// the gate.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Raw {
    /// Each band's level, 0 to 1, after the gate, the tilt and the gain.
    pub levels: Vec<f32>,
    /// The loudest band was above [`GATE`].
    pub signal: bool,
}

/// The running analysis: the ring of samples, the FFT plans and the ceiling.
pub struct Analysis {
    bands: Bands,
    tilt: f32,
    range: f32,
    ring: Vec<f32>,
    /// Where the next sample goes in the ring.
    head: usize,
    /// Frames since the last analysis.
    since: usize,
    long: Spectrum,
    short: Spectrum,
    /// The auto-gain's ceiling, in tilted dB.
    ceiling: f32,
}

/// One window's FFT, its window, and the magnitudes it last produced.
struct Spectrum {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// The window's sum over two: dividing a bin by it makes a full-scale
    /// sine read 1, which is 0 dB.
    scale: f32,
    buffer: Vec<Complex<f32>>,
    magnitudes: Vec<f32>,
}

impl Spectrum {
    fn new(planner: &mut FftPlanner<f32>, size: usize) -> Self {
        let window: Vec<f32> = (0..size)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos())
            .collect();
        let scale = window.iter().sum::<f32>() / 2.0;
        Self {
            fft: planner.plan_fft_forward(size),
            window,
            scale,
            buffer: vec![Complex::default(); size],
            magnitudes: vec![0.0; size / 2 + 1],
        }
    }

    /// Hertz a bin.
    fn bin_width(&self) -> f32 {
        RATE / self.window.len() as f32
    }

    /// The magnitudes of the last `window.len()` samples of `ordered`.
    fn run(&mut self, ordered: &[f32]) {
        let size = self.window.len();
        let samples = &ordered[ordered.len() - size..];
        for ((b, &s), &w) in self.buffer.iter_mut().zip(samples).zip(&self.window) {
            *b = Complex::new(s * w, 0.0);
        }
        self.fft.process(&mut self.buffer);
        for (m, b) in self.magnitudes.iter_mut().zip(&self.buffer) {
            *m = b.norm() / self.scale;
        }
    }

    /// A band's magnitude: the largest bin between its edges, or, for a band
    /// narrower than a bin, the magnitude interpolated at its centre.
    fn band(&self, centre: f32, (lo, hi): (f32, f32)) -> f32 {
        let width = self.bin_width();
        let first = (lo / width).ceil() as usize;
        let last = ((hi / width).ceil() as usize).min(self.magnitudes.len());
        if first < last {
            return self.magnitudes[first..last]
                .iter()
                .copied()
                .fold(0.0, f32::max);
        }
        let at = centre / width;
        let i = (at.floor() as usize).min(self.magnitudes.len() - 2);
        let t = at - i as f32;
        self.magnitudes[i] * (1.0 - t) + self.magnitudes[i + 1] * t
    }
}

impl Analysis {
    /// An analysis of `bands` bands, `tilt` dB an octave about 1 kHz, the
    /// levels spread over `range` dB below the ceiling.
    pub fn new(bands: usize, tilt: f32, range: f32) -> Self {
        let mut planner = FftPlanner::new();
        Self {
            bands: Bands::new(bands),
            tilt,
            range: range.max(1.0),
            ring: vec![0.0; LONG],
            head: 0,
            since: 0,
            long: Spectrum::new(&mut planner, LONG),
            short: Spectrum::new(&mut planner, SHORT),
            ceiling: CEIL_MIN,
        }
    }

    /// Forgets the sound so far, for a new source of it (Hamr#1046): the ring
    /// back to silence and the hop count to its start, so no window of the
    /// new sound holds the old. The ceiling is kept: it is the auto-gain's
    /// memory of how loud the music runs, not sound, and it falls by
    /// [`CEIL_FALL`] on its own; clearing it would show quiet music at full
    /// height after every pause. The FFTs' buffers are rewritten whole on
    /// every analysis, so nothing in them carries.
    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.head = 0;
        self.since = 0;
    }

    /// Takes mono samples; every [`HOP`] of them, analyses the last
    /// [`LONG`] and calls `each` with the result.
    pub fn push(&mut self, mono: &[f32], mut each: impl FnMut(&Raw)) {
        let mut raw = Raw::default();
        for &s in mono {
            self.ring[self.head] = s;
            self.head = (self.head + 1) % LONG;
            self.since += 1;
            if self.since >= HOP {
                self.since = 0;
                self.analyse(&mut raw);
                each(&raw);
            }
        }
    }

    fn analyse(&mut self, raw: &mut Raw) {
        // The ring in order, oldest first.
        let mut ordered = Vec::with_capacity(LONG);
        ordered.extend_from_slice(&self.ring[self.head..]);
        ordered.extend_from_slice(&self.ring[..self.head]);
        self.long.run(&ordered);
        self.short.run(&ordered);

        let count = self.bands.len();
        raw.levels.clear();
        raw.levels.resize(count, 0.0);
        let decibels: Vec<f32> = (0..count)
            .map(|i| {
                let (centre, edges) = (self.bands.centres[i], self.bands.edges[i]);
                let window = if centre < SPLIT {
                    &self.long
                } else {
                    &self.short
                };
                20.0 * window.band(centre, edges).max(1e-9).log10()
            })
            .collect();

        // The gate: before any tilt, so faint noise lifted by the tilt
        // cannot pass as music.
        let loudest = decibels.iter().copied().fold(f32::MIN, f32::max);
        raw.signal = loudest >= GATE;
        if !raw.signal {
            return;
        }

        let tilted: Vec<f32> = decibels
            .iter()
            .zip(&self.bands.centres)
            .map(|(db, &hz)| db + self.tilt * (hz / TILT_PIVOT).log2())
            .collect();
        let top = tilted.iter().copied().fold(f32::MIN, f32::max);
        let fallen = self.ceiling - CEIL_FALL * HOP as f32 / RATE;
        self.ceiling = top.max(fallen).max(CEIL_MIN);
        let floor = self.ceiling - self.range;
        for (level, db) in raw.levels.iter_mut().zip(&tilted) {
            *level = ((db - floor) / self.range).clamp(0.0, 1.0);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A sine of `amplitude` at `hz`, `seconds` long.
    pub(crate) fn tone(hz: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
        let n = (RATE * seconds) as usize;
        (0..n)
            .map(|i| amplitude * (std::f32::consts::TAU * hz * i as f32 / RATE).sin())
            .collect()
    }

    /// The last result of pushing `samples` through a fresh analysis.
    fn last(analysis: &mut Analysis, samples: &[f32]) -> Raw {
        let mut out = Raw::default();
        analysis.push(samples, |r| out = r.clone());
        out
    }

    fn band_of(bands: &Bands, hz: f32) -> usize {
        bands
            .edges
            .iter()
            .position(|&(lo, hi)| lo <= hz && hz < hi)
            .expect("a band holds the tone")
    }

    fn loudest(levels: &[f32]) -> usize {
        levels
            .iter()
            .enumerate()
            .fold(
                (0, f32::MIN),
                |(bi, bv), (i, &v)| if v > bv { (i, v) } else { (bi, bv) },
            )
            .0
    }

    #[test]
    fn the_bands_span_the_range_in_log_steps() {
        let b = Bands::new(96);
        assert_eq!(b.len(), 96);
        assert!((b.centres[0] - F_LO).abs() < 0.01);
        assert!((b.centres[95] - F_HI).abs() < 1.0);
        let ratio = b.centres[1] / b.centres[0];
        for w in b.centres.windows(2) {
            assert!((w[1] / w[0] - ratio).abs() < 1e-3, "even in log frequency");
        }
        for (w, e) in b.edges.windows(2).zip(&b.edges) {
            assert!((w[0].1 / w[1].0 - 1.0).abs() < 1e-4, "edges meet");
            assert!(e.0 < e.1);
        }
        assert_eq!(Bands::new(0).len(), 1, "at least one band");
        let one = Bands::new(1);
        assert!(
            (one.centres[0] - 800.0).abs() < 1.0,
            "one band sits mid-range: {:?}",
            one.centres
        );
        assert!(
            (one.edges[0].0 - F_LO).abs() < 0.1 && (one.edges[0].1 - F_HI).abs() < 5.0,
            "and spans it: {:?}",
            one.edges
        );
    }

    #[test]
    fn the_ceiling_comes_down_to_a_quieter_passage_slowly() {
        let mut a = Analysis::new(96, 4.5, 40.0);
        let band = band_of(&Bands::new(96), 1000.0);
        last(&mut a, &tone(1000.0, 1.0, 2.0));
        // 20 dB down: half height at first, then the ceiling falls
        // CEIL_FALL dB a second until the tone is full height again.
        let soon = last(&mut a, &tone(1000.0, 0.1, 1.0)).levels[band];
        assert!(
            (0.5..0.65).contains(&soon),
            "a second after the drop: {soon}"
        );
        let later = last(&mut a, &tone(1000.0, 0.1, 4.0)).levels[band];
        assert!((0.83..0.92).contains(&later), "five seconds after: {later}");
        let settled = last(&mut a, &tone(1000.0, 0.1, 3.0)).levels[band];
        assert!(settled > 0.99, "eight seconds after: {settled}");
    }

    #[test]
    fn a_quiet_passage_is_not_blown_up_to_full_height() {
        // -50 dB: above the gate, below the lowest ceiling (CEIL_MIN, -40),
        // so it shows 10 dB down from the top of a 40 dB range.
        let mut a = Analysis::new(96, 4.5, 40.0);
        let band = band_of(&Bands::new(96), 1000.0);
        let raw = last(&mut a, &tone(1000.0, 10f32.powf(-50.0 / 20.0), 2.0));
        assert!(raw.signal);
        assert!(
            (raw.levels[band] - 0.75).abs() < 0.05,
            "{}",
            raw.levels[band]
        );
    }

    #[test]
    fn a_tone_lights_its_own_band_and_not_the_far_ones() {
        // 60 Hz is in the long window, 1 kHz and 10 kHz in the short one.
        for (hz, near) in [(60.0, 5), (1000.0, 2), (10_000.0, 2)] {
            let mut a = Analysis::new(96, 4.5, 40.0);
            let raw = last(&mut a, &tone(hz, 1.0, 1.0));
            let band = band_of(&a.bands, hz);
            assert_eq!(
                loudest(&raw.levels),
                band,
                "{hz} Hz: the loudest band holds the tone"
            );
            for (i, &l) in raw.levels.iter().enumerate() {
                if i.abs_diff(band) > near {
                    assert!(
                        l < 0.25,
                        "{hz} Hz: band {i} ({} Hz) reads {l}",
                        a.bands.centres[i]
                    );
                }
            }
            assert!(raw.signal);
        }
    }

    #[test]
    fn a_quieter_tone_settles_to_the_same_picture() {
        for hz in [60.0, 1000.0, 10_000.0] {
            let mut full = Analysis::new(96, 4.5, 40.0);
            let mut quiet = Analysis::new(96, 4.5, 40.0);
            let a = last(&mut full, &tone(hz, 1.0, 2.0));
            let b = last(&mut quiet, &tone(hz, 0.1, 2.0)); // -20 dB
            for (i, (x, y)) in a.levels.iter().zip(&b.levels).enumerate() {
                assert!(
                    (x - y).abs() < 0.05,
                    "{hz} Hz band {i}: {x} at full scale, {y} at -20 dB"
                );
            }
        }
    }

    #[test]
    fn silence_and_faint_noise_are_nothing() {
        let mut a = Analysis::new(96, 4.5, 40.0);
        let raw = last(&mut a, &vec![0.0; RATE as usize]);
        assert!(!raw.signal);
        assert!(raw.levels.iter().all(|&l| l == 0.0));
        // White noise at -70 dB: below the gate, even with the treble tilted up.
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..RATE as usize)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) * 10f32.powf(-70.0 / 20.0)
            })
            .collect();
        let raw = last(&mut a, &noise);
        assert!(!raw.signal, "-70 dB noise is silence");
        assert!(raw.levels.iter().all(|&l| l == 0.0), "{:?}", raw.levels);
    }

    #[test]
    fn the_gate_reads_the_sound_before_the_tilt() {
        // A 16 kHz tone at -65 dB: under the gate as it is, 18 dB over it
        // once tilted. It is silence.
        let mut a = Analysis::new(96, 4.5, 40.0);
        let raw = last(
            &mut a,
            &tone(16_000.0 * 0.999, 10f32.powf(-65.0 / 20.0), 1.0),
        );
        assert!(!raw.signal, "a faint treble tone is under the gate");
        assert!(raw.levels.iter().all(|&l| l == 0.0));
        // And at -50 dB it is not.
        let raw = last(
            &mut a,
            &tone(16_000.0 * 0.999, 10f32.powf(-50.0 / 20.0), 1.0),
        );
        assert!(raw.signal);
    }

    #[test]
    fn the_tilt_lifts_the_treble_against_the_bass() {
        // Two equal tones, four octaves either side of the pivot's 1 kHz, a
        // band each: the treble stands 2 * 4 * tilt dB above the bass, which
        // on a 40 dB range is the gap between their levels.
        let mut a = Analysis::new(96, 4.5, 40.0);
        let lo = tone(62.5, 0.5, 1.0);
        let hi = tone(16_000.0 * 0.999, 0.5, 1.0);
        let mix: Vec<f32> = lo.iter().zip(&hi).map(|(x, y)| x + y).collect();
        let raw = last(&mut a, &mix);
        let (bl, bh) = (
            raw.levels[band_of(&a.bands, 62.5)],
            raw.levels[band_of(&a.bands, 16_000.0 * 0.999)],
        );
        let want = 2.0 * 4.0 * 4.5 / 40.0;
        assert!(bh > bl, "the treble above the bass: {bh} vs {bl}");
        assert!(
            ((bh - bl) - want).abs() < 0.08,
            "gap {} want {want}",
            bh - bl
        );
    }

    #[test]
    fn one_analysis_every_hop() {
        let mut a = Analysis::new(8, 4.5, 40.0);
        let mut n = 0;
        a.push(&vec![0.0; HOP * 3 + 10], |_| n += 1);
        assert_eq!(n, 3);
        a.push(&vec![0.0; HOP - 10], |_| n += 1);
        assert_eq!(n, 4, "the count carries across pushes");
    }
}
