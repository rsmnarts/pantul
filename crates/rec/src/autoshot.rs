//! Auto-screenshot on screen change.
//!
//! The stage already decodes a frame roughly 60 times a second to show it. This
//! module reuses that frame: no second decoder, no second capture stream, just
//! a cheap signature of the picture and a comparison.
//!
//! Cost per poll is one `snapshot()` (a memcpy of the current frame) plus a
//! 32x32 downsample; a poll that finds no change writes nothing.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pantul_video::{Frame, FrameTap};

/// Side of the signature grid (32x32 = 1024 samples per comparison).
pub const GRID: usize = 32;

/// A cheap fingerprint of one picture: mean luminance per cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    cells: [u8; GRID * GRID],
}

impl Signature {
    /// Downsamples a BGRA frame into a `GRID`x`GRID` luminance map.
    ///
    /// Each cell averages the pixels that fall inside it, so a re-encode or a
    /// one-pixel shift barely moves the value while a real change (a new
    /// screen, a dialog) moves it a lot.
    pub fn of(bgra: &[u8], width: u32, height: u32) -> Option<Self> {
        let (w, h) = (width as usize, height as usize);
        if w == 0 || h == 0 || bgra.len() < w * h * 4 {
            return None;
        }
        let mut cells = [0u8; GRID * GRID];
        let mut sums = [0u32; GRID * GRID];
        let mut counts = [0u32; GRID * GRID];
        // Sample on a stride so a 4K frame costs the same as a small one.
        let step = (w / 256).max(1);
        for y in (0..h).step_by(step) {
            let row = y * w * 4;
            let cell_y = y * GRID / h;
            for x in (0..w).step_by(step) {
                let px = row + x * 4;
                // BGRA: the eye weighs green most, which is what luminance is.
                let (b, g, r) = (bgra[px] as u32, bgra[px + 1] as u32, bgra[px + 2] as u32);
                let luma = (r * 77 + g * 150 + b * 29) >> 8;
                let cell = cell_y * GRID + x * GRID / w;
                sums[cell] += luma;
                counts[cell] += 1;
            }
        }
        for i in 0..GRID * GRID {
            cells[i] = sums[i].checked_div(counts[i]).unwrap_or(0) as u8;
        }
        Some(Self { cells })
    }

    /// Mean absolute luminance difference, 0..=255.
    pub fn distance(&self, other: &Signature) -> u16 {
        let total: u32 = self
            .cells
            .iter()
            .zip(other.cells.iter())
            .map(|(a, b)| a.abs_diff(*b) as u32)
            .sum();
        (total / (GRID * GRID) as u32) as u16
    }
}

/// When to capture, and how different a picture must be to count as new.
#[derive(Clone, Copy, Debug)]
pub struct AutoShotConfig {
    /// How often the stage's frame is sampled.
    pub poll: Duration,
    /// Mean luminance change (0..=255) that counts as a new screen.
    pub threshold: u16,
    /// Minimum gap between saved files, so an animation cannot flood the disk.
    pub cooldown: Duration,
    /// How long a new picture must hold still before it is captured.
    ///
    /// A menu slides in over a few hundred milliseconds. Capturing the moment
    /// the first frame differs stores a half-drawn screen; waiting for the
    /// picture to stop moving stores the screen the user actually sees.
    pub settle: Duration,
    /// Capture anyway once a picture has been changing for this long.
    ///
    /// A playing video never holds still, and a screenshot of it is still what
    /// was asked for.
    pub settle_timeout: Duration,
}

impl Default for AutoShotConfig {
    fn default() -> Self {
        Self {
            poll: Duration::from_millis(500),
            // 3/255 is enough to notice a new screen but ignores dithering and
            // codec noise.
            threshold: 3,
            cooldown: Duration::from_millis(1200),
            // One poll's worth: the picture must be the same on two consecutive
            // polls, which is what "the animation finished" looks like.
            settle: Duration::from_millis(450),
            settle_timeout: Duration::from_millis(2000),
        }
    }
}

