//! The analyzer whole: a source in, a frame out, and the child it keeps
//! (a stand-in command for `pw-record`, so no sound server is needed); and
//! the capture's own life, child by child.

use std::io::{BufRead, BufReader, Cursor};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::analysis::{Bands, RATE};
use crate::capture::{Capture, Spawn};
use crate::frames::encode;
use crate::{Analyzer, Frame, Input, Settings, Source};

/// Polls `test` every 10 ms for up to `seconds`.
fn within(seconds: f32, mut test: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f32(seconds);
    while Instant::now() < end {
        if test() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    test()
}

/// Whether a process with this id still exists (a zombie counts).
fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

fn stand_in(script: &str, first_ms: u64, max_ms: u64) -> Spawn {
    Spawn {
        program: "sh".into(),
        args: vec!["-c".into(), script.into()],
        first: Duration::from_millis(first_ms),
        max: Duration::from_millis(max_ms),
    }
}

/// An analyzer on a stand-in command.
fn on_command(spawn: Spawn) -> Analyzer {
    Analyzer::launch(Settings::default(), Input::Command(spawn)).unwrap()
}

/// When the analyzer's count of children moves, for `seconds` or until
/// there have been `count`.
fn start_times(analyzer: &Analyzer, count: u32, seconds: f32) -> Vec<Instant> {
    let (end, mut seen, mut times) = (
        Instant::now() + Duration::from_secs_f32(seconds),
        0,
        Vec::new(),
    );
    while Instant::now() < end && seen < count {
        let starts = analyzer.starts();
        if starts != seen {
            seen = starts;
            times.push(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    times
}

fn tone_bytes(hz: f32, seconds: f32) -> Vec<u8> {
    let n = (RATE * seconds) as usize;
    encode((0..n).map(|i| {
        let s = (std::f32::consts::TAU * hz * i as f32 / RATE).sin();
        (s, s)
    }))
}

#[test]
fn a_tone_read_through_the_worker_lights_its_band() {
    let analyzer = Analyzer::start(
        Settings::default(),
        Source::Reader(Box::new(Cursor::new(tone_bytes(1000.0, 1.0)))),
    );
    let mut analyzer = analyzer.expect("started");
    analyzer.listen(true);
    assert!(
        within(5.0, || analyzer.generation() >= 100),
        "a hundred analyses in a second of sound"
    );
    let mut frame = Frame::default();
    for i in 0..=60 {
        analyzer.read(i as f32 / 60.0, &mut frame);
    }
    let bands = Bands::new(96);
    let want = bands
        .edges
        .iter()
        .position(|&(lo, hi)| lo <= 1000.0 && 1000.0 < hi)
        .unwrap();
    let loudest = (0..96)
        .max_by(|&a, &b| frame.levels[a].total_cmp(&frame.levels[b]))
        .unwrap();
    assert_eq!(loudest, want);
    assert!(frame.levels[want] > 0.9);
    assert_eq!(frame.presence, 1.0);
    assert!(frame.sound, "there is sound");
}

#[test]
fn a_held_note_through_the_worker_leaves_no_drops() {
    // Through the real analysis, in real time, a steady tone wobbles a
    // little from hop to hop; a peak must not land on every wobble, or a
    // held note rains.
    let notes: Vec<_> = [80.0, 1000.0]
        .into_iter()
        .map(|hz| {
            let a = Analyzer::start(Settings::default(), Source::Synth(crate::Synth::Tone(hz)))
                .unwrap();
            a.listen(true);
            (hz, a)
        })
        .collect();
    let start = Instant::now();
    let mut frames: Vec<_> = notes.iter().map(|_| Frame::default()).collect();
    let mut hits = vec![0; notes.len()];
    let mut moved = vec![0u64; notes.len()];
    let mut notes = notes;
    while start.elapsed() < Duration::from_millis(3500) {
        let now = start.elapsed().as_secs_f32();
        for (i, (_, a)) in notes.iter_mut().enumerate() {
            let before = frames[i].levels.clone();
            a.read(now, &mut frames[i]);
            // Once the note has settled.
            if now > 1.0 {
                hits[i] += frames[i].hits.iter().filter(|&&h| h > 0.0).count();
                moved[i] += u64::from(before != frames[i].levels);
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    for (i, (hz, _)) in notes.iter().enumerate() {
        assert!(
            moved[i] > 50,
            "{hz} Hz: the levels moved as the analysis did ({})",
            moved[i]
        );
        assert_eq!(hits[i], 0, "{hz} Hz");
    }
}

#[test]
fn silence_through_the_worker_shows_nothing() {
    let silence = encode(std::iter::repeat_n((0.0, 0.0), RATE as usize));
    let analyzer = Analyzer::start(
        Settings::default(),
        Source::Reader(Box::new(Cursor::new(silence))),
    )
    .unwrap();
    analyzer.listen(true);
    assert!(within(5.0, || analyzer.generation() >= 100));
    let mut analyzer = analyzer;
    let mut frame = Frame::default();
    for i in 0..=60 {
        analyzer.read(i as f32 / 60.0, &mut frame);
    }
    assert!(frame.levels.iter().all(|&l| l == 0.0));
    assert_eq!(frame.presence, 0.0);
    assert!(!frame.sound, "there is none");
}

#[test]
fn the_test_sounds_are_named_as_the_docs_say() {
    use crate::Synth;
    assert_eq!("tone=1000".parse::<Synth>().ok(), Some(Synth::Tone(1000.0)));
    assert_eq!("sweep".parse::<Synth>().ok(), Some(Synth::Sweep));
    assert_eq!("pink".parse::<Synth>().ok(), Some(Synth::Pink));
    assert_eq!("silence".parse::<Synth>().ok(), Some(Synth::Silence));
    assert_eq!("pulse".parse::<Synth>().ok(), Some(Synth::Pulse));
    for wrong in ["", "tone=", "tone=loud", "Pink", "1000"] {
        let e = wrong.parse::<Synth>().unwrap_err().to_string();
        assert!(e.contains(Synth::NAMES), "{wrong:?}: {e}");
    }
    for name in ["sweep", "pink", "pulse", "silence", "tone=HZ"] {
        assert!(Synth::NAMES.contains(name), "{name} is listed");
    }
}

#[test]
fn a_pulse_is_pink_noise_then_silence_by_turns() {
    let mut g = crate::synth::Generator::new(crate::Synth::Pulse);
    let mut out = Vec::new();
    let second = RATE as usize;
    g.fill(10 * second, &mut out);
    let loud = |from: f32, to: f32| {
        out[(from * RATE) as usize..(to * RATE) as usize]
            .iter()
            .fold(0.0f32, |m, s| m.max(s.abs()))
    };
    assert!(loud(0.0, 6.0) > 0.05, "sound for six seconds");
    assert_eq!(loud(6.0, 10.0), 0.0, "then four of silence");
    out.clear();
    g.fill(second, &mut out);
    assert!(out.iter().any(|s| *s != 0.0), "then sound again");
}

#[test]
fn nothing_is_captured_until_asked() {
    let analyzer = on_command(stand_in("exec sleep 30", 10, 10));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(analyzer.child(), None);
    assert_eq!(analyzer.starts(), 0);
}

#[test]
fn a_child_that_exits_is_started_again_after_the_backoff() {
    let analyzer = on_command(stand_in("exit 0", 100, 400));
    analyzer.listen(true);
    let started = start_times(&analyzer, 5, 3.0);
    assert_eq!(started.len(), 5, "five starts in three seconds");
    let gaps: Vec<f32> = started
        .windows(2)
        .map(|w| (w[1] - w[0]).as_secs_f32())
        .collect();
    // 100 ms, doubling, to at most 400 ms; each gap at least its backoff
    // and not much more (a poll's wait, a scheduler's slack).
    for (gap, want) in gaps.iter().zip([0.1, 0.2, 0.4, 0.4]) {
        assert!(*gap >= want * 0.95 && *gap < want + 0.15, "gaps {gaps:?}");
    }
}

#[test]
fn dropping_the_analyzer_leaves_no_child() {
    let analyzer = on_command(stand_in("exec sleep 30", 10, 10));
    analyzer.listen(true);
    assert!(within(3.0, || analyzer.child().is_some()));
    let pid = analyzer.child().unwrap();
    assert!(alive(pid));
    drop(analyzer);
    assert!(!alive(pid), "the child {pid} outlived the analyzer");
}

#[test]
fn listening_off_stops_the_child_and_on_twice_starts_one() {
    let analyzer = on_command(stand_in("exec sleep 30", 10, 10));
    analyzer.listen(true);
    analyzer.listen(true);
    assert!(within(3.0, || analyzer.child().is_some()));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(analyzer.starts(), 1, "on twice is one child");
    let first = analyzer.child().unwrap();

    analyzer.listen(false);
    assert!(within(3.0, || !alive(first)), "off stops the child");
    assert_eq!(analyzer.child(), None);

    analyzer.listen(true);
    assert!(within(3.0, || analyzer.child().is_some()));
    assert_ne!(analyzer.child(), Some(first));
    assert_eq!(analyzer.starts(), 2);
}

/// The death signal, from outside: a helper process (this test binary,
/// run again) starts an analyzer with a child that writes nothing and says
/// the child's pid; the helper is killed with SIGKILL, which runs no Drop;
/// the child must go anyway.
#[test]
fn a_killed_program_takes_its_child_with_it() {
    let mut helper = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::helper_holds_a_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("SPECTRUM_DEATH_HELPER", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(helper.stdout.take().unwrap()).lines();
    let pid: u32 = loop {
        let line = lines
            .next()
            .expect("the helper says its child's pid")
            .unwrap();
        // libtest prints its own "test name ... " before the helper's line.
        if let Some((_, pid)) = line.split_once("CHILD ") {
            break pid.trim().parse().unwrap();
        }
    };
    assert!(alive(pid));
    helper.kill().unwrap(); // SIGKILL
    let _ = helper.wait();
    let gone = within(3.0, || !alive(pid));
    if !gone {
        // SAFETY: cleaning up the orphan this test made.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    }
    assert!(gone, "the child {pid} outlived a killed program");
}

#[test]
fn helper_holds_a_child() {
    if std::env::var_os("SPECTRUM_DEATH_HELPER").is_none() {
        return;
    }
    let analyzer = on_command(stand_in("exec sleep 30", 10, 10));
    analyzer.listen(true);
    assert!(within(3.0, || analyzer.child().is_some()));
    println!("CHILD {}", analyzer.child().unwrap());
    std::thread::sleep(Duration::from_secs(30));
}

/// Reads from `capture` until `want` samples have come, or `seconds` pass.
fn samples(capture: &mut Capture, want: usize, seconds: f32) -> Vec<f32> {
    let (end, mut buf, mut out) = (
        Instant::now() + Duration::from_secs_f32(seconds),
        vec![0u8; 4096],
        Vec::new(),
    );
    while Instant::now() < end && out.len() < want {
        capture.ensure();
        capture.read(&mut buf, &mut out);
    }
    out
}

/// A directory of the test's own, under the system's temporary one.
fn scratch(name: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("spectrum-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_child_that_dies_mid_frame_leaves_the_next_one_aligned() {
    // The first child writes three bytes and dies; the second writes whole
    // frames. They must come out as written, not shifted by three bytes.
    let dir = scratch("carry");
    let frames: Vec<(f32, f32)> = (0..64)
        .map(|i| (i as f32 / 64.0, -(i as f32) / 128.0))
        .collect();
    let want: Vec<f32> = frames.iter().map(|(l, r)| (l + r) / 2.0).collect();
    std::fs::write(dir.join("frames"), encode(frames)).unwrap();
    let script = format!(
        "cd '{}' && if [ -e once ]; then cat frames; exec sleep 30; else : > once; printf abc; fi",
        dir.display()
    );
    let mut capture = Capture::new(stand_in(&script, 10, 10));
    let got = samples(&mut capture, want.len(), 5.0);
    capture.stop();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(capture.starts, 2, "the second child wrote them");
    assert_eq!(got, want);
}

#[test]
fn when_the_child_exits_the_bands_go_quiet_not_frozen() {
    // A second of a tone, then the child is gone and the next is seconds
    // away: what it last heard must not stand as sound.
    // It lingers a moment after its tone, so a read lands while the tone
    // stands however fast the analysis runs.
    let dir = scratch("exit-tone");
    let file = dir.join("tone.raw");
    std::fs::write(&file, tone_bytes(1000.0, 1.0)).unwrap();
    let script = format!("cat '{}'; sleep 0.5", file.display());
    let analyzer = on_command(stand_in(&script, 5000, 5000));
    analyzer.listen(true);
    let mut analyzer = analyzer;
    let mut frame = Frame::default();
    let (mut t, mut heard) = (0.0, false);
    let quiet = within(4.0, || {
        t += 1.0 / 60.0;
        analyzer.read(t, &mut frame);
        heard |= frame.sound;
        heard && analyzer.child().is_none() && !frame.sound
    });
    assert!(heard, "the tone was heard");
    assert!(quiet, "and once the child was gone, no sound");
    for _ in 0..60 {
        t += 1.0 / 60.0;
        analyzer.read(t, &mut frame);
    }
    assert!(frame.levels.iter().all(|&l| l < 0.05), "the levels fall");
    assert!(frame.presence < 1.0, "and the presence goes out");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_program_is_tried_once_for_the_run() {
    let mut capture = Capture::new(Spawn {
        program: "spectrum-test-no-such-program".into(),
        args: Vec::new(),
        first: Duration::from_millis(1),
        max: Duration::from_millis(1),
    });
    capture.ensure();
    capture.ensure();
    capture.stop(); // off and on again
    std::thread::sleep(Duration::from_millis(5));
    capture.ensure();
    assert_eq!((capture.attempts, capture.starts), (1, 0));
}

#[test]
fn a_child_that_delivered_sound_is_started_again_soon() {
    // Each child writes a frame and exits: sound came, so the wait before
    // the next stays at the first, never doubling.
    let mut capture = Capture::new(stand_in("printf 12345678", 200, 5000));
    let (end, mut buf, mut out, mut seen, mut times) = (
        Instant::now() + Duration::from_millis(1300),
        vec![0u8; 64],
        Vec::new(),
        0,
        Vec::new(),
    );
    while Instant::now() < end {
        capture.ensure();
        if capture.starts != seen {
            seen = capture.starts;
            times.push(Instant::now());
        }
        capture.read(&mut buf, &mut out);
    }
    capture.stop();
    let gaps: Vec<f32> = times
        .windows(2)
        .map(|w| (w[1] - w[0]).as_secs_f32())
        .collect();
    assert!(gaps.len() >= 4, "gaps {gaps:?}");
    assert!(
        gaps.iter().all(|&g| (0.19..0.32).contains(&g)),
        "gaps {gaps:?}"
    );
    assert!(!out.is_empty(), "the frames came through");
}

// A new child starts its analysis clean. The ring held the last
// child's final 170 ms (LONG samples), so the first frames of the next one
// showed sound it never made.

fn silence_bytes(seconds: f32) -> Vec<u8> {
    encode(std::iter::repeat_n((0.0, 0.0), (RATE * seconds) as usize))
}

/// A stand-in whose first child plays `first` and whose every later child
/// plays `later`, each file then lingering `linger` seconds before it exits.
fn first_then(name: &str, first: &[u8], later: &[u8], linger: f32) -> (std::path::PathBuf, String) {
    let dir = scratch(name);
    let (a, b, mark) = (dir.join("a.raw"), dir.join("b.raw"), dir.join("first-done"));
    std::fs::write(&a, first).unwrap();
    std::fs::write(&b, later).unwrap();
    let script = format!(
        "if [ -e '{m}' ]; then cat '{b}'; else touch '{m}'; cat '{a}'; fi; sleep {linger}",
        m = mark.display(),
        a = a.display(),
        b = b.display(),
    );
    (dir, script)
}

/// Every frame child `n` published, in order.
fn frames_of(analyzer: &Analyzer, n: u32) -> Vec<crate::Raw> {
    crate::lock(&analyzer.latest)
        .history
        .iter()
        .filter(|(starts, _)| *starts == n)
        .map(|(_, raw)| raw.clone())
        .collect()
}

fn band_1000() -> usize {
    let bands = Bands::new(Settings::default().bands);
    bands
        .edges
        .iter()
        .position(|&(lo, hi)| lo <= 1000.0 && 1000.0 < hi)
        .unwrap()
}

#[test]
fn a_respawned_child_starts_clean() {
    // A plays a tone and exits; B, started after the backoff, plays silence.
    let (dir, script) = first_then(
        "respawn-clean",
        &tone_bytes(1000.0, 0.5),
        &silence_bytes(0.5),
        0.0,
    );
    let analyzer = on_command(stand_in(&script, 50, 50));
    analyzer.listen(true);
    assert!(
        within(5.0, || frames_of(&analyzer, 2).len() >= 5),
        "the second child published"
    );
    assert!(
        frames_of(&analyzer, 1).iter().any(|r| r.signal),
        "the first child's tone was heard"
    );
    let first = &frames_of(&analyzer, 2)[0];
    assert!(
        !first.signal && first.levels.get(band_1000()).copied().unwrap_or(0.0) == 0.0,
        "B's first frame carries A's tone: signal {}, level {:?}",
        first.signal,
        first.levels.get(band_1000())
    );
    drop(analyzer);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_resumed_listen_starts_clean() {
    // A plays a tone and holds; listening stops and starts again, and the
    // new child plays silence.
    let (dir, script) = first_then(
        "resume-clean",
        &tone_bytes(1000.0, 0.5),
        &silence_bytes(0.5),
        5.0,
    );
    let analyzer = on_command(stand_in(&script, 50, 50));
    analyzer.listen(true);
    assert!(
        within(5.0, || frames_of(&analyzer, 1)
            .iter()
            .filter(|r| r.signal)
            .count()
            >= 20),
        "the tone was heard"
    );
    analyzer.listen(false);
    analyzer.listen(true);
    assert!(
        within(5.0, || frames_of(&analyzer, 2).len() >= 5),
        "the second child published"
    );
    let first = &frames_of(&analyzer, 2)[0];
    assert!(
        !first.signal && first.levels.get(band_1000()).copied().unwrap_or(0.0) == 0.0,
        "the resumed child's first frame carries the old tone: signal {}",
        first.signal
    );
    drop(analyzer);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_child_that_starts_on_a_tone_shows_it_within_a_window() {
    // The clear costs no more than it must: a tone from a child's first
    // sample is the loudest band before one LONG window has filled.
    let (dir, script) = first_then(
        "tone-from-start",
        &silence_bytes(0.5),
        &tone_bytes(1000.0, 0.5),
        0.0,
    );
    let analyzer = on_command(stand_in(&script, 50, 50));
    analyzer.listen(true);
    let window = crate::analysis::LONG.div_ceil(crate::analysis::HOP);
    assert!(
        within(5.0, || frames_of(&analyzer, 2).len() > window),
        "the second child published"
    );
    let shown = frames_of(&analyzer, 2).iter().take(window).position(|r| {
        r.signal
            && (0..r.levels.len()).max_by(|&a, &b| r.levels[a].total_cmp(&r.levels[b]))
                == Some(band_1000())
    });
    assert!(
        shown.is_some(),
        "the tone was not the loudest band within {window} frames"
    );
    // And none of its sound was dropped to get there: a frame for every hop
    // of the half second it played, counted once it is done.
    assert!(
        within(5.0, || analyzer.starts() >= 3),
        "the second child finished"
    );
    let hops = (RATE * 0.5) as usize / crate::analysis::HOP;
    let got = frames_of(&analyzer, 2).len();
    assert!(
        got + 1 >= hops,
        "the second child's half second made {got} frames, want {hops}: sound was dropped"
    );
    drop(analyzer);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Bytes of a 1 kHz tone at `amplitude`, `seconds` long.
fn tone_bytes_at(hz: f32, amplitude: f32, seconds: f32) -> Vec<u8> {
    let n = (RATE * seconds) as usize;
    encode((0..n).map(|i| {
        let s = amplitude * (std::f32::consts::TAU * hz * i as f32 / RATE).sin();
        (s, s)
    }))
}

#[test]
fn the_auto_gain_carries_across_a_new_child() {
    // The reset keeps the ceiling on purpose: music resuming 20 dB
    // quieter reads 20 dB below the top, as it would have with no pause,
    // not at full height as if the analysis had never heard it louder.
    let (dir, script) = first_then(
        "ceiling-carries",
        &tone_bytes_at(1000.0, 1.0, 0.5),
        &tone_bytes_at(1000.0, 0.1, 0.5),
        0.0,
    );
    let analyzer = on_command(stand_in(&script, 50, 50));
    analyzer.listen(true);
    let window = crate::analysis::LONG.div_ceil(crate::analysis::HOP);
    assert!(
        within(5.0, || frames_of(&analyzer, 2).len() > window + 5),
        "the second child published"
    );
    let loud = frames_of(&analyzer, 1)
        .iter()
        .filter_map(|r| r.levels.get(band_1000()).copied())
        .fold(0.0, f32::max);
    assert!(loud > 0.9, "the loud tone stood near full height: {loud}");
    let quiet: Vec<f32> = frames_of(&analyzer, 2)
        .iter()
        .skip(window)
        .filter_map(|r| r.levels.get(band_1000()).copied())
        .collect();
    let top = quiet.iter().copied().fold(0.0, f32::max);
    assert!(
        top > 0.1 && top < 0.75,
        "20 dB down after the boundary reads {top}, want well below full height and above nothing"
    );
    drop(analyzer);
    let _ = std::fs::remove_dir_all(&dir);
}
