//! Playback of a recorded scrcpy wire file — the pipeline's stand-in for a
//! real device. Lets decode, render and sound be verified without hardware.
//!
//! The file format is exactly what [`crate::mirror`] reads on the wire
//! (device meta, codec id, session/media packets); the audio sidecar is raw
//! s16le stereo 48 kHz. Frames are paced by their PTS so playback runs at
//! recording speed.

use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

use pantul_video::EncodedFrame;

use crate::mirror::Packet;

/// The recorded video stream as a [`FrameSource`].
pub struct FixtureSource {
    data: Vec<u8>,
    pos: usize,
    /// PTS of the last returned frame (µs).
    pts: u64,
    started: Option<Instant>,
    done: bool,
}

impl FixtureSource {
    /// Loads a `.scrcpy` wire file, skipping the device meta and codec id.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let mut data = Vec::new();
        std::fs::File::open(path)
            .and_then(|mut f| f.read_to_end(&mut data))
            .map_err(|e| format!("fixture {}: {e}", path.display()))?;
        if data.len() < 64 + 4 {
            return Err(format!("fixture {}: too short", path.display()));
        }
        Ok(Self {
            data,
            pos: 64 + 4, // device meta + codec id
            pts: 0,
            started: None,
            done: false,
        })
    }

    fn next_packet(&mut self) -> Option<Packet> {
        if self.pos + 12 > self.data.len() {
            if !self.done {
                self.done = true;
                log::info!("fixture: stream ended");
            }
            return None;
        }
        let head = &self.data[self.pos..self.pos + 12];
        let word = |i: usize| u32::from_be_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        // Session packets are exactly 12 bytes; media packets carry a length.
        if head[0] & 0x80 != 0 {
            self.pos += 12;
            return Some(Packet::Session {
                width: word(4),
                height: word(8),
                client_resized: false,
            });
        }
        let len = word(8) as usize;
        if self.pos + 12 + len > self.data.len() {
            return None;
        }
        let body = self.data[self.pos + 12..self.pos + 12 + len].to_vec();
        self.pos += 12 + len;
        let flags = u64::from_be_bytes(head[..8].try_into().unwrap());
        Some(Packet::Media {
            pts: flags & ((1 << 61) - 1),
            key: flags & (1 << 61) != 0,
            data: body,
        })
    }
}

impl pantul_video::FrameSource for FixtureSource {
    fn next_frame(&mut self, timeout: Duration) -> Option<EncodedFrame> {
        let _ = timeout; // pacing is by PTS, not by the caller's timeout
        if self.done {
            return None;
        }
        loop {
            match self.next_packet()? {
                Packet::Session { .. } => {} // the stage tracks size on its own
                Packet::Media { pts, key, data } => {
                    // Pace: wait out the gap to this frame's PTS.
                    let start = *self.started.get_or_insert_with(Instant::now);
                    let due = start + Duration::from_micros(pts);
                    let now = Instant::now();
                    if due > now {
                        std::thread::sleep(due - now);
                    }
                    self.pts = pts;
                    return Some(EncodedFrame {
                        annex_b: data,
                        pts_us: Some(pts),
                        keyframe: key,
                    });
                }
                Packet::Config(_) => {} // parameter sets ride inside frames too
            }
        }
    }

    fn codec(&self) -> pantul_video::Codec {
        pantul_video::Codec::H264
    }
}

/// Feeds the recorded PCM to the jitter buffer in ~10 ms chunks, paced at
/// real time so it stays in sync with the video.
pub fn feed_fixture_audio(
    path: &std::path::Path,
    jitter: std::sync::Arc<std::sync::Mutex<pantul_audio::JitterBuffer>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    use std::sync::atomic::Ordering::Relaxed;
    let f = std::fs::File::open(path).map_err(|e| format!("fixture {}: {e}", path.display()))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut f = std::io::BufReader::new(f);
    // 10 ms of stereo s16 at 48 kHz = 480 frames * 2 ch * 2 B.
    const CHUNK: usize = 480 * 2 * 2;
    let mut buf = vec![0u8; CHUNK];
    let started = Instant::now();
    let mut played: u64 = 0;
    while f.read_exact(&mut buf).is_ok() {
        if stop.load(Relaxed) {
            return Ok(());
        }
        let mut samples = vec![0i16; CHUNK / 2];
        for (i, chunk) in buf.as_chunks::<2>().0.iter().enumerate() {
            samples[i] = i16::from_le_bytes(*chunk);
        }
        jitter.lock().unwrap().feed(&samples);
        played += CHUNK as u64;
        // Real-time pacing: the byte offset maps 1:1 to microseconds (48k * 4 B/s).
        let due = started + Duration::from_micros(played / 96); // 48000*4/1e6 = 0.192 → per byte 1/96 µs
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        }
    }
    let _ = f.seek(SeekFrom::End(0));
    let _ = len;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pantul_video::FrameSource as _;

    /// The committed fixture, relative to this crate.
    fn fixture_path() -> std::path::PathBuf {
        let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        manifest_dir.join("../../apps/desktop/fixtures/synthetic-640x360.scrcpy")
    }

    #[test]
    fn loads_and_parses_the_committed_fixture() {
        let mut src = FixtureSource::load(&fixture_path()).expect("fixture loads");
        assert_eq!(src.codec(), pantul_video::Codec::H264);
        let mut frames = 0;
        let mut keyframes = 0;
        let started = Instant::now();
        while let Some(f) = src.next_frame(Duration::from_secs(5)) {
            frames += 1;
            if f.keyframe {
                keyframes += 1;
            }
            if frames > 100 {
                break; // 2 s of 30 fps is 60 frames; don't pace the whole file in tests
            }
        }
        assert!(frames >= 60, "expected the whole recording, got {frames}");
        assert!(keyframes >= 2, "expected IDR frames, got {keyframes}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "pacing ran away"
        );
    }

    #[test]
    fn rejects_short_files() {
        let p = std::env::temp_dir().join(format!("pantul-fixture-short-{}", std::process::id()));
        std::fs::write(&p, [0u8; 10]).unwrap();
        assert!(FixtureSource::load(&p).is_err());
        let _ = std::fs::remove_file(&p);
    }
}
