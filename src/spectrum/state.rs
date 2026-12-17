//! The band's state from frame to frame, apart from the Bevy systems that
//! carry it: the drops the landing peaks leave, the breath, the bars as
//! they let go, and whether to capture at all.

use crate::media::NowPlaying;

/// Seconds the capture stays on after the last Playing; the band has
/// faded by then.
pub(super) const LINGER: f32 = 5.0;

/// How the drops fall: `speed` rows a second, fading with the time
/// constant `fade`, and `weight`, how much heavier the bass is than the
/// treble. A drop's factor is `(1 + weight)` raised from -1 at the lowest
/// band to 1 at the highest: it falls that many times faster, fades that
/// many times sooner, and glows by its square root less. So the bass falls
/// slow and long and bright, the treble quick and short and faint. And
/// `loud`, how much a peak's height tells: a drop's brightness is
/// `1 + loud * (2 * height - 1)` and its whiteness `loud * height`, so a
/// peak that lands high leaves a bright white drop and a low one a dim
/// green one.
#[derive(Debug, Clone, Copy)]
pub(super) struct Fall {
    pub(super) speed: f32,
    pub(super) fade: f32,
    pub(super) weight: f32,
    pub(super) loud: f32,
}

/// Floats a drop slot takes in the frame, and what each holds: its height
/// in rows, its opacity, where it reads the text from, its brightness, its
/// speed in rows a second, the row it started from, its whiteness, and a
/// spare. spectrum.wesl names the same places (a test holds it to them).
pub const STRIDE: usize = 8;
pub(super) const SLOT_Y: usize = 0;
pub(super) const SLOT_OPACITY: usize = 1;
pub(super) const SLOT_READS: usize = 2;
pub(super) const SLOT_BRIGHT: usize = 3;
pub(super) const SLOT_SPEED: usize = 4;
pub(super) const SLOT_START: usize = 5;
pub(super) const SLOT_WHITE: usize = 6;
/// Characters between where one band's column starts reading the text and
/// the next's, so each reads its own passage.
const PASSAGE: u32 = 997;
/// Drops a band can have falling at once; a busy band reuses its oldest.
pub const SLOTS: usize = 6;
/// A drop fainter than this is gone.
const CUTOFF: f32 = 0.02;

/// The characters the peaks leave as they land: each falls from the row its
/// peak landed in, and fades, as the rain's glyphs do. Kept in a ring of
/// `SLOTS` a band. Its height and opacity are worked out here each frame
/// and handed to the shader, so the shader needs no clock of this side's.
#[derive(Debug, Clone)]
pub(super) struct Drops {
    drops: Vec<Falling>,
    /// The slot each band fills next.
    next: Vec<usize>,
    /// Where each band's column is in the text: the next drop reads on
    /// from here, a character for each row it falls through.
    read: Vec<u32>,
    /// The text's length, where a column's place wraps to its start.
    text: u32,
}

/// One drop in its slot: where and when it set out. (Not `Drop`, which
/// would shadow the trait.)
#[derive(Debug, Clone, Copy, Default)]
struct Falling {
    /// The row it starts from, counted up from the bottom.
    top: f32,
    /// The height its peak landed at, 0 to 1.
    height: f32,
    born: f32,
    /// Where in the text it starts reading.
    at: u32,
    live: bool,
}

impl Drops {
    /// Room for `bands`, their columns reading a text of `text` characters.
    pub(super) fn new(bands: usize, text: usize) -> Self {
        let text = text.max(1) as u32;
        Self { drops: vec![Falling::default(); bands * SLOTS], next: vec![0; bands], read: (0..bands as u32).map(|b| b * PASSAGE % text).collect(), text }
    }

    /// Starts a drop for every band whose peak landed (`hits`, a height 0
    /// to 1 or 0), in the row of a band `rows` cells tall the peak was in.
    pub(super) fn update(&mut self, now: f32, hits: &[f32], rows: f32) {
        for (b, &h) in hits.iter().enumerate().take(self.next.len()) {
            if h <= 0.0 {
                continue;
            }
            let slot = self.next[b];
            self.next[b] = (slot + 1) % SLOTS;
            let top = (h * rows).floor().min(rows - 1.0);
            let at = self.read[b];
            self.read[b] = (at + top as u32 + 1) % self.text;
            self.drops[b * SLOTS + slot] = Falling { top, height: h.min(1.0), born: now, at, live: true };
        }
    }

