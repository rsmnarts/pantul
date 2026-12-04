//! Pantul AirPlay receiver (Phase 5): mirroring for iPhone/iPad without
//! Developer Mode, straight from Control Center.
//!
//! `rust-airplay` (GPL-3.0, same as this project) owns the protocol: mDNS
//! advertisement, RTSP, FairPlay, the RTP sockets, decryption and framing. This
//! module is only the seam — it turns the crate's video stream into the
//! [`FrameSource`] the existing video stage already consumes, so AirPlay needs
//! no second rendering path.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pantul_video::{Codec, EncodedFrame, FrameSource};
use rust_airplay::render::{
    AudioConfig, AudioStream, RenderError, Renderer, VideoCodec, VideoConfig, VideoFrame,
    VideoStream, Volume,
};

/// Name the device shows under Control Center → Screen Mirroring.
pub const RECEIVER_NAME: &str = "Pantul";

/// One video frame on its way from AirPlay to the stage.
#[derive(Clone, Debug)]
pub struct EncodedVideo {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub timestamp: u64,
}

/// What the client announced when it opened the video stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoShape {
    pub width: u32,
    pub height: u32,
    pub codec: Codec,
}

/// Handoff between the AirPlay threads (which write) and the stage thread
/// (which reads).
#[derive(Default)]
pub struct FrameBridge {
    frames: Mutex<Vec<EncodedVideo>>,
    shape: Mutex<Option<VideoShape>>,
    closed: AtomicBool,
}

impl std::fmt::Debug for FrameBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameBridge")
            .field("closed", &self.is_closed())
            .finish()
    }
}

impl FrameBridge {
    /// Takes everything queued.
    pub fn drain(&self) -> Vec<EncodedVideo> {
        let mut frames = self.frames.lock().unwrap();
        std::mem::take(&mut *frames)
    }

    pub fn shape(&self) -> Option<VideoShape> {
        self.shape.lock().unwrap().clone()
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    fn push(&self, frame: EncodedVideo) {
        self.frames.lock().unwrap().push(frame);
    }

    fn set_shape(&self, shape: VideoShape) {
        *self.shape.lock().unwrap() = Some(shape);
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

/// The renderer handed to `rust-airplay`.
#[derive(Debug)]
pub struct StageRenderer {
    bridge: Arc<FrameBridge>,
}

impl StageRenderer {
    pub fn new(bridge: Arc<FrameBridge>) -> Self {
        Self { bridge }
    }
}

impl Renderer for StageRenderer {
    fn open_audio(&self, _config: AudioConfig) -> Result<Box<dyn AudioStream>, RenderError> {
        // Mirroring works without sound; the trait's contract is that a
        // refused audio stream leaves the session running.
        Err(RenderError::Unavailable(
            "Pantul renders AirPlay video only for now".into(),
        ))
    }

    fn open_video(&self, config: VideoConfig) -> Result<Box<dyn VideoStream>, RenderError> {
        // The client announces the size; before it does, 0 means "unknown"
        // and the stage sizes itself from the first decoded frame.
        let codec = match config.codec {
            VideoCodec::H264 => Codec::H264,
            VideoCodec::H265 => Codec::H265,
            #[allow(unreachable_patterns)]
            _ => Codec::H264, // the enum is non-exhaustive upstream
        };
        self.bridge.set_shape(VideoShape {
            width: config.width.unwrap_or(0),
            height: config.height.unwrap_or(0),
            codec,
        });
        Ok(Box::new(StageVideoStream {
            bridge: self.bridge.clone(),
        }))
    }

    fn set_volume(&self, _volume: Volume) -> Result<(), RenderError> {
        Ok(()) // no audio stream is open
    }
}

/// The video stream `rust-airplay` writes into.
#[derive(Debug)]
struct StageVideoStream {
    bridge: Arc<FrameBridge>,
}

impl VideoStream for StageVideoStream {
    fn push(&self, frame: VideoFrame) -> Result<(), RenderError> {
        self.bridge.push(EncodedVideo {
            data: frame.data,
            keyframe: frame.keyframe,
            timestamp: frame.timestamp,
        });
        Ok(())
    }

    fn flush(&self) -> Result<(), RenderError> {
        // The stage always wants the newest picture: drop what is queued.
        self.bridge.drain();
        Ok(())
    }

    fn close(&self) -> Result<(), RenderError> {
        self.bridge.close();
        Ok(())
    }
}

/// The AirPlay stream as a [`FrameSource`] for the video stage.
pub struct AirPlaySource {
    bridge: Arc<FrameBridge>,
    pending: std::collections::VecDeque<EncodedVideo>,
    last_ts: u64,
}

impl AirPlaySource {
    pub fn new(bridge: Arc<FrameBridge>) -> Self {
        Self {
            bridge,
            pending: Default::default(),
            last_ts: 0,
        }
    }

    /// True while the client's stream is open.
    pub fn is_live(&self) -> bool {
        !self.bridge.is_closed()
    }

    /// The picture size the client announced, once it has.
    pub fn shape(&self) -> Option<VideoShape> {
        self.bridge.shape()
    }
}

impl FrameSource for AirPlaySource {
    fn next_frame(&mut self, timeout: Duration) -> Option<EncodedFrame> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(frame) = self.pending.pop_front() {
                let pts = frame.timestamp.saturating_sub(self.last_ts);
                self.last_ts = frame.timestamp;
                return Some(EncodedFrame {
                    annex_b: frame.data,
                    pts_us: Some(pts),
                    keyframe: frame.keyframe,
                });
            }
            if self.bridge.is_closed() {
                return None;
            }
            let queued = self.bridge.drain();
            if !queued.is_empty() {
                self.pending.extend(queued);
                continue;
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn codec(&self) -> Codec {
        self.bridge.shape().map(|s| s.codec).unwrap_or(Codec::H264)
    }
}

/// Runs the receiver until `stop` flips.
///
/// `rust-airplay` is async and serves on the caller's runtime; this blocks, so
/// the UI calls it from a worker thread.
pub fn run_receiver(
    name: &str,
    bridge: Arc<FrameBridge>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    run_receiver_on(name, bridge, stop, 0)
}

/// Same as [`run_receiver`], on a caller-chosen control port.
///
/// Port 7000 is what clients expect, but macOS hands it to its own AirPlay
/// receiver (ControlCenter), so a second receiver must pick another one; `0`
/// lets the OS choose.
pub fn run_receiver_on(
    name: &str,
    bridge: Arc<FrameBridge>,
    stop: Arc<AtomicBool>,
    port: u16,
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))?;
    runtime.block_on(async {
        // The seed randomises the FairPlay handshake per run.
        let seed = random_seed();
        let mut config =
            rust_airplay::receiver::Config::new(name, seed, Arc::new(StageRenderer::new(bridge)));
        config.port = port;
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let watcher = tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let _ = shutdown_tx.send(());
        });
        let result = rust_airplay::receiver::serve(config, async {
            let _ = shutdown_rx.await;
        })
        .await;
        watcher.abort();
        result.map_err(|e| format!("airplay: {e}"))
    })
}

