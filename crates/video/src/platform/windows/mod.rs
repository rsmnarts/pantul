//! Windows platform code: a Media Foundation decoder and a D3D11 stage.
//!
//! Decode (`mft.rs`): a synchronous (software) MFT writes NV12 into
//! system memory; `yuvutils` converts to BGRA on the CPU. Portions of the
//! Windows MFT/D3D11 pipeline are adapted under GPL-3.0 (see
//! `docs/THIRD_PARTY.md`).
//!
//! Stage (`stage.rs`): a child HWND with a flip-model D3D11 swapchain; each
//! frame is one dynamic-texture upload and a quad blit. Input events come
//! from the child window's message loop.

pub mod mft;
pub mod stage;

pub use mft::MfDecoder;
pub use stage::WinStage;

/// Builds the Media Foundation decoder.
pub fn create_decoder(codec: Codec) -> Result<Box<dyn crate::decoder::VideoDecoder>, String> {
    mft::startup();
    match mft::MfDecoder::new(codec) {
        Ok(d) => Ok(Box::new(d)),
        Err(e) => Err(format!("Media Foundation decoder: {e}")),
    }
}

/// Builds the D3D11 stage.
pub fn create_view(
    parent: NativeWindow,
    insets: crate::view::StageInsets,
) -> Result<Box<dyn crate::view::VideoView>, String> {
    Ok(Box::new(stage::WinStage::new(parent, insets)?))
}

use crate::codec::Codec;
use crate::view::NativeWindow;
