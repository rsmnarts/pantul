//! Pantul video: hardware decode and the on-screen stage.
//!
//! All platform code in this workspace lives here, behind the traits:
//! Media Foundation + D3D11 on Windows, VideoToolbox + CAMetalLayer on macOS.
//! The rest of the app only ever sees `VideoDecoder`, `VideoView` and friends.

pub mod bitstream;
pub mod codec;
pub mod decoder;
pub mod platform;
pub mod source;
pub mod tap;
pub mod view;

pub use codec::{Codec, ConfigData, Frame};
pub use decoder::{create_decoder, VideoDecoder};
pub use source::{EncodedFrame, FrameSource, FrameSourceBox};
pub use tap::FrameTap;
pub use view::{
    create_view, scroll_swipe_for_key, Fit, Key, KeyEvent, Modifiers, NativeWindow, PointerCb,
    PointerEvent, StageInsets, VideoView,
};
