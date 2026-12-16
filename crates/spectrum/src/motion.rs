//! What the picture does with the levels over time: the bars rise fast and
//! fall slowly, each band's peak is tossed up and falls back under gravity,
//! and the whole fades in with the music and out with the silence.
//!
//! Plain state with a clock handed in, as the panel's presence is, so the
//! motion is the same at any frame rate and can be tested without a frame
//! in sight.

/// A level rises toward a louder one with this time constant, in seconds.
pub const ATTACK: f32 = 0.015;
/// And falls toward a quieter one with this one.
pub const RELEASE: f32 = 0.18;
/// A peak holds this long, in seconds, before it falls.
pub const PEAK_HOLD: f32 = 0.4;
/// Then falls with this acceleration, in levels a second squared.
pub const PEAK_G: f32 = 2.5;
/// A peak lands when the level turns down from it: the moment its hold
/// begins. Below this level it does not count, and a band lands at most
/// once every [`PEAK_HOLD`], so a wobbling top is one landing, not a stream.
pub const MIN_HIT: f32 = 0.1;
/// And it lands only if the level climbed to it at least this far from the
/// lowest it had been since the band last landed: a held note wobbles a
/// little from hop to hop, and its wobble must not land, only its onset.
pub const MIN_RISE: f32 = 0.05;
/// Presence comes in over this many seconds while there is sound,
const FADE_IN: f32 = 0.5;
/// and goes out over this many once there is none.
const FADE_OUT: f32 = 2.0;

/// The levels, peaks and presence as they move.
#[derive(Debug, Default, Clone)]
pub struct Motion {
    levels: Vec<f32>,
    peaks: Vec<f32>,
    /// Where each peak was thrown to, and when.
    tops: Vec<(f32, f32)>,
    /// Whether the level was carrying its peak up, rising past it, at the
    /// last update.
    carrying: Vec<bool>,
    /// When each band last landed.
    landed: Vec<f32>,
    /// The lowest each band's level has been since it last landed.
    valley: Vec<f32>,
    /// The height of each peak that landed in the last update, else 0.
    hits: Vec<f32>,
    presence: f32,
    /// Whether there was sound at the last update.
    sound: bool,
    last: Option<f32>,
}

impl Motion {
    /// Moves everything to `now`, toward `raw` (one target level a band).
    /// `signal` is whether the latest analysis passed the gate; `listening`
    /// whether there is a capture at all. With none, the levels and peaks
    /// are 0 and the presence goes out.
    pub fn update(&mut self, now: f32, raw: &[f32], signal: bool, listening: bool) {
        let dt = self.last.map_or(0.0, |last| (now - last).max(0.0));
        self.last = Some(now);
        let count = raw.len();
        if self.levels.len() != count {
            self.levels = vec![0.0; count];
            self.peaks = vec![0.0; count];
            self.tops = vec![(0.0, now); count];
            self.carrying = vec![false; count];
            self.landed = vec![f32::MIN; count];
            self.valley = vec![0.0; count];
            self.hits = vec![0.0; count];
        }
        self.hits.fill(0.0);

        let sound = signal && listening;
        self.sound = sound;
        let step = if sound { dt / FADE_IN } else { -dt / FADE_OUT };
        self.presence = (self.presence + step).clamp(0.0, 1.0);

        if !listening {
            self.levels.fill(0.0);
            self.peaks.fill(0.0);
            self.tops.fill((0.0, now));
            self.carrying.fill(false);
            self.valley.fill(0.0);
            return;
        }
        for (i, &target) in raw.iter().enumerate() {
            let (level, peak, thrown) =
                (&mut self.levels[i], &mut self.peaks[i], &mut self.tops[i]);
            let tau = if target > *level { ATTACK } else { RELEASE };
            *level += (target - *level) * (1.0 - (-dt / tau).exp());
            self.valley[i] = self.valley[i].min(*level);

            // The peak: where it was thrown, held, then falling as a body does.
            let (top, at) = *thrown;
            let falling = (now - at - PEAK_HOLD).max(0.0);
            let fallen = top - 0.5 * PEAK_G * falling * falling;
            if *level >= fallen {
                // Carrying it while rising past it, and still while resting
                // at its top; a level below where the peak last stood has
                // only met it falling, and throws nothing.
                if *level != *peak {
                    self.carrying[i] = *level > *peak;
                }
                *thrown = (*level, now);
                *peak = *level;
            } else {
                // The level has turned down from the peak it carried: the
                // peak lands where it was thrown.
                if self.carrying[i]
                    && top >= MIN_HIT
                    && top - self.valley[i] >= MIN_RISE
                    && now - self.landed[i] >= PEAK_HOLD
                {
                    self.hits[i] = top;
                    self.landed[i] = now;
                    self.valley[i] = *level;
                }
                self.carrying[i] = false;
                *peak = fallen;
            }
        }
    }

