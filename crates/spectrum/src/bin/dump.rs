//! Prints the bars thirty times a second, on one line: the library against
//! the real sound, or a synthetic one, with no display.
//!
//! spectrum-dump [--synth sweep|pink|silence|tone=HZ] [--bands N]
use std::io::Write;
use std::time::{Duration, Instant};

use spectrum::{Analyzer, Frame, Settings, Source, Synth};

const BARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

fn usage() -> ! {
    eprintln!("usage: spectrum-dump [--synth sweep|pink|silence|tone=HZ] [--bands N]");
    std::process::exit(2);
}

fn main() {
    let mut settings = Settings::default();
    let mut source = Source::Capture;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--synth" => {
                source = Source::Synth(match args.next().as_deref() {
                    Some("sweep") => Synth::Sweep,
                    Some("pink") => Synth::Pink,
                    Some("silence") => Synth::Silence,
                    Some(t) => match t.strip_prefix("tone=").and_then(|hz| hz.parse().ok()) {
                        Some(hz) => Synth::Tone(hz),
                        None => usage(),
                    },
                    None => usage(),
                })
            }
            "--bands" => {
                settings.bands = args
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            _ => usage(),
        }
    }
    let mut analyzer = match Analyzer::start(settings, source) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    analyzer.listen(true);
    let start = Instant::now();
    let mut frame = Frame::default();
    let mut out = std::io::stdout().lock();
    loop {
        analyzer.read(start.elapsed().as_secs_f32(), &mut frame);
        let bars: String = frame
            .levels
            .iter()
            .map(|&l| BARS[((l * frame.presence * 8.0).round() as usize).min(8)])
            .collect();
        let _ = write!(out, "\r{bars} {:>3.0}%", frame.presence * 100.0);
        let _ = out.flush();
        std::thread::sleep(Duration::from_millis(33));
    }
}
