# spectrum

The spectrum of what the speakers play, for a Rust program that wants to
draw it: one level for each of a few dozen frequency bands, each with a peak
that is thrown up and falls back, and a presence that comes in with the music
and goes out with the silence. The screensaver's `src/spectrum.rs` is its
consumer; it has no Bevy in it and could serve any program.

## Where the sound comes from

PipeWire gives every sink a monitor: what the sink is playing, as a stream
anyone may record. It is the tap a desktop visualiser uses, so the spectrum
is of what is heard in the room, a notification over the music included, not
of one player's track.

```
pw-record -P '{ stream.capture.sink = true }' --format f32 --rate 48000 \
          --channels 2 --latency 20ms --raw -
```

writes the default sink's monitor to stdout as interleaved little-endian f32
stereo, 48 000 frames a second. With no `--target` it follows the default
sink. The crate runs it as a child process and reads the pipe; `pw-record` is
in the `pipewire-audio` package.

The child must never outlive the program. Stopping kills it and waits for it.
Before it runs, the child asks the kernel for SIGTERM when its parent dies
(`PR_SET_PDEATHSIG`), and exits at once if the parent is already gone, so a
crash or a `kill -9` takes it too. The kernel ties that signal to the thread
that spawned the child, so every spawn comes from the analyzer's one
long-lived worker thread. A child that exits on its own is started again
after a second, then two, doubling to thirty, and from a second again once a
child has delivered sound. With no `pw-record` on PATH there is one warning
and no spectrum.

## How the sound becomes bands

Every 10 ms of sound (480 frames), the worker:

1. Mixes to mono into a ring of the last 8192 samples.
2. Takes two FFTs, each through a Hann window: the last 8192 samples for the
   bands below 300 Hz, where a short window cannot tell bass notes apart, and
   the last 2048 for the rest, so a hi-hat stays sharp in time. Each
   magnitude is divided by half the window's sum, so a full-scale sine reads
   0 dB in either.
3. Reads the bands, spaced evenly in log frequency from 40 Hz to 16 kHz: the
   largest bin between a band's edges, or, for a band narrower than a bin
   (the lowest), the magnitude interpolated at its centre.
4. Gates: if the loudest band is under -55 dB, before any tilt, it is
   silence, and every level is 0.
5. Tilts: 4.5 dB an octave added above 1 kHz and taken away below it, since
   music has less treble than bass and the right of the picture would
   otherwise stay dark.
6. Scales: a ceiling follows the loudest band, up at once and down at 3 dB a
   second, never under -40 dB, and a band's level is how far it stands above
   the ceiling less 40 dB, over those 40 dB. So the picture does not depend
   on the volume knob.

The worker counts time in samples, never on a clock, so the same sound gives
the same levels however fast it is read. The latest levels wait under a
mutex.

Everything that depends on time is done in `Analyzer::read`, on the clock the
caller hands it: each level rises toward its target with a 15 ms time
constant and falls with 180 ms; a peak jumps to any level above it, holds
0.4 s, then falls with an acceleration of 2.5 levels a second squared until it
meets the level; the presence comes in over half a second of sound and goes
out over two of silence. The motion is the same at any frame rate.

A read also says which peaks landed since the last (`Frame::hits`: a peak
that was carried up and that the level has turned down from, at the height
it was thrown to, at most once a hold, none below 0.1 high, and only after
the level climbed to it 0.05 from its lowest since the band last landed, so
a held note lands at its onset and not on every wobble), and
whether there is sound now (`Frame::sound`: listening, and the latest
analysis passed the gate), whose fall is the moment the music stops. A
capture child that exits leaves bands of nothing behind it, not what it
last heard.

The cost is small: two FFTs every 10 ms.

Dependencies: `rustfft`, `libc` (the death signal, polling the pipe), `log`.
No Bevy.

## Use

```rust
use spectrum::{Analyzer, Frame, Settings, Source};

let mut analyzer = Analyzer::start(Settings::default(), Source::Capture)?;
analyzer.listen(true); // nothing is captured until asked
let mut frame = Frame::default();
// Once a frame:
analyzer.read(seconds, &mut frame);
for (level, peak) in frame.levels.iter().zip(&frame.peaks) { /* draw */ }
analyzer.listen(false); // stops the child
```

`Source::Synth` makes a tone, a sweep, pink noise, a pulse (six seconds of
pink noise, four of silence: the music stopping and starting) or silence in
real time, in place of the capture: for working on a picture with no music.
A `Synth` parses from its name (`"tone=1000".parse()`), and `Synth::NAMES`
lists them.
`Source::Reader` reads `pw-record`'s format from anything that reads, as fast
as it comes.

## Watching it

```
cargo run -p spectrum --bin spectrum-dump
cargo run -p spectrum --bin spectrum-dump -- --synth sweep --bands 48
```

prints the bars on one line thirty times a second, from the speakers or from
`--synth NAME`, any of `Synth::NAMES`.