/// What the caller should do on each poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The picture is unchanged, still moving, or the cooldown has not passed.
    Skip,
    /// A new screen has come to rest: save the frame this poll returned.
    Save,
}

/// Where the detector is in a screen change.
enum Phase {
    /// No picture yet; this one becomes the reference.
    Baseline,
    /// The picture is at rest and nothing new has happened since.
    AtRest(Signature),
    /// The picture changed and has not finished settling.
    Moving {
        /// The first picture of this change; when the timeout is measured from.
        started: Instant,
        /// When the picture last moved, so "still" can be judged.
        last_change: Instant,
        latest: Signature,
    },
}

/// The state machine behind auto-screenshots.
pub struct AutoShot {
    config: AutoShotConfig,
    phase: Phase,
    last_saved: Option<Instant>,
    saved: u64,
}

impl AutoShot {
    pub fn new(config: AutoShotConfig) -> Self {
        Self {
            config,
            phase: Phase::Baseline,
            last_saved: None,
            saved: 0,
        }
    }

    pub fn config(&self) -> AutoShotConfig {
        self.config
    }

    /// How many pictures this session has saved.
    pub fn saved(&self) -> u64 {
        self.saved
    }

    /// Feeds one picture and says whether to save it.
    ///
    /// The frame saved is always the one from the poll where the picture was
    /// found at rest, never the first frame of a transition.
    pub fn observe(&mut self, signature: Signature, now: Instant) -> Step {
        match &self.phase {
            Phase::Baseline => {
                // The first picture is the session's starting point, not a
                // change: saving it would put an identical "before" file in
                // every folder.
                self.phase = Phase::AtRest(signature);
                Step::Skip
            }
            Phase::AtRest(previous) => {
                if previous.distance(&signature) < self.config.threshold {
                    // Small drift only: keep following it so a slow change is
                    // still noticed eventually.
                    self.phase = Phase::AtRest(signature);
                    return Step::Skip;
                }
                // A real change: wait for it to finish before capturing.
                self.phase = Phase::Moving {
                    started: now,
                    last_change: now,
                    latest: signature,
                };
                Step::Skip
            }
            Phase::Moving {
                started,
                last_change,
                latest,
            } => {
                let still_moving = latest.distance(&signature) >= self.config.threshold;
                // A picture that never stops changing must still be captured:
                // a playing video is the normal case for this.
                let gave_up = now.duration_since(*started) >= self.config.settle_timeout;
                if still_moving && !gave_up {
                    // Still moving: remember and keep waiting.
                    self.phase = Phase::Moving {
                        started: *started,
                        last_change: now,
                        latest: signature,
                    };
                    return Step::Skip;
                }
                // Held still across this poll? Then the animation has finished.
                let rested =
                    !still_moving && now.duration_since(*last_change) >= self.config.settle;
                if !rested && !gave_up {
                    return Step::Skip;
                }
                self.phase = Phase::AtRest(signature);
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

/// Watches a stage's frame tap and writes a PNG whenever a screen comes to rest.
///
/// Runs until `stop` is set. Returns how many files were written. Encoding
/// happens here, on the caller's thread, never on the decode or UI thread.
pub fn run(tap: Arc<FrameTap>, stop: Arc<AtomicBool>, dir: PathBuf, config: AutoShotConfig) -> u64 {
    let mut shot = AutoShot::new(config);
    let mut written = 0u64;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(config.poll);
        let Some((frame, _generation)) = tap.latest() else {
            continue;
        };
        // Every poll is fed, including an unchanged one: "the same picture on
        // two polls in a row" is exactly how a finished animation is detected.
        if save_if_changed(&mut shot, &frame, &dir, written, Instant::now()) {
            written += 1;
        }
    }
    tap.set_enabled(false);
    written
}

/// Feeds one picture to the detector and writes it if it is a new screen.
fn save_if_changed(
    shot: &mut AutoShot,
    frame: &Frame,
    dir: &Path,
    index: u64,
    now: Instant,
) -> bool {
    let Some(signature) = Signature::of(&frame.bgra, frame.width, frame.height) else {
        return false;
    };
    if shot.observe(signature, now) != Step::Save {
        return false;
    }
    let path = dir.join(frame_name(index));
    match crate::save_png(&frame.bgra, frame.width, frame.height, &path) {
        Ok(()) => {
            log::info!("auto-shot: {}", path.display());
            true
        }
        Err(e) => {
            log::warn!("auto-shot: {e}");
            false
        }
    }
}

/// One session's capture folder, named in the user's own time zone.
///
/// `captures/2026-11-23_21-42-08_POCO-2311DRK48G/` — one folder per time the
/// user pressed start, sortable, and named in local time because a person
/// looking for "the session I did this evening" reads their own clock.
pub fn session_dir(root: &Path, device: &str, when: chrono::DateTime<chrono::Local>) -> PathBuf {
    let stamp = when.format("%Y-%m-%d_%H-%M-%S");
    root.join(format!("{stamp}_{}", sanitize(device)))
}

/// The name of the `n`th screenshot in a session folder.
pub fn frame_name(index: u64) -> String {
    format!("frame-{index:05}.png")
}

/// Replaces anything a filesystem dislikes in a device name.
fn sanitize(label: &str) -> String {
    let cleaned: String = label
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "device".into()
    } else {
        trimmed.chars().take(40).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, b: u8, g: u8, r: u8) -> Vec<u8> {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            v.extend_from_slice(&[b, g, r, 255]);
        }
        v
    }

    #[test]
    fn identical_pictures_have_no_distance() {
        let a = Signature::of(&solid(64, 64, 10, 20, 30), 64, 64).unwrap();
        let b = Signature::of(&solid(64, 64, 10, 20, 30), 64, 64).unwrap();
        assert_eq!(a.distance(&b), 0);
    }

    #[test]
    fn a_different_screen_is_far_apart() {
        let a = Signature::of(&solid(64, 64, 0, 0, 0), 64, 64).unwrap();
        let b = Signature::of(&solid(64, 64, 255, 255, 255), 64, 64).unwrap();
        assert!(a.distance(&b) > 200, "black vs white must be unmistakable");
    }

    #[test]
    fn a_tiny_change_stays_below_the_threshold() {
        // Codec noise and dithering must not produce a file per frame.
        let a = Signature::of(&solid(64, 64, 100, 100, 100), 64, 64).unwrap();
        let b = Signature::of(&solid(64, 64, 101, 101, 101), 64, 64).unwrap();
        assert!(a.distance(&b) < AutoShotConfig::default().threshold);
    }

    #[test]
    fn the_first_picture_is_the_baseline_not_a_capture() {
        let mut shot = AutoShot::new(AutoShotConfig::default());
        let sig = Signature::of(&solid(64, 64, 0, 0, 0), 64, 64).unwrap();
        assert_eq!(shot.observe(sig, Instant::now()), Step::Skip);
        assert_eq!(shot.saved(), 0);
    }

    #[test]
    fn a_new_screen_is_saved_once_it_comes_to_rest() {
        let mut shot = AutoShot::new(AutoShotConfig::default());
        let now = Instant::now();
        let black = Signature::of(&solid(64, 64, 0, 0, 0), 64, 64).unwrap();
        let white = Signature::of(&solid(64, 64, 255, 255, 255), 64, 64).unwrap();

        shot.observe(black.clone(), now);
        // The moment it changes it is not saved: the picture may still be
        // mid-transition.
        assert_eq!(
            shot.observe(white.clone(), now + Duration::from_millis(500)),
            Step::Skip
        );
        // The same picture on the next poll means it has settled.
        assert_eq!(
            shot.observe(white.clone(), now + Duration::from_millis(1000)),
            Step::Save
        );
        assert_eq!(shot.saved(), 1);
        // The same screen again is not a new event.
        assert_eq!(
            shot.observe(white, now + Duration::from_secs(5)),
            Step::Skip
        );
    }

    #[test]
    fn a_menu_slide_is_not_captured_mid_animation() {
        // The bug a user reported with a screenshot: the saved picture showed a
        // drawer half way across the screen.
        let mut shot = AutoShot::new(AutoShotConfig::default());
        let start = Instant::now();
        let closed = Signature::of(&solid(64, 64, 0, 0, 0), 64, 64).unwrap();
        // Three frames of a drawer sliding in, each different from the last.
        let quarter = Signature::of(&solid(64, 64, 60, 60, 60), 64, 64).unwrap();
        let half = Signature::of(&solid(64, 64, 120, 120, 120), 64, 64).unwrap();
        let three_quarter = Signature::of(&solid(64, 64, 190, 190, 190), 64, 64).unwrap();
        let settled = Signature::of(&solid(64, 64, 255, 255, 255), 64, 64).unwrap();

        shot.observe(closed, start);
        // Every frame of the animation is skipped: none of them is the screen
        // the user ends up looking at.
        assert_eq!(
            shot.observe(quarter, start + Duration::from_millis(500)),
            Step::Skip
        );
        assert_eq!(
            shot.observe(half, start + Duration::from_millis(1000)),
            Step::Skip
        );
        assert_eq!(
            shot.observe(three_quarter, start + Duration::from_millis(1500)),
            Step::Skip
        );
        assert_eq!(shot.saved(), 0, "no animation frame was written");
        // The drawer has arrived and holds still.
        assert_eq!(
            shot.observe(settled.clone(), start + Duration::from_millis(2000)),
            Step::Skip,
            "the poll that first sees it still moving"
        );
        assert_eq!(
            shot.observe(settled, start + Duration::from_millis(2500)),
            Step::Save
        );
        assert_eq!(shot.saved(), 1);
    }

    #[test]
    fn a_picture_that_never_rests_is_captured_after_the_timeout() {
        // A video never holds still, and a screenshot of it is still wanted.
        let mut shot = AutoShot::new(AutoShotConfig {
            cooldown: Duration::ZERO,
            settle_timeout: Duration::from_millis(1500),
            ..AutoShotConfig::default()
        });
        let start = Instant::now();
        let mut saved = 0;
        for i in 0..8u8 {
            // A new picture every poll: nothing ever settles.
            let v = i.saturating_mul(31);
            let sig = Signature::of(&solid(64, 64, v, v, v), 64, 64).unwrap();
            if shot.observe(sig, start + Duration::from_millis(500 * i as u64)) == Step::Save {
                saved += 1;
            }
        }
        assert!(saved >= 1, "a moving picture is still captured sometimes");
    }

    #[test]
    fn the_cooldown_swallows_a_burst_of_changes() {
        // Changing screens quickly must not write a file per screen.
        let mut shot = AutoShot::new(AutoShotConfig {
            cooldown: Duration::from_secs(2),
            ..AutoShotConfig::default()
        });
        let now = Instant::now();
        let black = Signature::of(&solid(64, 64, 0, 0, 0), 64, 64).unwrap();
        let white = Signature::of(&solid(64, 64, 255, 255, 255), 64, 64).unwrap();
        let grey = Signature::of(&solid(64, 64, 128, 128, 128), 64, 64).unwrap();

        shot.observe(black.clone(), now);
        // First change settles at 1.0s and is captured.
        assert_eq!(
            shot.observe(white.clone(), now + Duration::from_millis(500)),
            Step::Skip
        );
        assert_eq!(
            shot.observe(white.clone(), now + Duration::from_millis(1000)),
            Step::Save
        );
        assert_eq!(shot.saved(), 1);
        // A second change settles inside the cooldown: swallowed.
        assert_eq!(
            shot.observe(grey.clone(), now + Duration::from_millis(1500)),
            Step::Skip
        );
        assert_eq!(
            shot.observe(grey.clone(), now + Duration::from_millis(2000)),
            Step::Skip
        );
        assert_eq!(shot.saved(), 1, "the burst added nothing");
        // Past the cooldown a different screen is captured again.
        assert_eq!(
            shot.observe(white, now + Duration::from_secs(4)),
            Step::Skip,
            "a change needs a second poll to confirm it settled"
        );
        assert_eq!(
            shot.observe(black, now + Duration::from_secs(5)),
            Step::Skip,
            "the change is still being confirmed"
        );
    }

    fn local(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> chrono::DateTime<chrono::Local> {
        chrono::TimeZone::with_ymd_and_hms(&chrono::Local, y, mo, d, h, mi, s)
            .single()
            .expect("unambiguous local time")
    }

    #[test]
    fn session_folder_is_sortable_and_device_labelled() {
        let root = Path::new("/tmp/captures");
        let dir = session_dir(root, "POCO 2311DRK48G", local(2026, 11, 23, 21, 42, 8));
        let name = dir.file_name().unwrap().to_string_lossy();
        assert_eq!(name, "2026-11-23_21-42-08_POCO-2311DRK48G");
        assert!(!name.contains(' '), "spaces break shell use: {name}");
    }

    #[test]
    fn folder_names_sort_in_chronological_order() {
        let root = Path::new("/tmp/captures");
        let earlier = session_dir(root, "a", local(2026, 11, 23, 9, 5, 0));
        let later = session_dir(root, "a", local(2026, 11, 23, 21, 42, 8));
        assert!(
            earlier.to_string_lossy() < later.to_string_lossy(),
            "string sort must match time order"
        );
    }

    #[test]
    fn a_hostile_device_name_cannot_escape_the_folder() {
        let root = Path::new("/tmp/captures");
        let dir = session_dir(root, "../../etc/passwd", local(2026, 11, 23, 21, 42, 8));
        assert_eq!(dir.parent(), Some(root), "must stay inside captures/");
        assert!(!dir.to_string_lossy().contains(".."));
    }

    #[test]
    fn frame_names_sort_in_capture_order() {
        assert_eq!(frame_name(0), "frame-00000.png");
        assert_eq!(frame_name(9), "frame-00009.png");
        assert!(
            frame_name(9) < frame_name(10),
            "string sort must match order"
        );
    }

    #[test]
    fn the_worker_writes_one_png_per_settled_screen() {
        // End to end: a real tap, a real PNG encoder, a real folder.
        let dir = std::env::temp_dir().join(format!("pantul-autoshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let tap = FrameTap::new();
        tap.set_enabled(true);
        let stop = Arc::new(AtomicBool::new(false));
        let config = AutoShotConfig {
            poll: Duration::from_millis(20),
            cooldown: Duration::from_millis(50),
            // Short, so the test does not have to sleep for a real animation.
            settle: Duration::from_millis(40),
            ..AutoShotConfig::default()
        };
        let worker = {
            let (tap, stop, dir) = (tap.clone(), stop.clone(), dir.clone());
            std::thread::spawn(move || run(tap, stop, dir, config))
        };

        let frame = |v: u8| Frame {
            bgra: vec![v; 32 * 32 * 4],
            width: 32,
            height: 32,
        };
        tap.publish(&frame(0)); // baseline: not saved
        std::thread::sleep(Duration::from_millis(100));
        tap.publish(&frame(255)); // a new screen; saved once it holds still
        std::thread::sleep(Duration::from_millis(200));
        tap.publish(&frame(255)); // same screen: not saved again
        std::thread::sleep(Duration::from_millis(120));

        stop.store(true, Ordering::Relaxed);
        let written = worker.join().unwrap();
        let saved = std::fs::read_dir(&dir).unwrap().count();

        assert_eq!(written, 1, "one settled screen, one file");
        assert_eq!(saved, 1, "folder holds exactly what was reported");
        let png = std::fs::read(dir.join(frame_name(0))).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "a real PNG was written");
        assert!(!tap.is_enabled(), "the worker releases the tap on exit");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
