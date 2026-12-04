//! Where encoded frames come from: a device session (Android or iOS).

use crate::codec::Codec;

/// One access unit as the device sent it: Annex B, start codes included.
#[derive(Clone, Debug, Default)]
pub struct EncodedFrame {
    pub annex_b: Vec<u8>,
    /// Microseconds since an arbitrary origin, when the device provides one.
    pub pts_us: Option<u64>,
    pub keyframe: bool,
}

/// A boxed frame source, as the stage consumes it.
pub type FrameSourceBox = Box<dyn FrameSource>;

/// A live source of encoded frames.
pub trait FrameSource: Send {
    /// Blocks until the next frame or the timeout passes.
    ///
    /// `None` means "nothing yet", not "the stream is over": a live session
    /// waits through silence (a phone that has not connected, a paused
    /// picture) and the caller retries. Distinguishing the two is what
    /// [`Self::is_live`] is for.
    fn next_frame(&mut self, timeout: std::time::Duration) -> Option<EncodedFrame>;

    /// Whether the stream itself has ended.
    ///
    /// Defaults to `true`: a source that has no notion of a session keeps
    /// ending when it runs out of frames (a file, a fixture).
    fn is_live(&self) -> bool {
        true
    }

    /// The stream's codec, known as soon as the source is connected. The
    /// stage builds its decoder from this.
    fn codec(&self) -> Codec;
}
