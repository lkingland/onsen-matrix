//! What a key or the pointer asks of the run. The window gets the raw
//! input; this turns it into one `Action` per press, and the parts that
//! act (the host ending the run, the now-playing panel) listen for theirs.
//!
//! The rule of a screensaver is that any input ends it, and that stays the
//! rule. The exceptions are the keys the now-playing panel takes, and they
//! depend on whether the panel is there: Space brings it in when it is
//! not, and plays or pauses when it is; Right and Left skip when it is,
//! and held, scan through the track instead; Shift+Space sends it out.
//! The panel says which through `Focus`, and the whole key table is
//! `action` below, so the modality is in one place and can be read as a
//! table. Modifier keys on their own do nothing, so a chord can be
//! pressed.
//!
//! Tap or hold is told by time, as on any remote: an arrow's tap acts on
//! release, unless it has been down for `HOLD`, when a scan starts and
//! the release ends that instead. A release counts only once it has
//! stood for `GRACE`: some keyboards repeat a held key as a train of
//! releases and presses, and a press inside the grace is the key still
//! down, not a new tap.
//!
//! Keys are matched by what they mean (the logical key, after the
//! keyboard layout), not by where they are: Space is Space on any layout,
//! and a virtual keyboard, which has no physical layout to speak of, is
//! read right too.

use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseWheel};
use bevy::input::ButtonState;
use bevy::prelude::*;

/// How far the pointer may drift before it counts as movement, in pixels.
const POINTER_SLACK: f32 = 12.0;
/// Seconds an arrow is down before it is a hold, not a tap.
const HOLD: f32 = 0.35;
/// Seconds a release must stand before it counts: a press of the same key
/// within it is a keyboard repeating, and the key is still held.
const GRACE: f32 = 0.1;

pub struct InputPlugin;

impl Plugin for InputPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Action>().init_resource::<Focus>().add_systems(PreUpdate, (keys, pointer));
    }
}

/// What an input asks for.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// End the run; the reason is for the log.
    End(String),
    /// Bring the now-playing panel in, or keep it in.
    ShowMedia,
    /// Send the now-playing panel out now.
    HideMedia,
    /// Pause the player, or play it if paused.
    PlayPause,
    /// Skip to the next track.
    Next,
    /// Back to the start of the track, or to the previous track when
    /// already at the start.
    Previous,
    /// Start scanning through the track, until `ScanEnd`.
    Scan(Direction),
    /// The arrow held for a scan has come up.
    ScanEnd,
}

/// Which way a scan runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Back,
    Forward,
}

/// Which part of the picture has the keys. The now-playing panel sets
/// `media` while it is in or on its way in.
#[derive(Resource, Default)]
pub struct Focus {
    pub media: bool,
}

/// The key table: what a press means, given whether Shift is held and who
/// has the keys. `None` is a press that means nothing: a modifier on its
/// own, or a panel chord with no panel to act on.
fn action(key: &Key, shift: bool, media: bool) -> Option<Action> {
    match (key, shift, media) {
        (Key::Space, false, false) => Some(Action::ShowMedia),
        (Key::Space, false, true) => Some(Action::PlayPause),
        (Key::Space, true, true) => Some(Action::HideMedia),
        (Key::Space, true, false) => None,
        (Key::ArrowRight, false, true) => Some(Action::Next),
        (Key::ArrowLeft, false, true) => Some(Action::Previous),
        (Key::Shift | Key::Control | Key::Alt | Key::AltGraph | Key::Super | Key::Meta | Key::Hyper | Key::Fn, ..) => None,
        (other, ..) => Some(Action::End(format!("key {other:?}"))),
    }
}

/// An arrow that is down: the tap it will be if it comes up soon, whether
/// holding it has become a scan, and when it came up, if it has.
struct Held {
    key: Key,
    tap: Action,
    since: f32,
    scanning: bool,
    up: Option<f32>,
}