    /// Every slot as the shader reads it, band by band, STRIDE floats laid
    /// out as `SLOT_*` say; zeros for an empty slot.
    pub(super) fn write(&self, now: f32, fall: Fall, out: &mut Vec<f32>) {
        out.clear();
        let last = (self.next.len().max(2) - 1) as f32;
        for (i, d) in self.drops.iter().enumerate() {
            let pitch = (i / SLOTS) as f32 / last;
            let k = (1.0 + fall.weight.max(0.0)).powf(2.0 * pitch - 1.0);
            let (speed, fade) = (fall.speed * k, fall.fade / k);
            let age = now - d.born;
            let (y, alpha) = (d.top - speed * age, if fade > 0.0 { (-age / fade).exp() } else { 0.0 });
            if d.live && alpha >= CUTOFF && y > -1.0 {
                let loud = fall.loud.clamp(0.0, 1.0);
                let bright = k.sqrt().recip() * (1.0 + loud * (2.0 * d.height - 1.0));
                let mut slot = [0.0; STRIDE];
                (slot[SLOT_Y], slot[SLOT_OPACITY], slot[SLOT_READS], slot[SLOT_BRIGHT]) = (y, alpha, d.at as f32, bright);
                (slot[SLOT_SPEED], slot[SLOT_START], slot[SLOT_WHITE]) = (speed, d.top, loud * d.height);
                out.extend_from_slice(&slot);
            } else {
                out.extend_from_slice(&[0.0; STRIDE]);
            }
        }
    }
}

/// The bass: the lowest bands, about 40 to 140 Hz.
const BASS: usize = 20;
/// Seconds over which the bass's average follows it; a hit stands out from
/// it.
const BASS_SLOW: f32 = 0.6;
/// How far above its average the bass must rise to be a hit; twice this
/// is a hard one, breathing in full. It must sink back under half of it
/// before another.
const KICK: f32 = 0.15;
/// Seconds the breath takes in, and over which it goes out (e-folds).
const BREATH_IN: f32 = 0.04;
const BREATH_OUT: f32 = 0.4;

/// The band's breath on a bass hit: a sudden rise of the bass above its
/// average lifts the band's brightness, by up to `breath`, and it settles.
#[derive(Debug, Default)]
pub(super) struct Breath {
    slow: Option<f32>,
    last: f32,
    /// When the last hit came, how hard (0 to 1), and how far out the
    /// breath was then, which it rises from.
    hit: Option<(f32, f32, f32)>,
    armed: bool,
}

impl Breath {
    /// The brightness factor at `now`, 1 at rest.
    pub(super) fn update(&mut self, now: f32, levels: &[f32], breath: f32) -> f32 {
        let bass = levels.iter().take(BASS).sum::<f32>() / BASS.min(levels.len()).max(1) as f32;
        let slow = *self.slow.get_or_insert(bass);
        let rise = bass - slow;
        if rise > KICK && self.armed {
            let from = self.out(now);
            self.hit = Some((now, (rise / (2.0 * KICK)).min(1.0).max(from), from));
            self.armed = false;
        } else if rise < KICK / 2.0 {
            self.armed = true;
        }
        let dt = (now - self.last).max(0.0);
        self.last = now;
        self.slow = Some(slow + (bass - slow) * (1.0 - (-dt / BASS_SLOW).exp()));
        1.0 + breath.max(0.0) * self.out(now)
    }

    /// How far out the breath is at `now`, 0 to 1: up from where it was to
    /// the hit's strength over BREATH_IN, then settling over BREATH_OUT.
    fn out(&self, now: f32) -> f32 {
        let Some((at, hard, from)) = self.hit else { return 0.0 };
        let t = now - at;
        (from + (hard - from) * (t / BREATH_IN).min(1.0)) * (-(t - BREATH_IN).max(0.0) / BREATH_OUT).exp()
    }
}

