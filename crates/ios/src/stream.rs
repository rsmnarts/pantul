//! The iOS display stream: RTP/HEVC from `com.apple.coredevice.displayservice`
//! rebuilt into Annex B access units for the video stage.
//!
//! The transport and negotiation live in the `idevice` crate; this module owns
//! the part that turns packets into frames and feeds the shared video traits,
//! so it can be reasoned about (and tested) without a device attached.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use idevice::services::core_device::display_stream::{is_rtcp, HevcDepacketizer, RtpPacket};
use pantul_video::{Codec, EncodedFrame, FrameSource};

/// Whether an Annex B access unit carries an IRAP picture (HEVC NAL types
/// 16–23), i.e. a frame a decoder can start from.
fn has_irap(annex_b: &[u8]) -> bool {
    let mut i = 0;
    while i + 5 <= annex_b.len() {
        if annex_b[i..].starts_with(&[0, 0, 0, 1]) {
            // `(byte >> 1) & 0x3f` is the HEVC NAL type.
            if (16..=23).contains(&((annex_b[i + 4] >> 1) & 0x3f)) {
                return true;
            }
            i += 4;
        } else {
            i += 1;
        }
    }
    false
}

/// Where the frames come from. Two implementations exist: the live RTP socket
/// (behind `DisplayStream`) and replay of a captured recording, which is how
/// this path is exercised without an iPhone.
pub trait PacketSource: Send {
    /// Next RTP datagram, or `None` when the stream ended / timed out.
    fn next_datagram(&mut self, timeout: Duration) -> Option<Vec<u8>>;
}

/// Reassembles RTP payloads into Annex B HEVC access units.
///
/// The depacketizer emits NAL units as they complete, not access units, so this
/// groups them by RTP timestamp: one timestamp is one picture. A picture ends
/// when the next timestamp starts or when the packet carrying it is the last of
/// the picture (RTP marker).
pub struct HevcFrameSource<S: PacketSource> {
    packets: S,
    depacketizer: HevcDepacketizer,
    /// Microseconds per RTP timestamp tick. iOS sends 90 kHz video RTP.
    tick_us: f64,
    /// First timestamp seen, so output PTS starts at zero.
    base_ts: Option<u32>,
    stop: Arc<AtomicBool>,
    /// Access units produced but not yet handed to the caller, oldest first.
    ready: std::collections::VecDeque<EncodedFrame>,
    /// NAL units of the picture being assembled.
    current: Vec<u8>,
    /// The timestamp of the picture being assembled.
    current_ts: Option<u32>,
}

impl<S: PacketSource> HevcFrameSource<S> {
    pub fn new(packets: S, stop: Arc<AtomicBool>) -> Self {
        Self {
            packets,
            depacketizer: HevcDepacketizer::new(),
            tick_us: 1_000_000.0 / 90_000.0,
            base_ts: None,
            stop,
            ready: std::collections::VecDeque::new(),
            current: Vec::new(),
            current_ts: None,
        }
    }

    /// Closes the picture being assembled, if any.
    ///
    /// The depacketizer injects the parameter sets before every key frame, so
    /// the NAL types in the unit itself are the reliable answer to "is this a
    /// keyframe". `has_parameter_sets()` is not: it stays true once the first
    /// key frame has gone by, which would mark every later frame as one.
    fn close_picture(&mut self) {
        if self.current.is_empty() {
            self.current_ts = None;
            return;
        }
        let annex_b = std::mem::take(&mut self.current);
        let keyframe = has_irap(&annex_b);
        let ts = self.current_ts.take().unwrap_or_default();
        let base = *self.base_ts.get_or_insert(ts);
        let pts = ts.wrapping_sub(base) as f64 * self.tick_us;
        self.ready.push_back(EncodedFrame {
            annex_b,
            pts_us: Some(pts as u64),
            keyframe,
        });
    }