/// The key events in their order, each to its action, then the frame's
/// look at any arrow still down. Whether Shift is down is kept from the
/// same stream, so a chord reads right however the events fall across
/// frames.
fn keys(mut events: MessageReader<KeyboardInput>, focus: Res<Focus>, time: Res<Time>, mut shift: Local<bool>, mut held: Local<Option<Held>>, mut actions: MessageWriter<Action>) {
    let now = time.elapsed_secs();
    for event in events.read() {
        if let Some(a) = read(&event.logical_key, event.state == ButtonState::Pressed, event.repeat, focus.media, &mut shift, &mut held, now) {
            debug!("key {:?} shift={} media={}: {a:?}", event.logical_key, *shift, focus.media);
            actions.write(a);
        }
    }
    if let Some(a) = hold(&mut held, now) {
        actions.write(a);
    }
}

/// One key event: keeps `shift`, and gives the action of a first press.
/// An arrow's press is kept in `held`, and its release noted there, for
/// `hold` to act on in time.
fn read(key: &Key, pressed: bool, repeat: bool, media: bool, shift: &mut bool, held: &mut Option<Held>, now: f32) -> Option<Action> {
    if *key == Key::Shift && !repeat {
        *shift = pressed;
    }
    if repeat {
        return None;
    }
    if let Some(h) = held.as_mut().filter(|h| h.key == *key) {
        h.up = (!pressed).then_some(now);
        return None;
    }
    if !pressed {
        return None;
    }
    match action(key, *shift, media)? {
        tap @ (Action::Next | Action::Previous) => {
            *held = Some(Held { key: key.clone(), tap, since: now, scanning: false, up: None });
            None
        }
        a => Some(a),
    }
}

/// The frame's look at an arrow held: up for `GRACE`, it is let go, as the
/// tap it was or the end of the scan it became; down for `HOLD`, the scan
/// starts, once.
fn hold(held: &mut Option<Held>, now: f32) -> Option<Action> {
    let h = held.as_mut()?;
    if h.up.is_some_and(|up| now - up >= GRACE) {
        let h = held.take()?;
        return Some(if h.scanning { Action::ScanEnd } else { h.tap });
    }
    if h.scanning || now - h.since < HOLD {
        return None;
    }
    h.scanning = true;
    Some(Action::Scan(if h.tap == Action::Next { Direction::Forward } else { Direction::Back }))
}