/// Seconds a bar's level is held as it falls, so the bars let go as they
/// stood before the silence was heard, not as they had sunk by then.
const HOLD: f32 = 0.3;
/// Seconds the sound must stay back for the bars to come back once they
/// have let go: music fading out crosses the gate again and again, and
/// each crossing must not stand the bars up or start them falling again.
const RETURN: f32 = 0.3;
/// Seconds after letting go that the bars are gone: fallen and faded. It
/// outlasts the fall spectrum.wesl draws (LET_GO_SCATTER, LET_GO_SPEED,
/// LET_GO_G, LET_GO_FADE) at the shipped rows; change one, check the other.
const LET_GO_LIFE: f32 = 4.0;

/// The bars letting go when the music stops: each band's level held a
/// moment, and when the sound falls silent, those levels, which the shader
/// lets fall cell by cell and fade, as rain, while the live bars stay
/// hidden. The sound returning, and staying RETURN seconds, brings the
/// live bars back.
#[derive(Debug, Default)]
pub(super) struct LetGo {
    /// Each band's level held, and since when: a level at or above the
    /// held one takes its place, and once HOLD seconds pass the current one
    /// does, so the bars sinking just before the silence is heard are let
    /// go as they stood.
    held: Vec<(f32, f32)>,
    /// The bars as they let go; empty while they stand.
    levels: Vec<f32>,
    at: f32,
    /// The presence they stood at as they let go.
    presence: f32,
    /// The presence at the last update.
    last: f32,
    /// Since when the sound has been back while the bars let go.
    back: Option<f32>,
    sounding: bool,
}

impl LetGo {
    /// Moves to `now`: whether there is sound, each band's level, and how
    /// much the band shows (the presence).
    pub(super) fn update(&mut self, now: f32, sound: bool, levels: &[f32], presence: f32) {
        self.held.resize(levels.len(), (0.0, now));
        for (held, &level) in self.held.iter_mut().zip(levels) {
            if level >= held.0 || now - held.1 > HOLD {
                *held = (level, now);
            }
        }
        if !self.levels.is_empty() {
            // Letting go: the bars come back only for sound that stays.
            if sound {
                let back = *self.back.get_or_insert(now);
                if now - back >= RETURN {
                    self.levels.clear();
                    self.back = None;
                }
            } else {
                self.back = None;
                if now - self.at > LET_GO_LIFE {
                    self.levels.clear();
                }
            }
        } else if !sound && self.sounding {
            self.levels = self.held.iter().map(|h| h.0).collect();
            self.at = now;
            self.presence = self.last;
        }
        self.sounding = sound;
        self.last = presence;
    }

    /// The presence the bars stood at as they let go: their brightness as
    /// they fall, so a band that had faded in only partway does not jump to
    /// full, and the fade-out that follows does not swallow them.
    pub(super) fn presence(&self) -> f32 {
        self.presence
    }

    /// Seconds since the bars let go; -1 while they stand.
    pub(super) fn since(&self, now: f32) -> f32 {
        if self.levels.is_empty() { -1.0 } else { now - self.at }
    }

    /// The bars as they let go, a level a band; zeros while they stand.
    pub(super) fn write(&self, out: &mut Vec<f32>) {
        out.clear();
        if self.levels.is_empty() {
            out.resize(self.held.len(), 0.0);
        } else {
            out.extend_from_slice(&self.levels);
        }
    }
}

/// Whether to capture: while something plays, and `LINGER` seconds after;
/// always, when there is no watcher to say.
#[derive(Debug, Default)]
pub(super) struct Linger {
    last_playing: Option<f32>,
}