/// A per-run key seed for the receiver handshake.
fn random_seed() -> [u8; 32] {
    let mut seed = [0u8; 32];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut seed))
        .is_err()
    {
        // Fall back to a time-derived seed; the value only needs to be unique
        // per run, not secret.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for (i, byte) in seed.iter_mut().enumerate() {
            *byte = ((now >> ((i % 16) * 8)) & 0xff) as u8 ^ (i as u8);
        }
    }
    seed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_reach_the_stage_in_order() {
        let bridge = Arc::new(FrameBridge::default());
        bridge.set_shape(VideoShape {
            width: 1920,
            height: 1080,
            codec: Codec::H264,
        });
        bridge.push(EncodedVideo {
            data: vec![0, 0, 0, 1, 0x67],
            keyframe: true,
            timestamp: 0,
        });
        bridge.push(EncodedVideo {
            data: vec![0, 0, 0, 1, 0x41],
            keyframe: false,
            timestamp: 33_333,
        });

        let mut source = AirPlaySource::new(bridge);
        let first = source.next_frame(Duration::from_millis(50)).unwrap();
        assert!(first.keyframe);
        let second = source.next_frame(Duration::from_millis(50)).unwrap();
        assert!(!second.keyframe);
        assert_eq!(second.pts_us, Some(33_333));
    }

    #[test]
    fn shape_reports_what_the_client_announced() {
        let bridge = Arc::new(FrameBridge::default());
        bridge.set_shape(VideoShape {
            width: 1290,
            height: 2796,
            codec: Codec::H264,
        });
        let source = AirPlaySource::new(bridge);
        assert_eq!(
            source.shape().map(|s| (s.width, s.height)),
            Some((1290, 2796))
        );
        assert_eq!(source.codec(), Codec::H264);
    }

    #[test]
    fn staying_live_through_silence_is_what_fixes_the_black_screen() {
        // The receiver waits for a phone that may take seconds to connect. The
        // stage polls with a 1 s timeout and used to treat the first `None`
        // as "stream over", killing the render thread before any frame could
        // arrive — the window then stayed black forever.
        let bridge = Arc::new(FrameBridge::default());
        let mut source = AirPlaySource::new(bridge.clone());

        assert!(
            source.next_frame(Duration::from_millis(20)).is_none(),
            "nothing queued yet"
        );
        assert!(source.is_live(), "silence is not the end of the session");

        bridge.set_shape(VideoShape {
            width: 1290,
            height: 2796,
            codec: Codec::H264,
        });
        bridge.push(EncodedVideo {
            data: vec![0, 0, 0, 1, 0x65],
            keyframe: true,
            timestamp: 1_000,
        });
        let frame = source.next_frame(Duration::from_millis(50)).unwrap();
        assert!(frame.keyframe);

        bridge.close();
        assert!(!source.is_live(), "closing the stream ends the session");
    }

    #[test]
    fn closing_the_stream_ends_the_source() {
        let bridge = Arc::new(FrameBridge::default());
        bridge.close();
        let mut source = AirPlaySource::new(bridge);
        assert!(source.next_frame(Duration::from_millis(20)).is_none());
    }

    #[test]
    fn unsupported_audio_is_refused() {
        let renderer = StageRenderer::new(Arc::new(FrameBridge::default()));
        let err = renderer
            .open_audio(AudioConfig::default())
            .expect_err("audio is not implemented");
        assert!(matches!(err, RenderError::Unavailable(_)));
    }
}
