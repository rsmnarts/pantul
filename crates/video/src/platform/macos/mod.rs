//! macOS platform code: VideoToolbox decode + a layer-backed stage.
//!
//! Decode (`decode.rs`): `VTDecompressionSession` in synchronous mode — the
//! output callback fires before `decode_frame` returns, so nothing crosses
//! threads. Output pixel buffers are BGRA; `Frame` copies them out.
//!
//! Stage (`stage.rs`): a layer-backed `NSView` subview; each shown frame is a
//! `CVPixelBuffer` handed to `CALayer.contents` on the main queue, scaled by
//! `kCAGravityResizeAspect`. Input events come from an `NSView` subclass.

pub mod decode;
pub mod stage;

pub use decode::MacDecoder;
pub use stage::MacStage;
