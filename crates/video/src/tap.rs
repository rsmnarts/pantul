//! A hand-off slot for the picture currently on screen.
//!
//! Auto-screenshots need the frame the stage has *already* decoded for display.
//! Going through [`crate::VideoView::snapshot`] would mean owning the view for
//! the whole session, but the iOS and AirPlay paths deliberately drop it after
//! `start()`. A tap is owned by the caller instead: the stage publishes into it
//! and keeps working even if nobody holds the view.
//!
//! Cost when disabled is one relaxed atomic load per frame.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::Frame;

/// The latest presented picture, shared between a stage and its consumer.
#[derive(Default)]
pub struct FrameTap {
    enabled: AtomicBool,
    latest: Mutex<Option<Frame>>,
    /// Incremented on every publish, so a consumer can tell "same picture"
    /// from "no new picture" without comparing pixels.
    generation: Mutex<u64>,
}

impl std::fmt::Debug for FrameTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameTap")
            .field("enabled", &self.enabled.load(Ordering::Relaxed))
            .finish()
    }
}

impl FrameTap {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Turns the tap on or off. Off is the default: a session that does not
    /// want frames pays essentially nothing.
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
        if !on {
            *self.latest.lock().unwrap() = None;
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// The stage's side: cheap when disabled, one copy when enabled.
    pub fn publish(&self, frame: &Frame) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(mut slot) = self.latest.lock() {
            // Reuse the allocation: a 4K BGRA frame is 33 MB, and allocating
            // one per presented frame would dominate the session's cost.
            match slot.as_mut() {
                Some(existing) if existing.bgra.len() == frame.bgra.len() => {
                    existing.bgra.copy_from_slice(&frame.bgra);
                    existing.width = frame.width;
                    existing.height = frame.height;
                }
                _ => *slot = Some(frame.clone()),
            }
        }
        if let Ok(mut generation) = self.generation.lock() {
            *generation = generation.wrapping_add(1);
        }
    }

    /// The consumer's side: a copy of the newest picture, with its generation.
    ///
    /// A copy rather than a borrow keeps the caller from holding the lock while
    /// it downsamples or encodes.
    pub fn latest(&self) -> Option<(Frame, u64)> {
        let generation = *self.generation.lock().ok()?;
        let frame = self.latest.lock().ok()?.clone()?;
        Some((frame, generation))
    }

    /// Just the size of the newest picture — no pixel copy.
    ///
    /// The window uses this to take the stream's aspect and to drop the
    /// "waiting for the first frame" overlay. Copying a 1296×2816 BGRA frame to
    /// answer a size question would be absurd, and `publish` already stores the
    /// dimensions.
    pub fn latest_size(&self) -> Option<(u32, u32)> {
        let frame = self.latest.lock().ok()?;
        frame.as_ref().map(|f| (f.width, f.height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32, value: u8) -> Frame {
        Frame {
            bgra: vec![value; (width * height * 4) as usize],
            width,
            height,
        }
    }

    #[test]
    fn a_disabled_tap_stores_nothing() {
        let tap = FrameTap::new();
        tap.publish(&frame(4, 4, 9));
        assert!(tap.latest().is_none(), "disabled means zero work");
    }

    #[test]
    fn an_enabled_tap_hands_over_the_newest_picture() {
        let tap = FrameTap::new();
        tap.set_enabled(true);
        tap.publish(&frame(4, 4, 1));
        tap.publish(&frame(4, 4, 2));
        let (latest, _) = tap.latest().unwrap();
        assert_eq!(latest.bgra[0], 2, "the newest publish wins");
    }

    #[test]
    fn the_generation_moves_on_every_publish() {
        // Lets a consumer skip re-hashing a picture it has already seen.
        let tap = FrameTap::new();
        tap.set_enabled(true);
        tap.publish(&frame(2, 2, 1));
        let (_, first) = tap.latest().unwrap();
        tap.publish(&frame(2, 2, 2));
        let (_, second) = tap.latest().unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn disabling_clears_the_stored_picture() {
        // Otherwise a screenshot taken right after turning the mode off would
        // still hand back the last frame.
        let tap = FrameTap::new();
        tap.set_enabled(true);
        tap.publish(&frame(2, 2, 1));
        tap.set_enabled(false);
        assert!(tap.latest().is_none());
    }

    #[test]
    fn a_resized_picture_replaces_the_buffer() {
        let tap = FrameTap::new();
        tap.set_enabled(true);
        tap.publish(&frame(4, 4, 1));
        tap.publish(&frame(8, 8, 2));
        let (latest, _) = tap.latest().unwrap();
        assert_eq!((latest.width, latest.height), (8, 8));
        assert_eq!(latest.bgra.len(), 8 * 8 * 4);
    }
}
