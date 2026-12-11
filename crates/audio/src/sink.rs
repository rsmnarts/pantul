//! The audio output sink: `cpal` on Windows and macOS, nothing elsewhere yet.

use crate::buffer::JitterBuffer;
use std::sync::{Arc, Mutex};

/// The shared buffer a sink plays from and a session feeds.
pub type SharedBuffer = Arc<Mutex<JitterBuffer>>;

/// Plays 48 kHz stereo s16 from a jitter buffer on the default output device.
pub trait AudioSink: Send {
    /// Parks the calling thread for as long as the session wants sound;
    /// [`halt`] ends it.
    fn run(self: Box<Self>);
    /// Signals the sink to end; a thread parked in [`run`] returns.
    fn halt(&mut self);
    /// Mutes or unmutes output playback without tearing down the device stream.
    fn set_muted(&self, _muted: bool) {}
    /// True while audio playback is muted.
    fn is_muted(&self) -> bool {
        false
    }
}

/// Builds the platform sink.
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub fn create_sink(buffer: SharedBuffer) -> Result<Box<dyn AudioSink>, String> {
    crate::cpal_sink::create(buffer)
}

/// Other platforms have no backend yet (Linux lands with the desktop port).
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn create_sink(_buffer: SharedBuffer) -> Result<Box<dyn AudioSink>, String> {
    Err("no audio sink backend on this platform yet".into())
}
