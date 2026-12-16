//! From the bytes on the pipe to mono samples. `pw-record` writes
//! interleaved little-endian f32 stereo, eight bytes a frame, and a read from
//! a pipe ends wherever it ends: mid-sample, mid-frame. What is left over is
//! carried to the next read.

/// Bytes in one frame: two channels of f32.
const FRAME: usize = 8;

/// Assembles frames across reads.
#[derive(Debug, Default)]
pub struct Frames {
    carry: [u8; FRAME],
    held: usize,
}

impl Frames {
    /// Appends the mono samples, `(left + right) / 2`, of every frame
    /// `bytes` completes to `out`; keeps the rest for the next call.
    pub fn push(&mut self, mut bytes: &[u8], out: &mut Vec<f32>) {
        if self.held > 0 {
            let take = (FRAME - self.held).min(bytes.len());
            self.carry[self.held..self.held + take].copy_from_slice(&bytes[..take]);
            self.held += take;
            bytes = &bytes[take..];
            if self.held < FRAME {
                return;
            }
            out.push(mono(&self.carry));
            self.held = 0;
        }
        let (frames, rest) = bytes.as_chunks::<FRAME>();
        for frame in frames {
            out.push(mono(frame));
        }
        self.carry[..rest.len()].copy_from_slice(rest);
        self.held = rest.len();
    }
}

fn mono(frame: &[u8]) -> f32 {
    let left = f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
    let right = f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
    (left + right) / 2.0
}

/// The bytes `pw-record` would write for these stereo frames: used by the
/// synthetic sources and the tests.
pub fn encode(frames: impl IntoIterator<Item = (f32, f32)>) -> Vec<u8> {
    let mut out = Vec::new();
    for (l, r) in frames {
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&r.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_frames() -> (Vec<u8>, Vec<f32>) {
        let frames: Vec<(f32, f32)> = (0..5)
            .map(|i| (i as f32 * 0.25, -(i as f32) * 0.125 + 0.5))
            .collect();
        let mono = frames.iter().map(|(l, r)| (l + r) / 2.0).collect();
        (encode(frames), mono)
    }

    #[test]
    fn frames_split_at_every_offset_come_out_whole() {
        let (bytes, want) = sample_frames();
        for cut in 0..=bytes.len() {
            let (mut f, mut out) = (Frames::default(), Vec::new());
            f.push(&bytes[..cut], &mut out);
            f.push(&bytes[cut..], &mut out);
            assert_eq!(out, want, "cut at byte {cut}");
        }
        for a in 0..=bytes.len() {
            for b in a..=bytes.len() {
                let (mut f, mut out) = (Frames::default(), Vec::new());
                f.push(&bytes[..a], &mut out);
                f.push(&bytes[a..b], &mut out);
                f.push(&bytes[b..], &mut out);
                assert_eq!(out, want, "cuts at {a} and {b}");
            }
        }
    }

    #[test]
    fn a_byte_at_a_time_and_a_partial_frame_held_back() {
        let (bytes, want) = sample_frames();
        let (mut f, mut out) = (Frames::default(), Vec::new());
        for b in &bytes {
            f.push(std::slice::from_ref(b), &mut out);
        }
        assert_eq!(out, want);
        f.push(&bytes[..5], &mut out);
        assert_eq!(out.len(), want.len(), "five bytes are not a frame");
    }
}
