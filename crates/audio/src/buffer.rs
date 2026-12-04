//! The jitter buffer: absorbs network jitter, keeps lip sync, drops late data.

pub const CHANNELS: usize = 2;
pub const SAMPLE_RATE: u32 = 48_000;

pub fn frames_ms(frames: usize) -> f32 {
    frames as f32 * 1000.0 / SAMPLE_RATE as f32
}

/// A fixed-size ring of interleaved stereo s16 samples, fed in network order
/// and pulled by the audio thread. Starved pulls fill silence and resync by
/// dropping the backlog, so lip sync recovers instead of drifting.
#[derive(Debug)]
pub struct JitterBuffer {
    buf: Vec<i16>,
    read: usize,
    written: usize,
    /// Start playing once this much is buffered.
    target_ms: f32,
    started: bool,
    pub underruns: u64,
    pub dropped_frames: u64,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new(60.0)
    }
}

impl JitterBuffer {
    /// One second of audio, the hard ceiling.
    const CAP: usize = SAMPLE_RATE as usize * CHANNELS;

    pub fn new(target_ms: f32) -> Self {
        Self {
            buf: vec![0; Self::CAP],
            read: 0,
            written: 0,
            target_ms: target_ms.clamp(5.0, 400.0),
            started: false,
            underruns: 0,
            dropped_frames: 0,
        }
    }

    fn avail(&self) -> usize {
        self.written - self.read
    }

    /// Appends interleaved stereo samples; drops the oldest data on overflow.
    pub fn feed(&mut self, samples: &[i16]) {
        for &s in samples {
            self.buf[self.written % Self::CAP] = s;
            self.written += 1;
        }
        let overflow = self.avail().saturating_sub(Self::CAP);
        if overflow > 0 {
            self.read += overflow;
            self.dropped_frames += (overflow / CHANNELS) as u64;
        }
    }

    /// Fills `out` (interleaved stereo, `out.len()` a multiple of [`CHANNELS`]).
    /// Returns true when real audio played.
    pub fn pull(&mut self, out: &mut [i16]) -> bool {
        if !self.started {
            if frames_ms(self.avail() / CHANNELS) < self.target_ms {
                out.fill(0);
                self.underruns += 1;
                return false;
            }
            self.started = true;
        }
        if self.avail() >= out.len() {
            for slot in out.iter_mut() {
                *slot = self.buf[self.read % Self::CAP];
                self.read += 1;
            }
            true
        } else {
            out.fill(0);
            self.read = self.written; // drop the backlog: resync, no drift
            self.underruns += 1;
            false
        }
    }

    /// How much is buffered right now, in milliseconds.
    pub fn queue_ms(&self) -> f32 {
        frames_ms(self.avail() / CHANNELS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_then_pull_plays_everything() {
        let mut jb = JitterBuffer::new(10.0);
        jb.feed(&[100i16; 4800 * CHANNELS]); // 100 ms
        let mut out = vec![0i16; 480 * CHANNELS]; // 10 ms per pull
        let mut pulls = 0;
        while jb.queue_ms() >= 10.0 {
            assert!(jb.pull(&mut out), "buffered audio must play");
            pulls += 1;
            if pulls > 20 {
                panic!("buffer did not drain");
            }
        }
        assert!(pulls >= 10);
        assert_eq!(out[0], 100);
    }

    #[test]
    fn prebuffer_then_starvation_fills_silence() {
        let mut jb = JitterBuffer::new(10.0);
        let mut out = vec![0i16; 480 * CHANNELS];
        assert!(!jb.pull(&mut out));
        assert_eq!(jb.underruns, 1);
    }

    #[test]
    fn resync_on_starvation_drops_backlog() {
        let mut jb = JitterBuffer::new(5.0);
        jb.feed(&[7i16; 2400 * CHANNELS]); // 50 ms: starts playing
        let mut out = vec![0i16; 480 * CHANNELS];
        assert!(jb.pull(&mut out));
        // Drain below a full pull, then pull again: silence + resync, no panic.
        while jb.queue_ms() > 5.0 {
            jb.pull(&mut out);
        }
        jb.feed(&[9i16; 24 * CHANNELS]); // 0.5 ms — less than one pull
        assert!(!jb.pull(&mut out));
        assert_eq!(jb.queue_ms(), 0.0);
    }
}
