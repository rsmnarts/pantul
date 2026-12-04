//! Auto-screenshots for sources that have no video stream.
//!
//! Android publishes decoded frames, so `pantul_rec::autoshot` can compare
//! them cheaply. iOS has no stream here (see `docs/IOS.md`): the display service
//! refuses to send video, but `screencaptureservice` still captures the screen.
//!
//! So a different tactic: take a *thumbnail-sized JPEG* capture on each poll and
//! compare its bytes. A JPEG of the same screen is usually identical or within a
//! few bytes, while a new screen changes it completely — and JPEG is what makes
//! this cheap, since a full-resolution PNG would be ~600 KB per poll.
//!
//! Everything here is pure so the decision can be tested without a phone.

use std::time::{Duration, Instant};

/// When to capture, and how different a thumbnail must be.
#[derive(Clone, Copy, Debug)]
pub struct PollConfig {
    /// How often the screen is captured for comparison.
    pub poll: Duration,
    /// Minimum gap between saved files.
    pub cooldown: Duration,
    /// How long a new picture must hold still before it is saved.
    pub settle: Duration,
    /// Capture anyway once a picture has been changing this long.
    pub settle_timeout: Duration,
    /// Fraction of bytes (0..1) that must differ to count as a new screen.
    ///
    /// JPEG noise between two captures of the same screen changes a handful of
    /// bytes; a different screen changes most of them.
    pub change_ratio: f32,
}

impl Default for PollConfig {
    fn default() -> Self {
        Self {
            // Capturing costs one service round trip, so this is slower than
            // Android's frame poll by design.
            poll: Duration::from_millis(700),
            cooldown: Duration::from_millis(1500),
            settle: Duration::from_millis(600),
            settle_timeout: Duration::from_millis(2500),
            change_ratio: 0.02,
        }
    }
}

/// What the caller should do on each poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Save the capture that produced this decision.
    Save,
    /// Nothing to do.
    Skip,
}

/// How different two captures are, as a fraction of their bytes, 0..=1.
///
/// Compared positionally, which is enough: two JPEGs of the same screen share
/// both header and content, so a differing length with identical content does
/// not happen in practice, and a screen change moves the whole tail.
pub fn difference(a: &[u8], b: &[u8]) -> f32 {
    if a == b {
        return 0.0;
    }
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 0.0;
    }
    let differing = a.iter().zip(b.iter()).filter(|(x, y)| x != y).count()
        // A length difference is itself a change.
        + a.len().abs_diff(b.len());
    (differing as f32 / longest as f32).min(1.0)
}

/// Where the detector is.
enum Phase {
    Baseline,
    AtRest(Vec<u8>),
    Moving {
        started: Instant,
        last_change: Instant,
        latest: Vec<u8>,
    },
}

/// The state machine behind iOS auto-screenshots.
pub struct ChangeDetector {
    config: PollConfig,
    phase: Phase,
    last_saved: Option<Instant>,
    saved: u64,
}

impl ChangeDetector {
    pub fn new(config: PollConfig) -> Self {
        Self {
            config,
            phase: Phase::Baseline,
            last_saved: None,
            saved: 0,
        }
    }

    pub fn saved(&self) -> u64 {
        self.saved
    }

    /// Feeds one capture (already the small comparison thumbnail).
    pub fn observe(&mut self, capture: Vec<u8>, now: Instant) -> Step {
        match &self.phase {
            Phase::Baseline => {
                self.phase = Phase::AtRest(capture);
                Step::Skip
            }
            Phase::AtRest(previous) => {
                if difference(previous, &capture) < self.config.change_ratio {
                    self.phase = Phase::AtRest(capture);
                    return Step::Skip;
                }
                self.phase = Phase::Moving {
                    started: now,
                    last_change: now,
                    latest: capture,
                };
                Step::Skip
            }
            Phase::Moving {
                started,
                last_change,
                latest,
            } => {
                let still_moving = difference(latest, &capture) >= self.config.change_ratio;
                let gave_up = now.duration_since(*started) >= self.config.settle_timeout;
                if still_moving && !gave_up {
                    self.phase = Phase::Moving {
                        started: *started,
                        last_change: now,
                        latest: capture,
                    };
                    return Step::Skip;
                }
                let rested =
                    !still_moving && now.duration_since(*last_change) >= self.config.settle;
                if !rested && !gave_up {
                    return Step::Skip;
                }
                self.phase = Phase::AtRest(capture);
                let cooled = self
                    .last_saved
                    .is_none_or(|at| now.duration_since(at) >= self.config.cooldown);
                if cooled {
                    self.last_saved = Some(now);
                    self.saved += 1;
                    Step::Save
                } else {
                    Step::Skip
                }
            }
        }
    }
}

