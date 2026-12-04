//! Hardware video decode, per platform.

use std::time::Duration;

use crate::codec::{Codec, ConfigData, Frame};
use crate::source::EncodedFrame;

/// Decodes Annex B H.264/HEVC into BGRA frames.
pub trait VideoDecoder: Send {
    fn codec(&self) -> Codec;

    /// Feeds one access unit; returns the frames it produced (zero, one, or more).
    fn push(&mut self, frame: &EncodedFrame) -> Vec<Frame>;

    /// Parameter sets seen so far — the recorder needs them before its first sample.
    fn codec_data(&self) -> Option<ConfigData>;

    /// Waits at most `timeout` for the next decoded frame (pull model).
    fn next_frame(&mut self, timeout: Duration) -> Option<Frame>;
}

/// Builds the platform decoder: Media Foundation (Windows), VideoToolbox
/// (macOS).
pub fn create_decoder(codec: Codec) -> Result<Box<dyn VideoDecoder>, String> {
    #[cfg(target_os = "macos")]
    return Ok(Box::new(crate::platform::macos::MacDecoder::new(codec)));
    #[cfg(target_os = "windows")]
    return crate::platform::windows::create_decoder(codec);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err("no video decoder backend on this platform yet".into())
}

/// Whether this platform decodes `codec` in hardware — drives the encoder
/// choice on Android (H.265 only when the desktop decodes it too).
pub fn hardware_decode_available(codec: Codec) -> bool {
    match codec {
        // Both platform backends hardware-decode H.264 through the OS APIs.
        Codec::H264 => true,
        // HEVC: VideoToolbox does; Media Foundation support varies by GPU.
        #[cfg(target_os = "macos")]
        Codec::H265 => true,
        #[cfg(not(target_os = "macos"))]
        Codec::H265 => false,
    }
}
