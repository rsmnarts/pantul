//! Pantul sound output: a portable jitter buffer and the platform sink.
//!
//! The buffer is plain Rust (unit-tested everywhere); the sink is the only
//! platform code — `cpal` covers WASAPI (Windows) and CoreAudio (macOS) with
//! one implementation.

pub mod buffer;
pub mod sink;

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub mod cpal_sink;

pub use buffer::{frames_ms, JitterBuffer, CHANNELS, SAMPLE_RATE};
pub use sink::{create_sink, AudioSink, SharedBuffer};