    /// Each band's level, 0 to 1.
    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    /// Each band's peak, at or above its level.
    pub fn peaks(&self) -> &[f32] {
        &self.peaks
    }

    /// Each band's peak that landed in the last update, at the height it
    /// was thrown to; 0 for the bands that did not.
    pub fn hits(&self) -> &[f32] {
        &self.hits
    }

    /// How much of the picture to show, 0 to 1.
    pub fn presence(&self) -> f32 {
        self.presence
    }

    /// Whether there was sound at the last update: listening, and the
    /// analysis passed the gate.
    pub fn sound(&self) -> bool {
        self.sound
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The read times of `seconds` at `rate` reads a second, from 0; or, for
    /// a rate of 0, a jittered schedule between 4 and 40 ms a frame.
    fn reads(rate: f32, seconds: f32) -> Vec<f32> {
        if rate > 0.0 {
            return (0..=(seconds * rate) as usize)
                .map(|i| i as f32 / rate)
                .collect();
        }
        let (mut t, mut seed, mut out) = (0.0, 7u32, vec![0.0]);
        while t < seconds {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            t += 0.004 + 0.036 * (seed >> 8) as f32 / (1u32 << 24) as f32;
            out.push(t);
        }
        out
    }

    const RATES: [f32; 3] = [30.0, 144.0, 0.0];

    #[test]
    fn attack_and_release_follow_their_curves_at_any_frame_rate() {
        for rate in RATES {
            let mut m = Motion::default();
            let mut start = 0.0;
            for &t in &reads(rate, 0.2) {
                start = t;
                m.update(t, &[1.0], true, true);
                let want = 1.0 - (-t / ATTACK).exp();
                assert!(
                    (m.levels()[0] - want).abs() < 0.01,
                    "attack at {rate}/s, t={t}: {} want {want}",
                    m.levels()[0]
                );
            }
            let mut m2 = m.clone();
            for &t in &reads(rate, 1.0) {
                m2.update(start + t, &[0.0], true, true);
                let want = (-t / RELEASE).exp() * m.levels()[0];
                assert!(
                    (m2.levels()[0] - want).abs() < 0.01,
                    "release at {rate}/s, t={t}: {} want {want}",
                    m2.levels()[0]
                );
            }
        }
    }

    #[test]
    fn a_peak_holds_then_falls_to_meet_the_level() {
        // A level of 1 for a moment, then nothing: the level falls away
        // within the hold, the peak waits PEAK_HOLD, then falls to meet it.
        let fall = (2.0 / PEAK_G).sqrt(); // from 1 to 0
        for rate in RATES {
            let mut m = Motion::default();
            let mut moved = None;
            let mut met = None;
            let mut thrown = None;
            for &t in &reads(rate, 3.0) {
                let target = if t < 0.1 { 1.0 } else { 0.0 };
                m.update(t, &[target], true, true);
                let (level, peak) = (m.levels()[0], m.peaks()[0]);
                assert!(peak >= level, "the peak is never under the level");
                // When the peak was last thrown: the level's top, just after 0.1 s.
                // When the fall began, from how far it has come: a peak that
                // has dropped d has been falling sqrt(2 d / g).
                let (top, at) = m.tops[0];
                if t > 0.1 && moved.is_none() && peak < top - 0.01 {
                    moved = Some(t - at - (2.0 * (top - peak) / PEAK_G).sqrt());
                    thrown = Some(at);
                }
                if let Some(at) = thrown.filter(|_| met.is_none() && peak - level < 0.01) {
                    met = Some(t - at);
                }
            }
            let moved = moved.expect("the peak fell");
            let met = met.expect("the peak met the level");
            assert!(
                (moved - PEAK_HOLD).abs() < PEAK_HOLD / 10.0,
                "{rate}/s: held {moved}"
            );
            let want = PEAK_HOLD + fall;
            assert!(
                (met - want).abs() < want / 10.0,
                "{rate}/s: met the level after {met}, want {want}"
            );
        }
    }

    #[test]
    fn a_louder_level_throws_the_peak_up_again() {
        let mut m = Motion::default();
        m.update(0.0, &[0.5], true, true);
        for i in 1..=10 {
            m.update(i as f32 * 0.01, &[0.5], true, true);
        }
        let before = m.peaks()[0];
        for i in 11..=20 {
            m.update(i as f32 * 0.01, &[0.9], true, true);
        }
        assert!(m.peaks()[0] > before + 0.3);
        assert_eq!(
            m.peaks()[0],
            m.levels()[0],
            "a rising level carries its peak"
        );
    }

    #[test]
    fn presence_comes_with_the_sound_and_goes_with_the_silence() {
        let mut m = Motion::default();
        let mut t = 0.0;
        m.update(t, &[0.5], true, true);
        while t < FADE_IN - 0.05 {
            t += 0.01;
            m.update(t, &[0.5], true, true);
        }
        assert!(
            m.presence() > 0.85 && m.presence() < 1.0,
            "{}",
            m.presence()
        );
        t += 0.1;
        m.update(t, &[0.5], true, true);
        assert_eq!(m.presence(), 1.0, "in over half a second");
        // Silence: out over two seconds.
        let gone = t;
        while t < gone + FADE_OUT - 0.1 {
            t += 0.01;
            m.update(t, &[0.0], false, true);
        }
        assert!(m.presence() > 0.0 && m.presence() < 0.1, "{}", m.presence());
        t += 0.2;
        m.update(t, &[0.0], false, true);
        assert_eq!(m.presence(), 0.0);
    }

    #[test]
    fn with_no_capture_the_bars_are_down_and_the_presence_goes() {
        let mut m = Motion::default();
        for i in 0..=100 {
            m.update(i as f32 * 0.01, &[0.8, 0.3], true, true);
        }
        assert!(m.levels()[0] > 0.7 && m.presence() == 1.0);
        m.update(1.01, &[0.8, 0.3], true, false);
        assert_eq!(m.levels(), &[0.0, 0.0]);
        assert_eq!(m.peaks(), &[0.0, 0.0]);
        assert!(m.presence() < 1.0, "on its way out");
    }

    /// Runs `target(t)` through a motion at `rate` for `seconds`, and
    /// returns every hit as (time, height).
    fn hits_of(rate: f32, seconds: f32, target: impl Fn(f32) -> f32) -> Vec<(f32, f32)> {
        let mut m = Motion::default();
        let mut out = Vec::new();
        for &t in &reads(rate, seconds) {
            m.update(t, &[target(t)], true, true);
            if m.hits()[0] > 0.0 {
                out.push((t, m.hits()[0]));
            }
        }
        out
    }

    #[test]
    fn a_peak_that_lands_is_one_hit_at_its_height() {
        for rate in RATES {
            let hits = hits_of(rate, 1.5, |t| if t < 0.3 { 0.8 } else { 0.2 });
            assert_eq!(hits.len(), 1, "at {rate}/s: {hits:?}");
            let (at, height) = hits[0];
            assert!(
                (height - 0.8).abs() < 0.01,
                "at its top: {height} at {rate}/s"
            );
            assert!(
                (0.3..0.36).contains(&at),
                "as the level turns down: {at} at {rate}/s"
            );
        }
    }

    #[test]
    fn a_steady_tone_never_lands() {
        for rate in RATES {
            assert_eq!(hits_of(rate, 3.0, |_| 1.0), vec![], "at {rate}/s");
        }
    }

    #[test]
    fn a_wobbling_top_lands_at_most_once_a_hold() {
        // Up and down a little every 10 ms, for two seconds.
        let hits = hits_of(144.0, 2.0, |t| {
            if ((t * 100.0) as u32).is_multiple_of(2) {
                0.8
            } else {
                0.7
            }
        });
        assert!(!hits.is_empty());
        for w in hits.windows(2) {
            assert!(w[1].0 - w[0].0 >= PEAK_HOLD - 1e-4, "{hits:?}");
        }
    }

    #[test]
    fn a_low_peak_does_not_land() {
        for rate in RATES {
            let low = MIN_HIT * 0.8;
            assert_eq!(
                hits_of(rate, 1.0, |t| if t < 0.3 { low } else { 0.0 }),
                vec![],
                "at {rate}/s"
            );
        }
    }

    #[test]
    fn with_no_capture_nothing_lands() {
        let mut m = Motion::default();
        m.update(0.0, &[0.8], true, true);
        m.update(0.3, &[0.8], true, true);
        m.update(0.31, &[0.0], true, false);
        assert_eq!(m.hits(), &[0.0]);
    }

    #[test]
    fn a_note_struck_again_lands_again() {
        for rate in RATES {
            let hits = hits_of(rate, 2.0, |t| {
                if t < 0.3 || (1.0..1.3).contains(&t) {
                    0.8
                } else {
                    0.2
                }
            });
            assert_eq!(hits.len(), 2, "at {rate}/s: {hits:?}");
        }
    }

    #[test]
    fn a_wide_wobble_lands_at_most_once_a_hold() {
        let hits = hits_of(144.0, 2.0, |t| {
            if ((t * 20.0) as u32).is_multiple_of(2) {
                0.8
            } else {
                0.2
            }
        });
        assert!(hits.len() >= 3, "{hits:?}");
        for w in hits.windows(2) {
            assert!(w[1].0 - w[0].0 >= PEAK_HOLD - 1e-4, "{hits:?}");
        }
    }

    #[test]
    fn a_held_note_s_wobble_lands_only_its_onset() {
        for rate in RATES {
            let hits = hits_of(rate, 3.0, |t| {
                0.8 + 0.01 * (std::f32::consts::TAU * 7.0 * t).sin()
            });
            assert_eq!(hits.len(), 1, "at {rate}/s: {hits:?}");
        }
    }

    #[test]
    fn after_no_capture_the_first_onset_lands() {
        let mut m = Motion::default();
        let mut t = 0.0;
        let mut hits = 0;
        let mut step = |m: &mut Motion, t: &mut f32, dt: f32, target: f32, listening: bool| {
            *t += dt;
            m.update(*t, &[target], true, listening);
            u32::from(m.hits()[0] > 0.0)
        };
        for _ in 0..60 {
            hits += step(&mut m, &mut t, 1.0 / 60.0, 0.8, true);
        }
        for _ in 0..30 {
            hits += step(&mut m, &mut t, 1.0 / 60.0, 0.75, true);
        }
        assert_eq!(hits, 1, "the onset");
        for _ in 0..30 {
            step(&mut m, &mut t, 1.0 / 60.0, 0.75, false);
        }
        // Back, after a long frame: the level is at its top in one step.
        hits = step(&mut m, &mut t, 0.5, 0.78, true);
        for _ in 0..30 {
            hits += step(&mut m, &mut t, 1.0 / 60.0, 0.7, true);
        }
        assert_eq!(hits, 1, "the first onset after listening again");
    }
}
