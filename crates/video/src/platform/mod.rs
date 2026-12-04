//! Platform implementations, one module per OS. Everything here stays behind
//! the `VideoDecoder` / `VideoView` traits in `decoder.rs` / `view.rs`.

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;