    /// Pulls datagrams until at least one access unit is complete.
    fn fill(&mut self, timeout: Duration) -> Option<()> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return None;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let Some(datagram) = self.packets.next_datagram(remaining) else {
                // `None` is "nothing yet" as much as "the stream ended" (see
                // `PacketSource`), so the picture being assembled is left
                // alone: a late packet may still complete it. RTP's marker bit
                // is what closes the last picture of a stream.
                return (!self.ready.is_empty()).then_some(());
            };
            if is_rtcp(&datagram) {
                continue; // sender reports and acks are not media
            }
            let Some(pkt) = RtpPacket::parse(&datagram) else {
                continue;
            };
            // A new timestamp starts a new picture. Close the previous one, but
            // still feed this packet below: it belongs to the picture that
            // just started, not to the one that ended.
            if self.current_ts.is_some_and(|ts| ts != pkt.timestamp) {
                self.close_picture();
            }
            self.depacketizer
                .push(pkt.sequence_number, pkt.timestamp, pkt.payload);
            let nal = self.depacketizer.take_output();
            if !nal.is_empty() {
                self.current.extend_from_slice(&nal);
                self.current_ts = Some(pkt.timestamp);
            }
            if pkt.marker {
                self.close_picture();
            }
            if !self.ready.is_empty() {
                return Some(());
            }
        }
    }
}

impl<S: PacketSource> FrameSource for HevcFrameSource<S> {
    fn next_frame(&mut self, timeout: Duration) -> Option<EncodedFrame> {
        if self.ready.is_empty() {
            self.fill(timeout)?;
        }
        self.ready.pop_front()
    }

    fn codec(&self) -> Codec {
        Codec::H265 // the DisplayService streams HEVC only
    }

    /// The session lives until the UI stops it, even while no datagram has
    /// arrived yet.
    fn is_live(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
    }
}

/// An in-memory packet source: replay for tests and for captured sessions.
pub struct ReplaySource {
    packets: std::vec::IntoIter<Vec<u8>>,
}

impl ReplaySource {
    pub fn new(packets: Vec<Vec<u8>>) -> Self {
        Self {
            packets: packets.into_iter(),
        }
    }
}

impl PacketSource for ReplaySource {
    fn next_datagram(&mut self, _timeout: Duration) -> Option<Vec<u8>> {
        self.packets.next()
    }
}

/// Shared slot for a stopped stream (the UI can end a session from the panel).
pub fn stop_flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// A handle the UI holds while an iOS session runs.
pub struct IosSession {
    pub udid: String,
    stop: Arc<AtomicBool>,
    pub capture_size: Arc<Mutex<Option<(u32, u32)>>>,
}