/// Watches the screen and writes a PNG whenever it changes.
///
/// Each poll takes a small JPEG for comparison; only the captures that are
/// actually saved are re-taken at full resolution as PNG. That keeps the
/// per-poll cost to a fraction of a full screenshot.
///
/// Runs until `stop` is set. Returns how many files were written.
pub fn run(
    udid: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    dir: std::path::PathBuf,
    config: PollConfig,
    name: impl Fn(u64) -> String,
) -> u64 {
    let mut detector = ChangeDetector::new(config);
    let mut written = 0u64;
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(config.poll);
        let thumb = match crate::pasteboard::screenshot_jpeg(&udid) {
            Ok(bytes) => bytes,
            Err(e) => {
                // A device that went away ends the run rather than spinning.
                log::warn!("ios auto-shot: capture failed: {e}");
                break;
            }
        };
        if detector.observe(thumb, std::time::Instant::now()) != Step::Save {
            continue;
        }
        // Full quality only for the frames that are kept.
        let png = match crate::pasteboard::screenshot_png(&udid) {
            Ok(png) => png,
            Err(e) => {
                log::warn!("ios auto-shot: could not capture the saved frame: {e}");
                continue;
            }
        };
        let path = dir.join(name(written));
        match std::fs::write(&path, png) {
            Ok(()) => {
                log::info!("ios auto-shot: {}", path.display());
                written += 1;
            }
            Err(e) => log::warn!("ios auto-shot: {e}"),
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake capture: JPEG-ish bytes that differ where the screen differs.
    fn capture(seed: u8) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        for i in 0..200u16 {
            v.push(if i < 20 { 0x00 } else { seed });
        }
        v
    }

    #[test]
    fn identical_captures_differ_by_nothing() {
        assert_eq!(difference(&capture(1), &capture(1)), 0.0);
    }

    #[test]
    fn a_new_screen_is_far_above_the_threshold() {
        assert!(difference(&capture(1), &capture(200)) > 0.5);
    }

    #[test]
    fn a_few_differing_bytes_stay_below_the_threshold() {
        // Re-encoding the same screen changes a handful of bytes, not the file.
        let mut a = capture(50);
        let b = a.clone();
        a[100] ^= 0xFF;
        assert!(difference(&a, &b) < PollConfig::default().change_ratio);
    }

    #[test]
    fn a_different_length_counts_as_a_change() {
        let a = capture(5);
        let b: Vec<u8> = a
            .iter()
            .copied()
            .chain(std::iter::repeat_n(9, 50))
            .collect();
        assert!(difference(&a, &b) > 0.0);
        assert_eq!(difference(&[], &[]), 0.0);
    }

    #[test]
    fn the_first_capture_is_the_baseline() {
        let mut d = ChangeDetector::new(PollConfig::default());
        assert_eq!(d.observe(capture(1), Instant::now()), Step::Skip);
        assert_eq!(d.saved(), 0);
    }

    #[test]
    fn a_new_screen_is_saved_only_after_it_settles() {
        // The same bug the Android detector had: a drawer caught mid-slide.
        let mut d = ChangeDetector::new(PollConfig::default());
        let t = Instant::now();
        d.observe(capture(0), t);
        // Three frames of a transition.
        assert_eq!(
            d.observe(capture(60), t + Duration::from_millis(700)),
            Step::Skip
        );
        assert_eq!(
            d.observe(capture(130), t + Duration::from_millis(1400)),
            Step::Skip
        );
        assert_eq!(
            d.observe(capture(200), t + Duration::from_millis(2100)),
            Step::Skip
        );
        assert_eq!(d.saved(), 0, "nothing from the animation was written");
        // Now it holds still.
        assert_eq!(
            d.observe(capture(255), t + Duration::from_millis(2800)),
            Step::Skip
        );
        assert_eq!(
            d.observe(capture(255), t + Duration::from_millis(3500)),
            Step::Save
        );
        assert_eq!(d.saved(), 1);
    }

    #[test]
    fn a_screen_that_never_rests_is_captured_at_the_timeout() {
        let mut d = ChangeDetector::new(PollConfig {
            cooldown: Duration::ZERO,
            ..PollConfig::default()
        });
        let t = Instant::now();
        d.observe(capture(0), t);
        let mut saved = 0;
        for i in 1..10u8 {
            if d.observe(capture(i * 20), t + Duration::from_millis(700 * i as u64)) == Step::Save {
                saved += 1;
            }
        }
        assert!(saved >= 1, "a moving picture is still captured");
    }

    #[test]
    fn the_cooldown_limits_rapid_screen_changes() {
        let mut d = ChangeDetector::new(PollConfig {
            cooldown: Duration::from_secs(3),
            ..PollConfig::default()
        });
        let t = Instant::now();
        d.observe(capture(0), t);
        // First change settles and is saved.
        d.observe(capture(100), t + Duration::from_millis(700));
        assert_eq!(
            d.observe(capture(100), t + Duration::from_millis(1400)),
            Step::Save
        );
        assert_eq!(d.saved(), 1);
        // A second change inside the cooldown is dropped.
        d.observe(capture(10), t + Duration::from_millis(2100));
        assert_eq!(
            d.observe(capture(10), t + Duration::from_millis(2800)),
            Step::Skip
        );
        assert_eq!(d.saved(), 1);
    }
}