impl Linger {
    pub(super) fn wants(&mut self, now: f32, playing: &NowPlaying) -> bool {
        if !playing.watching {
            return true;
        }
        if playing.playing {
            self.last_playing = Some(now);
            return true;
        }
        self.last_playing.is_some_and(|at| now - at < LINGER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::BANDS;

    /// The slot of band `b` holding a drop, if any, as (height, opacity).
    fn shown(drops: &Drops, now: f32, fall: f32, fade: f32, b: usize) -> Vec<(f32, f32)> {
        let mut out = Vec::new();
        drops.write(now, Fall { speed: fall, fade, weight: 0.0, loud: 0.0 }, &mut out);
        out[b * SLOTS * STRIDE..(b + 1) * SLOTS * STRIDE].chunks(STRIDE).filter(|d| d[1] > 0.0).map(|d| (d[0], d[1])).collect()
    }

    fn hit(b: usize, height: f32) -> Vec<f32> {
        let mut hits = vec![0.0; 4];
        hits[b] = height;
        hits
    }

    #[test]
    fn a_landed_peak_drops_a_character_that_falls_and_fades() {
        let mut d = Drops::new(4, 100_000);
        d.update(1.0, &hit(2, 0.5), 12.0);
        assert_eq!(shown(&d, 1.0, 2.0, 1.0, 2), vec![(6.0, 1.0)], "from the cap's row, at full");
        let later = shown(&d, 2.0, 2.0, 1.0, 2);
        assert_eq!(later.len(), 1);
        assert!((later[0].0 - 4.0).abs() < 1e-5, "two rows a second: {later:?}");
        assert!((later[0].1 - (-1.0f32).exp()).abs() < 1e-5, "fading with the time constant: {later:?}");
        assert_eq!(shown(&d, 2.0, 2.0, 1.0, 1), vec![], "in its own band only");
    }

    #[test]
    fn a_bass_drop_falls_slower_lasts_longer_and_glows_brighter_than_a_treble_one() {
        let mut d = Drops::new(4, 100_000);
        let mut hits = vec![0.0; 4];
        (hits[0], hits[3]) = (0.75, 0.75);
        d.update(0.0, &hits, 12.0);
        let fall = Fall { speed: 2.0, fade: 1.0, weight: 0.5, loud: 0.0 };
        let mut out = Vec::new();
        d.write(1.0, fall, &mut out);
        let (bass, treble) = (&out[0..STRIDE], &out[3 * SLOTS * STRIDE..4 * SLOTS * STRIDE]);
        // (1 + weight) either way: two thirds the speed and half again the
        // life for the lowest band; the reverse for the highest.
        assert!((bass[0] - (9.0 - 2.0 / 1.5)).abs() < 1e-4, "bass falls slower: {bass:?}");
        assert!((treble[0] - (9.0 - 2.0 * 1.5)).abs() < 1e-4, "treble falls faster: {treble:?}");
        assert!((bass[1] - (-1.0f32 / 1.5).exp()).abs() < 1e-4, "and fades slower: {bass:?}");
        assert!((treble[1] - (-1.5f32).exp()).abs() < 1e-4, "or faster: {treble:?}");
        assert!(bass[3] > 1.1 && treble[3] < 0.9, "brighter and dimmer: {} {}", bass[3], treble[3]);
        // With no weight, every band alike, at full.
        d.write(1.0, Fall { weight: 0.0, ..fall }, &mut out);
        assert_eq!((out[0], out[1], out[3]), (out[3 * SLOTS * STRIDE], out[3 * SLOTS * STRIDE + 1], 1.0));
    }

    #[test]
    fn a_loud_landing_leaves_a_brighter_whiter_drop_than_a_quiet_one() {
        let mut d = Drops::new(4, 100_000);
        let mut hits = vec![0.0; 4];
        (hits[1], hits[2]) = (0.9, 0.2);
        d.update(0.0, &hits, 12.0);
        let fall = Fall { speed: 2.0, fade: 1.0, weight: 0.0, loud: 0.5 };
        let mut out = Vec::new();
        d.write(0.0, fall, &mut out);
        let (high, low) = (&out[SLOTS * STRIDE..SLOTS * STRIDE + STRIDE], &out[2 * SLOTS * STRIDE..2 * SLOTS * STRIDE + STRIDE]);
        // Brightness 1 + loud * (2 * height - 1); whiteness loud * height.
        assert!((high[3] - 1.4).abs() < 1e-4 && (low[3] - 0.7).abs() < 1e-4, "brightness: {} {}", high[3], low[3]);
        assert!((high[6] - 0.45).abs() < 1e-4 && (low[6] - 0.1).abs() < 1e-4, "whiteness: {} {}", high[6], low[6]);
        // With loud 0, every height alike.
        d.write(0.0, Fall { loud: 0.0, ..fall }, &mut out);
        assert_eq!((out[SLOTS * STRIDE + 3], out[SLOTS * STRIDE + 6]), (1.0, 0.0));
        assert_eq!((out[2 * SLOTS * STRIDE + 3], out[2 * SLOTS * STRIDE + 6]), (1.0, 0.0));
    }

    /// The breath fed `bass` in the bass bands and `treble` in the rest at
    /// 60 a second from `from` to `to`; the largest factor it gave.
    fn breathe(b: &mut Breath, from: f32, to: f32, bass: f32, treble: f32) -> f32 {
        let mut levels = vec![treble; BANDS];
        levels[..BASS].fill(bass);
        let (mut t, mut most) = (from, 0.0f32);
        while t < to {
            most = most.max(b.update(t, &levels, 0.1));
            t += 1.0 / 60.0;
        }
        most
    }

    #[test]
    fn a_steady_bass_does_not_breathe() {
        let mut b = Breath::default();
        breathe(&mut b, 0.0, 3.0, 0.7, 0.5);
        assert!((breathe(&mut b, 3.0, 6.0, 0.7, 0.5) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn a_bass_hit_lifts_the_band_and_it_settles() {
        let mut b = Breath::default();
        breathe(&mut b, 0.0, 2.0, 0.3, 0.3);
        let most = breathe(&mut b, 2.0, 2.2, 0.8, 0.3);
        assert!(most > 1.09 && most <= 1.1 + 1e-6, "a hard hit lifts it by the breath: {most}");
        let after = breathe(&mut b, 2.2, 3.6, 0.8, 0.3);
        let now = breathe(&mut b, 3.6, 3.62, 0.8, 0.3);
        assert!(after > 1.0 && now < 1.01, "and it settles: {now}");
        // A softer hit, less.
        let mut b = Breath::default();
        breathe(&mut b, 0.0, 2.0, 0.3, 0.3);
        let soft = breathe(&mut b, 2.0, 2.2, 0.5, 0.3);
        assert!(soft > 1.03 && soft < most, "{soft}");
    }

    #[test]
    fn a_second_hit_lifts_from_where_the_first_left_it_never_dipping() {
        let mut b = Breath::default();
        breathe(&mut b, 0.0, 2.0, 0.3, 0.3);
        breathe(&mut b, 2.0, 2.1, 0.8, 0.3);
        // The bass sinks back under its average, then hits again while the
        // first breath is still out.
        breathe(&mut b, 2.1, 2.3, 0.3, 0.3);
        let mut levels = vec![0.3; BANDS];
        let mut last = b.update(2.3, &levels, 0.1);
        levels[..BASS].fill(0.9);
        // Through the hit and the breath's rising, after which it settles.
        let mut t = 2.3;
        while t + 1.0 / 60.0 < 2.3 + 1.0 / 60.0 + BREATH_IN {
            t += 1.0 / 60.0;
            let now = b.update(t, &levels, 0.1);
            // At most a frame's settling (about 0.002 here), never back
            // toward rest.
            assert!(now >= last - 0.003, "no dip: {last} then {now} at {t}");
            last = now;
        }
        assert!(last > 1.08, "and up toward a full breath: {last}");
    }

    #[test]
    fn a_treble_hit_does_not_breathe_nor_with_breath_zero() {
        let mut b = Breath::default();
        breathe(&mut b, 0.0, 2.0, 0.3, 0.3);
        assert!((breathe(&mut b, 2.0, 3.0, 0.3, 0.9) - 1.0).abs() < 1e-3, "treble");
        let mut b = Breath::default();
        let mut levels = vec![0.3; BANDS];
        let mut t = 0.0;
        while t < 2.0 {
            assert_eq!(b.update(t, &levels, 0.0), 1.0);
            levels[..BASS].fill(if t > 1.0 { 0.9 } else { 0.3 });
            t += 1.0 / 60.0;
        }
    }

    /// The let-go fed `level` in every band at 60 a second from `from` to
    /// `to`, with or without sound.
    fn feed(g: &mut LetGo, from: f32, to: f32, level: f32, sound: bool) {
        let mut t = from;
        while t < to {
            g.update(t, sound, &[level; 4], 1.0);
            t += 1.0 / 60.0;
        }
    }

    #[test]
    fn nothing_lets_go_while_the_music_plays_or_before_it_ever_has() {
        let mut g = LetGo::default();
        feed(&mut g, 0.0, 2.0, 0.0, false);
        assert_eq!(g.since(2.0), -1.0, "never sounded");
        feed(&mut g, 2.0, 4.0, 0.8, true);
        assert_eq!(g.since(4.0), -1.0, "sounding");
        let mut out = Vec::new();
        g.write(&mut out);
        assert_eq!(out, vec![0.0; 4]);
    }

    #[test]
    fn when_the_music_stops_the_bars_let_go_as_they_stood_a_moment_before() {
        let mut g = LetGo::default();
        feed(&mut g, 0.0, 1.0, 0.8, true);
        // The bars sink a little before the silence is heard.
        feed(&mut g, 1.0, 1.15, 0.3, true);
        g.update(1.15, false, &[0.25; 4], 1.0);
        assert_eq!(g.since(1.65), 0.5);
        let mut out = Vec::new();
        g.write(&mut out);
        assert_eq!(out, vec![0.8; 4], "the bars as they were");
        // A level held longer ago than HOLD is not kept.
        let mut g = LetGo::default();
        feed(&mut g, 0.0, 1.0, 0.8, true);
        feed(&mut g, 1.0, 2.0, 0.3, true);
        g.update(2.0, false, &[0.3; 4], 1.0);
        g.write(&mut out);
        assert_eq!(out, vec![0.3; 4]);
    }

    #[test]
    fn the_bars_let_go_as_bright_as_they_stood() {
        // A short sound: the band had faded in only partway, and lets go
        // at the brightness it was last drawn at, not at full.
        let mut g = LetGo::default();
        g.update(0.0, true, &[0.6; 4], 0.4);
        g.update(0.2, false, &[0.5; 4], 0.39);
        g.update(0.5, false, &[0.0; 4], 0.25);
        assert_eq!(g.presence(), 0.4);
    }

    #[test]
    fn a_blip_of_sound_as_the_music_fades_neither_brings_the_bars_back_nor_starts_them_again() {
        // A fade crosses the gate again and again as it goes.
        let mut g = LetGo::default();
        feed(&mut g, 0.0, 1.0, 0.8, true);
        feed(&mut g, 1.0, 1.2, 0.3, false);
        let mut out = Vec::new();
        g.write(&mut out);
        let fell = out.clone();
        for k in 0..5 {
            let at = 1.2 + 0.3 * k as f32;
            feed(&mut g, at, at + 0.1, 0.4, true);
            feed(&mut g, at + 0.1, at + 0.3, 0.2, false);
        }
        assert!((g.since(2.7) - 1.7).abs() < 0.02, "still the one letting go: {}", g.since(2.7));
        g.write(&mut out);
        assert_eq!(out, fell, "of the bars as they stood");
    }

    #[test]
    fn the_bars_come_back_when_the_music_does_and_are_gone_after_a_while() {
        let mut g = LetGo::default();
        feed(&mut g, 0.0, 1.0, 0.8, true);
        feed(&mut g, 1.0, 1.5, 0.0, false);
        assert!(g.since(1.5) > 0.0);
        feed(&mut g, 1.5, 1.5 + RETURN - 0.05, 0.5, true);
        assert!(g.since(1.5 + RETURN - 0.05) > 0.0, "not yet: it must stay");
        feed(&mut g, 1.5 + RETURN - 0.05, 2.0, 0.8, true);
        assert_eq!(g.since(2.0), -1.0, "the music is back");
        feed(&mut g, 2.0, 2.0 + LET_GO_LIFE + 0.1, 0.0, false);
        assert_eq!(g.since(2.0 + LET_GO_LIFE + 0.1), -1.0, "fallen and faded");
    }

    #[test]
    fn a_column_reads_on_through_the_text_drop_after_drop() {
        let mut d = Drops::new(4, 100_000);
        let fall = Fall { speed: 2.0, fade: 1.0, weight: 0.0, loud: 0.0 };
        let mut out = Vec::new();
        d.update(0.0, &hit(1, 0.5), 12.0);
        d.write(0.0, fall, &mut out);
        let first = out[SLOTS * STRIDE + 2];
        // It starts from row 6, so it reads seven characters on its way
        // down, and the next drop in the column takes up the text after them.
        d.update(1.0, &hit(1, 0.25), 12.0);
        d.write(1.0, fall, &mut out);
        assert_eq!(out[SLOTS * STRIDE + STRIDE + 2], first + 7.0);
        // Each column reads its own passage.
        d.update(2.0, &hit(2, 0.5), 12.0);
        d.write(2.0, fall, &mut out);
        assert_ne!(out[2 * SLOTS * STRIDE + 2], first);
    }

    #[test]
    fn a_column_reads_on_from_the_text_s_end_to_its_start() {
        // Ten characters: band 1 starts at PASSAGE's place in them, and a
        // drop from row 6 reads seven, wrapping past the end.
        let mut d = Drops::new(4, 10);
        let fall = Fall { speed: 2.0, fade: 1.0, weight: 0.0, loud: 0.0 };
        let mut out = Vec::new();
        d.update(0.0, &hit(1, 0.5), 12.0);
        d.update(1.0, &hit(1, 0.5), 12.0);
        d.write(1.0, fall, &mut out);
        let (first, second) = (out[SLOTS * STRIDE + SLOT_READS], out[SLOTS * STRIDE + STRIDE + SLOT_READS]);
        assert_eq!(first, (PASSAGE % 10) as f32);
        assert_eq!(second, ((PASSAGE + 7) % 10) as f32);
    }

    #[test]
    fn a_drop_tells_the_shader_its_speed_and_where_it_started() {
        let mut d = Drops::new(4, 100_000);
        d.update(0.0, &hit(1, 0.5), 12.0);
        let mut out = Vec::new();
        d.write(0.5, Fall { speed: 2.0, fade: 1.0, weight: 0.0, loud: 0.0 }, &mut out);
        let slot = &out[SLOTS * STRIDE..SLOTS * STRIDE + STRIDE];
        assert_eq!((slot[0], slot[4], slot[5]), (5.0, 2.0, 6.0), "{slot:?}");
    }

    #[test]
    fn a_drop_is_gone_once_faded_or_below_the_band() {
        let mut d = Drops::new(4, 100_000);
        d.update(0.0, &hit(0, 0.5), 12.0);
        assert_eq!(shown(&d, 10.0, 0.1, 1.0, 0), vec![], "faded out");
        assert_eq!(shown(&d, 4.0, 2.0, 100.0, 0), vec![], "fallen past the bottom");
        let mut out = Vec::new();
        d.write(10.0, Fall { speed: 0.1, fade: 1.0, weight: 0.0, loud: 0.0 }, &mut out);
        assert!(out.iter().all(|&v| v == 0.0), "and its slot is empty for the shader");
    }

    #[test]
    fn a_full_height_drop_starts_in_the_top_row() {
        let mut d = Drops::new(4, 100_000);
        d.update(0.0, &hit(3, 1.0), 12.0);
        assert_eq!(shown(&d, 0.0, 2.0, 1.0, 3), vec![(11.0, 1.0)]);
    }

    #[test]
    fn a_busy_band_reuses_its_oldest_slot() {
        let mut d = Drops::new(1, 100_000);
        for k in 0..=SLOTS {
            d.update(k as f32 * 0.01, &[0.1 + 0.1 * k as f32], 10.0);
        }
        let now = SLOTS as f32 * 0.01;
        let mut tops: Vec<f32> = shown(&d, now, 0.0, 100.0, 0).iter().map(|s| s.0).collect();
        tops.sort_by(f32::total_cmp);
        assert_eq!(tops.len(), SLOTS);
        assert_eq!(tops[0], 2.0, "the first, from row 1, is gone: {tops:?}");
    }

    #[test]
    fn with_no_hits_there_are_no_drops() {
        let mut d = Drops::new(4, 100_000);
        d.update(0.0, &[0.0; 4], 12.0);
        let mut out = Vec::new();
        d.write(0.0, Fall { speed: 2.0, fade: 1.0, weight: 0.0, loud: 0.0 }, &mut out);
        assert_eq!(out.len(), 4 * SLOTS * STRIDE);
        assert!(out.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn capture_follows_the_players_and_lingers() {
        let mut l = Linger::default();
        let playing = NowPlaying { watching: true, playing: true, panel: 0.0 };
        let paused = NowPlaying { playing: false, ..playing };
        assert!(!l.wants(0.0, &paused), "nothing has played yet");
        assert!(l.wants(1.0, &playing));
        assert!(l.wants(1.0 + LINGER - 0.1, &paused), "lingers after the last Playing");
        assert!(!l.wants(1.0 + LINGER + 0.1, &paused), "then stops");
        let blind = NowPlaying::default();
        assert!(l.wants(100.0, &blind), "no watcher: the sound alone decides");
    }
}