/// A click, the wheel, or the pointer moving more than a little: the end.
fn pointer(mut buttons: MessageReader<MouseButtonInput>, mut wheel: MessageReader<MouseWheel>, mut motion: MessageReader<MouseMotion>, mut drifted: Local<Vec2>, mut actions: MessageWriter<Action>) {
    *drifted += motion.read().map(|m| m.delta).sum::<Vec2>();
    let why = buttons.read().next().map(|b| format!("button {:?}", b.button))
        .or_else(|| wheel.read().next().map(|_| "wheel".to_string()))
        .or_else(|| (drifted.length() > POINTER_SLACK).then(|| format!("pointer moved {:.0} px", drifted.length())));
    if let Some(why) = why {
        actions.write(Action::End(why));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letter(c: &str) -> Key {
        Key::Character(c.into())
    }

    #[test]
    fn space_brings_the_panel_in_then_plays_or_pauses_and_any_other_key_ends_the_run() {
        assert_eq!(action(&Key::Space, false, false), Some(Action::ShowMedia));
        assert_eq!(action(&Key::Space, false, true), Some(Action::PlayPause));
        assert!(matches!(action(&letter("a"), false, false), Some(Action::End(_))));
        assert!(matches!(action(&Key::Escape, false, true), Some(Action::End(_))));
        assert!(matches!(action(&letter("A"), true, true), Some(Action::End(_))), "shifted letters end it too");
    }

    #[test]
    fn the_arrows_skip_with_the_panel_in_and_end_the_run_without_it() {
        assert_eq!(action(&Key::ArrowRight, false, true), Some(Action::Next));
        assert_eq!(action(&Key::ArrowLeft, false, true), Some(Action::Previous));
        assert!(matches!(action(&Key::ArrowRight, false, false), Some(Action::End(_))));
        assert!(matches!(action(&Key::ArrowLeft, false, false), Some(Action::End(_))));
        assert!(matches!(action(&Key::ArrowRight, true, true), Some(Action::End(_))), "with Shift it is some other key");
    }

    #[test]
    fn shift_space_sends_the_panel_out_and_is_nothing_without_one() {
        assert_eq!(action(&Key::Space, true, true), Some(Action::HideMedia));
        assert_eq!(action(&Key::Space, true, false), None);
    }

    #[test]
    fn a_chord_reads_right_from_the_stream_whatever_the_frames() {
        // Shift down, Space down and up, Shift up: one hide, nothing else,
        // whether the events come in one frame or several.
        let mut shift = false;
        let mut held = None;
        let events = [(Key::Shift, true), (Key::Space, true), (Key::Space, false), (Key::Shift, false), (Key::Space, true)];
        let actions: Vec<_> = events.iter().filter_map(|(k, down)| read(k, *down, false, true, &mut shift, &mut held, 0.0)).collect();
        assert_eq!(actions, [Action::HideMedia, Action::PlayPause]);
        assert!(!shift);
        // A held key repeating is not pressed again.
        assert_eq!(read(&Key::Space, true, true, true, &mut shift, &mut held, 0.0), None);
    }

    #[test]
    fn an_arrow_tapped_skips_once_released_and_held_scans_until_released() {
        let (mut shift, mut held) = (false, None);
        // A tap: nothing on the press or the release, the skip once the release has stood.
        assert_eq!(read(&Key::ArrowRight, true, false, true, &mut shift, &mut held, 0.0), None);
        assert_eq!(hold(&mut held, 0.1), None);
        assert_eq!(read(&Key::ArrowRight, false, false, true, &mut shift, &mut held, 0.2), None);
        assert_eq!(hold(&mut held, 0.2 + GRACE + 0.01), Some(Action::Next));
        assert!(held.is_none());
        // A hold: the scan once it has been down long enough, the end after the release, no skip.
        assert_eq!(read(&Key::ArrowLeft, true, false, true, &mut shift, &mut held, 1.0), None);
        assert_eq!(hold(&mut held, 1.2), None);
        assert_eq!(hold(&mut held, 1.0 + HOLD), Some(Action::Scan(Direction::Back)));
        assert_eq!(hold(&mut held, 2.0), None, "the scan starts once");
        assert_eq!(read(&Key::ArrowLeft, true, true, true, &mut shift, &mut held, 2.1), None, "the key repeating changes nothing");
        assert_eq!(read(&Key::ArrowLeft, false, false, true, &mut shift, &mut held, 3.0), None);
        assert_eq!(hold(&mut held, 3.0 + GRACE + 0.01), Some(Action::ScanEnd));
        // Some other key coming up while an arrow is down is nothing, and the arrow stays held.
        assert_eq!(read(&Key::ArrowRight, true, false, true, &mut shift, &mut held, 4.0), None);
        assert_eq!(read(&Key::Space, false, false, true, &mut shift, &mut held, 4.1), None);
        assert_eq!(read(&Key::ArrowRight, false, false, true, &mut shift, &mut held, 4.2), None);
        assert_eq!(hold(&mut held, 4.2 + GRACE + 0.01), Some(Action::Next));
    }

    #[test]
    fn a_keyboard_repeating_as_releases_and_presses_reads_as_one_hold() {
        // Right down, then up and down again every 20 ms for a second, as
        // such a keyboard sends it: one scan, one end, never a skip.
        let (mut shift, mut held) = (false, None);
        let mut out = vec![];
        let mut t = 0.0;
        out.extend(read(&Key::ArrowRight, true, false, true, &mut shift, &mut held, t));
        while t < 1.0 {
            t += 0.01;
            out.extend(read(&Key::ArrowRight, false, false, true, &mut shift, &mut held, t));
            out.extend(hold(&mut held, t));
            t += 0.01;
            out.extend(read(&Key::ArrowRight, true, false, true, &mut shift, &mut held, t));
            out.extend(hold(&mut held, t));
        }
        out.extend(read(&Key::ArrowRight, false, false, true, &mut shift, &mut held, t));
        out.extend(hold(&mut held, t + GRACE + 0.01));
        assert_eq!(out, [Action::Scan(Direction::Forward), Action::ScanEnd]);
    }

    #[test]
    fn a_modifier_alone_is_nothing() {
        assert_eq!(action(&Key::Shift, false, false), None);
        assert_eq!(action(&Key::Control, false, true), None);
        assert_eq!(action(&Key::Shift, true, true), None);
    }
}