impl IosSession {
    pub fn new(udid: &str) -> Self {
        Self {
            udid: udid.to_string(),
            stop: stop_flag(),
            capture_size: Arc::new(Mutex::new(None)),
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn is_live(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One RTP packet carrying a whole NAL unit. `marker` is set on the last
    /// packet of a picture, as on a real stream.
    fn rtp_part(seq: u16, ts: u32, payload: &[u8], marker: bool) -> Vec<u8> {
        let mut p = vec![0x80, if marker { 96 | 0x80 } else { 96 }, 0, 0];
        p[2..4].copy_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&ts.to_be_bytes());
        p.extend_from_slice(&0u32.to_be_bytes()); // SSRC
        p.extend_from_slice(payload);
        p
    }

    /// One packet that is a whole picture.
    fn rtp(seq: u16, ts: u32, payload: &[u8]) -> Vec<u8> {
        rtp_part(seq, ts, payload, true)
    }

    #[test]
    fn rtcp_packets_are_ignored() {
        // RTCP: payload type 200 (SR) in the second byte, version 2.
        let mut sr = vec![0x80, 200, 0, 6];
        sr.extend_from_slice(&[0; 24]);
        assert!(is_rtcp(&sr));
    }

    #[test]
    fn pts_starts_at_zero_for_the_first_packet() {
        // A stream with two packets: the first defines the base timestamp.
        let src = ReplaySource::new(vec![
            rtp(1, 90_000, &[0x26, 0x01, 0xaf, 0x00]),
            rtp(2, 93_000, &[0x02, 0x01, 0xd0, 0x09]),
        ]);
        let mut frames = HevcFrameSource::new(src, stop_flag());
        let first = frames.next_frame(Duration::from_millis(50));
        if let Some(f) = first {
            assert_eq!(f.pts_us, Some(0), "first frame must start at zero");
        }
    }

    #[test]
    fn only_pictures_with_an_irap_are_keyframes() {
        // A VPS+SPS+PPS+IDR unit is a keyframe; a plain TRAIL_R slice is not.
        let key = [
            &[0u8, 0, 0, 1, 0x40, 1, 9][..],
            &[0u8, 0, 0, 1, 0x42, 1, 8],
            &[0u8, 0, 0, 1, 0x44, 1, 7],
            &[0u8, 0, 0, 1, 0x28, 1, 0xAA],
        ]
        .concat();
        assert!(has_irap(&key));
        assert!(!has_irap(&[0u8, 0, 0, 1, 0x02, 1, 0xBB]));
        // Parameter sets alone describe a stream, not a picture to start from.
        assert!(!has_irap(&[0u8, 0, 0, 1, 0x40, 1, 9]));
    }

    #[test]
    fn later_frames_are_not_keyframes_after_the_first_one() {
        // Regression: `has_parameter_sets()` stays true forever once the first
        // keyframe has passed, which marked every later frame as a keyframe and
        // misled the recorder's keyframe-boundary logic. One timestamp is one
        // picture: parameter sets and the IDR slice that share a timestamp form
        // a single keyframe.
        let src = ReplaySource::new(vec![
            rtp_part(1, 90_000, &[0x42, 0x01, 0x08], false), // SPS
            rtp(2, 90_000, &[0x28, 0x01, 0xAF]),             // IDR, ends the AU
            rtp(3, 93_000, &[0x02, 0x01, 0xD0, 0x09]),       // TRAIL_R
        ]);
        let mut frames = HevcFrameSource::new(src, stop_flag());
        let first = frames
            .next_frame(Duration::from_millis(50))
            .expect("a frame");
        assert!(first.keyframe, "the IDR picture is a keyframe");
        let second = frames
            .next_frame(Duration::from_millis(50))
            .expect("a frame");
        assert!(!second.keyframe, "a TRAIL_R picture is not a keyframe");
    }

    #[test]
    fn frames_come_out_oldest_first() {
        // Regression: the source used to pop from the back, so a burst of
        // frames arrived in reverse order and the decoder saw PTS going
        // backwards.
        let src = ReplaySource::new(vec![
            rtp(1, 90_000, &[0x28, 0x01, 0xAF]),
            rtp(2, 93_000, &[0x02, 0x01, 0xD0]),
            rtp(3, 96_000, &[0x02, 0x01, 0xD1]),
        ]);
        let mut frames = HevcFrameSource::new(src, stop_flag());
        let a = frames
            .next_frame(Duration::from_millis(50))
            .expect("frame 1");
        let b = frames
            .next_frame(Duration::from_millis(50))
            .expect("frame 2");
        assert_eq!(a.pts_us, Some(0));
        assert!(b.pts_us.unwrap() > a.pts_us.unwrap(), "PTS must increase");
    }

    #[test]
    fn codec_is_hevc() {
        let frames = HevcFrameSource::new(ReplaySource::new(Vec::new()), stop_flag());
        assert_eq!(frames.codec(), Codec::H265);
    }

    #[test]
    fn stop_flag_ends_the_stream() {
        let stop = stop_flag();
        stop.store(true, Ordering::Relaxed);
        let mut frames = HevcFrameSource::new(
            ReplaySource::new(vec![rtp(1, 0, &[0x26, 0x01, 0xaf, 0x00])]),
            stop,
        );
        assert!(frames.next_frame(Duration::from_millis(10)).is_none());
    }

    #[test]
    fn session_starts_live_and_stops() {
        let s = IosSession::new("00008120-000000000000000E");
        assert!(s.is_live());
        s.stop();
        assert!(!s.is_live());
    }
}
