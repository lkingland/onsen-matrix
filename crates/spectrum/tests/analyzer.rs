//! The analyzer whole: a source in, a frame out, and the child it keeps
//! (a stand-in command for `pw-record`, so no sound server is needed).

use std::io::{BufRead, BufReader, Cursor};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use spectrum::analysis::{Bands, RATE};
use spectrum::frames::encode;
use spectrum::{Analyzer, Frame, Settings, Source, Spawn};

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
}

#[test]
fn nothing_is_captured_until_asked() {
    let analyzer = Analyzer::start(
        Settings::default(),
        Source::Command(stand_in("exec sleep 30", 10, 10)),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(analyzer.child(), None);
    assert!(analyzer.started().is_empty());
}

#[test]
fn a_child_that_exits_is_started_again_after_the_backoff() {
    let analyzer = Analyzer::start(
        Settings::default(),
        Source::Command(stand_in("exit 0", 100, 400)),
    )
    .unwrap();
    analyzer.listen(true);
    assert!(
        within(3.0, || analyzer.started().len() >= 5),
        "{} starts",
        analyzer.started().len()
    );
    let started = analyzer.started();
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
    let analyzer = Analyzer::start(
        Settings::default(),
        Source::Command(stand_in("exec sleep 30", 10, 10)),
    )
    .unwrap();
    analyzer.listen(true);
    assert!(within(3.0, || analyzer.child().is_some()));
    let pid = analyzer.child().unwrap();
    assert!(alive(pid));
    drop(analyzer);
    assert!(!alive(pid), "the child {pid} outlived the analyzer");
}

#[test]
fn listening_off_stops_the_child_and_on_twice_starts_one() {
    let analyzer = Analyzer::start(
        Settings::default(),
        Source::Command(stand_in("exec sleep 30", 10, 10)),
    )
    .unwrap();
    analyzer.listen(true);
    analyzer.listen(true);
    assert!(within(3.0, || analyzer.child().is_some()));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(analyzer.started().len(), 1, "on twice is one child");
    let first = analyzer.child().unwrap();

    analyzer.listen(false);
    assert!(within(3.0, || !alive(first)), "off stops the child");
    assert_eq!(analyzer.child(), None);

    analyzer.listen(true);
    assert!(within(3.0, || analyzer.child().is_some()));
    assert_ne!(analyzer.child(), Some(first));
    assert_eq!(analyzer.started().len(), 2);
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
            "helper_holds_a_child",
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
    let analyzer = Analyzer::start(
        Settings::default(),
        Source::Command(stand_in("exec sleep 30", 10, 10)),
    )
    .unwrap();
    analyzer.listen(true);
    assert!(within(3.0, || analyzer.child().is_some()));
    println!("CHILD {}", analyzer.child().unwrap());
    std::thread::sleep(Duration::from_secs(30));
}
