//! Touch, keys and hardware buttons on iOS 27+ over CoreDevice HID.
//!
//! Every event here is *synthetic*: the device's `dtuhidd` daemon posts it as
//! if it came from real hardware. `dtuhidd` only exists from iOS 27, which is
//! why this path has no equivalent on iOS 17–26 — those need WebDriverAgent.
//!
//! **The authentication gate:** the device silently drops every synthetic HID
//! event unless a `displayservice` media stream is active. The event decodes
//! and dispatches cleanly, the daemon even logs it, and nothing happens on
//! screen. We always have that stream — it is the mirror the user is looking
//! at — so the gate is already satisfied; the caller just has to keep the
//! stream alive for as long as it wants control.
//!
//! Coordinates are normalised to 0..65535, not pixels. The stage reports
//! pointer positions as fractions of the visible picture (see
//! [`pantul_video::PointerEvent`]), so the conversion is a multiply.
//!
//! The tunnel is shared, never reopened: opening a second `CoreDeviceProxy`
//! closes the first, which would kill the mirror. Both [`AdapterHandle`] and
//! [`RsdHandshake`] are `Clone`, so this module gets its own handles onto the
//! same tunnel.

use std::sync::mpsc;
use std::sync::Arc;

use idevice::services::core_device::hid::{
    ButtonState, IndigoHidClient, UniversalHidServiceClient, TOUCHSCREEN_STATE_CONTACT,
    TOUCHSCREEN_STATE_RELEASE,
};
use idevice::ReadWrite;
use idevice::RsdService;

/// The device's touchscreen coordinate space: both axes are 16-bit.
const HID_MAX: f64 = 65_535.0;

/// One command for the control thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// A finger is on the glass at this fraction of the picture.
    Touch { contact: bool, u: f32, v: f32 },
    /// A timed touch drag between two normalized screen points (e.g. arrow-key
    /// scrolling). Coalesced while one is already in flight so holding a key
    /// never builds up a laggy queue.
    Swipe { from: (f32, f32), to: (f32, f32) },
    /// A key press or release, as a USB HID keyboard usage code.
    Key { usage: u64, down: bool },
    /// An atomic key tap (with optional Left Shift), used for typing so a
    /// focus change can never leave a key or Shift stuck down.
    KeyTap { usage: u64, shift: bool },
    /// A hardware button (power, volume) by HID consumer/page usage.
    Button { page: u64, code: u64, down: bool },
    /// Navigation actions: left-edge back swipe, Home, and the app switcher.
    Gesture { gesture: Gesture },
    /// Lock or wake the device (the side button, not a navigation key).
    Lock { down: bool },
    /// A modifier-chord shortcut, e.g. Cmd+C.
    Chord { modifier: u64, usage: u64 },
}

/// The navigation actions exposed on the iOS control rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    /// Leave the foreground app and return to the Home screen (Consumer Menu
    /// `0x0c, 0x40` single press over Indigo HID).
    Home,
    /// Open the app switcher / recent apps (Consumer Menu `0x0c, 0x40` double
    /// press over Indigo HID).
    AppSwitcher,
    /// Drag right from the left edge: the system "back" motion. Verified on
    /// hardware: it pops a Settings submenu and navigates back in apps.
    Back,
}

/// The back gesture starts at the very left edge — iOS ignores a drag that
/// begins even a few points in. 0.0 is the edge of the picture, which is the
/// edge of the glass.
const BACK_FROM: (f32, f32) = (0.0, 0.5);
const BACK_TO: (f32, f32) = (0.7, 0.5);
const BACK_STEPS: u16 = 12;
const BACK_STEP_DELAY: std::time::Duration = std::time::Duration::from_millis(16);

/// Hold and inter-click timing for the Home button (`button::HOME`).
///
/// SpringBoard ignores synthetic bottom-edge swipes on `mainTouchscreen`, but
/// honours the HID Consumer Menu button (`0x0c, 0x40`) on every iPhone and iPad
/// — including Face ID models: one press goes Home, two presses within the
/// double-click window open the app switcher.
const HOME_HOLD: std::time::Duration = std::time::Duration::from_millis(50);
const HOME_DOUBLE_GAP: std::time::Duration = std::time::Duration::from_millis(120);

const SCROLL_STEPS: u16 = 8;
const SCROLL_STEP_DELAY: std::time::Duration = std::time::Duration::from_millis(12);

/// USB HID keyboard modifier usages.
pub const KEY_LEFT_SHIFT: u64 = 0xe1;
pub const KEY_LEFT_ALT: u64 = 0xe2;
/// Left GUI (Command) on a USB HID keyboard, for Cmd-based shortcuts.
pub const KEY_LEFT_GUI: u64 = 0xe3;

/// Turns a fraction of the picture into the device's 0..65535 space.
///
/// Values outside the picture are clamped rather than rejected: a drag that
/// leaves the window still ends where the finger was, which is what a real
/// touchscreen does at an edge.
pub fn normalize(u: f32, v: f32) -> (u16, u16) {
    // Only NaN has no sensible position. An infinite coordinate is a drag that
    // went off the edge, so it clamps to that edge like any other overshoot.
    let one = |x: f32| {
        if x.is_nan() {
            0
        } else {
            (f64::from(x).clamp(0.0, 1.0) * HID_MAX).round() as u16
        }
    };
    (one(u), one(v))
}

/// The USB HID keyboard usage code for a character on a US layout, and whether
/// it needs Shift. Uses the same table as the Android path so both platforms
/// type the same thing.
pub fn char_usage(c: char) -> Option<(u64, bool)> {
    Some(match c {
        'a'..='z' => (0x04 + (c as u64 - 'a' as u64), false),
        'A'..='Z' => (0x04 + (c as u64 - 'A' as u64), true),
        '1'..='9' => (0x1e + (c as u64 - '1' as u64), false),
        '0' => (0x27, false),
        ' ' => (0x2c, false),
        '\n' | '\r' => (0x28, false),
        '\t' => (0x2b, false),
        '-' => (0x2d, false),
        '_' => (0x2d, true),
        '=' => (0x2e, false),
        '+' => (0x2e, true),
        '[' => (0x2f, false),
        '{' => (0x2f, true),
        ']' => (0x30, false),
        '}' => (0x30, true),
        '\\' => (0x31, false),
        '|' => (0x31, true),
        ';' => (0x33, false),
        ':' => (0x33, true),
        '\'' => (0x34, false),
        '"' => (0x34, true),
        '`' => (0x35, false),
        '~' => (0x35, true),
        ',' => (0x36, false),
        '<' => (0x36, true),
        '.' => (0x37, false),
        '>' => (0x37, true),
        '/' => (0x38, false),
        '?' => (0x38, true),
        '!' => (0x1e, true),
        '@' => (0x1f, true),
        '#' => (0x20, true),
        '$' => (0x21, true),
        '%' => (0x22, true),
        '^' => (0x23, true),
        '&' => (0x24, true),
        '*' => (0x25, true),
        '(' => (0x26, true),
        ')' => (0x27, true),
        _ => return None,
    })
}

/// The usage code for the non-character keys the stage reports.
pub fn named_key_usage(key: pantul_video::Key) -> Option<u64> {
    use pantul_video::Key;
    Some(match key {
        Key::Char(c) => return char_usage(c).map(|(usage, _)| usage),
        Key::Enter => 0x28,
        Key::Backspace => 0x2a,
        Key::Tab => 0x2b,
        Key::Escape => 0x29,
        Key::Delete => 0x4c,
        Key::Home => 0x4a,
        Key::End => 0x4d,
        Key::PageUp => 0x4b,
        Key::PageDown => 0x4e,
        Key::Right => 0x4f,
        Key::Left => 0x50,
        Key::Down => 0x51,
        Key::Up => 0x52,
    })
}

/// Whether a character needs Shift held while its usage code is sent.
pub fn needs_shift(key: pantul_video::Key) -> bool {
    match key {
        pantul_video::Key::Char(c) => char_usage(c).is_some_and(|(_, shift)| shift),
        _ => false,
    }
}

/// Sends input to the device on a thread of its own.
///
/// The HID clients are not `Send`, and the UI must never wait on the tunnel, so
/// the connection lives here and callers only push into a channel. A full or
/// closed channel is not an error the caller can act on: input is
/// best-effort by nature.
pub struct HidController {
    tx: Option<tokio::sync::mpsc::UnboundedSender<Input>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    scrolling: Arc<std::sync::atomic::AtomicBool>,
    /// The surfaces the device had when we connected, for diagnostics.
    surfaces: Vec<idevice::services::core_device::hid::HidSurface>,
}

impl HidController {
    /// Connects the HID services over an already-open tunnel.
    ///
    /// `adapter` and `rsd` are clones of the mirror session's handles — the
    /// same tunnel, not a second one.
    pub(crate) fn spawn(
        adapter: jktcp::handle::AdapterHandle,
        rsd: idevice::services::rsd::RsdHandshake,
        stop: Arc<std::sync::atomic::AtomicBool>,
    ) -> std::io::Result<Self> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Input>();
        let (ready_tx, ready_rx) =
            mpsc::channel::<Result<Vec<idevice::services::core_device::hid::HidSurface>, String>>();
        let thread_stop = stop.clone();
        let scrolling = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_scrolling = scrolling.clone();
        // Its own thread and its own single-threaded scheduler, for two
        // reasons: `RsdService::connect_rsd` returns a future the compiler
        // cannot prove `Send` for every lifetime (which is also why the
        // session runtime is not enough), and HID traffic must never make the
        // UI wait. This is the same shape `idevice`'s own tools use.
        std::thread::Builder::new()
            .name("ios-hid".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("HID runtime: {e}")));
                        return;
                    }
                };
                let local = tokio::task::LocalSet::new();
                rt.block_on(local.run_until(async move {
                    match connect(adapter, rsd).await {
                        Ok((mut touch, indigo)) => {
                            // Report the surfaces now: "connected" and "there
                            // is a touchscreen" are different facts, and only
                            // the second one means taps can land.
                            let surfaces =
                                touch.list_connected_services().await.unwrap_or_default();
                            let _ = ready_tx.send(Ok(surfaces.clone()));
                            run(touch, indigo, rx, thread_stop, thread_scrolling).await;
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                        }
                    }
                }));
            })?;
        // The caller learns about a missing service now, not on the first tap:
        // a silent controller is the "mirror works but touch does nothing"
        // report this module exists to prevent.
        match ready_rx.recv_timeout(std::time::Duration::from_secs(20)) {
            Ok(Ok(surfaces)) => {
                let touchscreen = surfaces.iter().any(|s| {
                    s.product
                        .as_deref()
                        .is_some_and(|p| p.to_lowercase().contains("touch"))
                });
                if touchscreen {
                    log::info!(
                        "ios: {} HID surface(s), touchscreen present",
                        surfaces.len()
                    );
                } else {
                    // Connected but no touchscreen surface: taps will decode and
                    // do nothing. Saying so beats a silent, dead mirror.
                    log::warn!(
                        "ios: {} HID surface(s) but no touchscreen; touch will not land",
                        surfaces.len()
                    );
                }
                Ok(Self {
                    tx: Some(tx),
                    stop,
                    scrolling,
                    surfaces,
                })
            }
            Ok(Err(e)) => Err(std::io::Error::other(e)),
            Err(_) => Err(std::io::Error::other("the HID service did not answer")),
        }
    }

    /// The HID surfaces the device registered when the controller connected.
    pub fn surfaces(&self) -> &[idevice::services::core_device::hid::HidSurface] {
        &self.surfaces
    }

    /// Queues one command. Never blocks and never fails loudly.
    pub fn send(&self, input: Input) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.stop.load(Relaxed) {
            return;
        }
        let is_swipe = matches!(input, Input::Swipe { .. });
        if is_swipe
            && self
                .scrolling
                .compare_exchange(false, true, Relaxed, Relaxed)
                .is_err()
        {
            return;
        }
        if let Some(tx) = &self.tx {
            if tx.send(input).is_err() && is_swipe {
                self.scrolling.store(false, Relaxed);
            }
        } else if is_swipe {
            self.scrolling.store(false, Relaxed);
        }
    }
}

trait HidSink {
    async fn touchscreen(&mut self, state: u8, x: u16, y: u16)
        -> Result<(), idevice::IdeviceError>;
    async fn button(
        &mut self,
        page: u64,
        code: u64,
        state: ButtonState,
    ) -> Result<(), idevice::IdeviceError>;
    async fn keyboard(
        &mut self,
        usage: u64,
        state: ButtonState,
    ) -> Result<(), idevice::IdeviceError>;
    async fn pause(&mut self, duration: std::time::Duration);
}

struct LiveHidSink<'a> {
    touch: &'a mut UniversalHidServiceClient<Box<dyn ReadWrite>>,
    indigo: &'a mut IndigoHidClient<Box<dyn ReadWrite>>,
}

impl HidSink for LiveHidSink<'_> {
    async fn touchscreen(
        &mut self,
        state: u8,
        x: u16,
        y: u16,
    ) -> Result<(), idevice::IdeviceError> {
        self.touch.send_touchscreen(state, x, y, None).await
    }

    async fn button(
        &mut self,
        page: u64,
        code: u64,
        state: ButtonState,
    ) -> Result<(), idevice::IdeviceError> {
        self.indigo.send_button(page, code, state).await
    }

    async fn keyboard(
        &mut self,
        usage: u64,
        state: ButtonState,
    ) -> Result<(), idevice::IdeviceError> {
        self.indigo.send_keyboard(usage, state).await
    }

    async fn pause(&mut self, duration: std::time::Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// Performs an iOS navigation action over the appropriate HID channel.
///
/// - `Back` drags horizontally from the left screen edge (`x = 0.0 -> 0.7`) at
///   ~60 Hz so `UIScreenEdgePanGestureRecognizer` sees smooth edge motion and
///   completes the interactive pop transition.
/// - `Home` taps Consumer Menu (`0x0c, 0x40`) once over Indigo HID.
/// - `AppSwitcher` double-taps Consumer Menu (`0x0c, 0x40`) within
///   SpringBoard's double-click window to open recent apps.
async fn perform_gesture(
    sink: &mut impl HidSink,
    gesture: Gesture,
) -> Result<(), idevice::IdeviceError> {
    match gesture {
        Gesture::Back => swipe_back(sink).await,
        Gesture::Home => press_home(sink, 1).await,
        Gesture::AppSwitcher => press_home(sink, 2).await,
    }
}

async fn press_home(sink: &mut impl HidSink, clicks: u8) -> Result<(), idevice::IdeviceError> {
    let (page, code) = button::HOME;
    for i in 0..clicks {
        if i > 0 {
            sink.pause(HOME_DOUBLE_GAP).await;
        }
        sink.button(page, code, ButtonState::Down).await?;
        sink.pause(HOME_HOLD).await;
        sink.button(page, code, ButtonState::Up).await?;
    }
    Ok(())
}

async fn swipe_back(sink: &mut impl HidSink) -> Result<(), idevice::IdeviceError> {
    swipe_points(sink, BACK_FROM, BACK_TO, BACK_STEPS, BACK_STEP_DELAY).await
}

async fn swipe_points(
    sink: &mut impl HidSink,
    from: (f32, f32),
    to: (f32, f32),
    steps: u16,
    delay: std::time::Duration,
) -> Result<(), idevice::IdeviceError> {
    let (from_x, from_y) = normalize(from.0, from.1);
    let (to_x, to_y) = normalize(to.0, to.1);
    let steps = steps.max(1);

    sink.touchscreen(TOUCHSCREEN_STATE_CONTACT, from_x, from_y)
        .await?;
    for i in 1..=steps {
        let t = f32::from(i) / f32::from(steps);
        let x = (from_x as f32 + (to_x as f32 - from_x as f32) * t).round() as u16;
        let y = (from_y as f32 + (to_y as f32 - from_y as f32) * t).round() as u16;
        sink.pause(delay).await;
        sink.touchscreen(TOUCHSCREEN_STATE_CONTACT, x, y).await?;
    }
    sink.touchscreen(TOUCHSCREEN_STATE_RELEASE, to_x, to_y)
        .await
}

async fn tap_key(
    sink: &mut impl HidSink,
    usage: u64,
    shift: bool,
) -> Result<(), idevice::IdeviceError> {
    if shift {
        sink.keyboard(KEY_LEFT_SHIFT, ButtonState::Down).await?;
    }
    let tapped = async {
        sink.keyboard(usage, ButtonState::Down).await?;
        sink.keyboard(usage, ButtonState::Up).await
    }
    .await;
    if shift {
        let released = sink.keyboard(KEY_LEFT_SHIFT, ButtonState::Up).await;
        tapped?;
        return released;
    }
    tapped
}

/// Presses a modifier, taps a key, releases the modifier.
///
/// iOS reads Cmd+C / Cmd+V from the *command* modifier, which on a USB keyboard
/// is Left GUI. Sending the pair in the right order is what makes it a
/// shortcut rather than two stray keys.
pub async fn chord(
    indigo: &mut IndigoHidClient<Box<dyn ReadWrite>>,
    modifier: u64,
    usage: u64,
) -> Result<(), idevice::IdeviceError> {
    indigo.send_keyboard(modifier, ButtonState::Down).await?;
    let tapped = async {
        indigo.send_keyboard(usage, ButtonState::Down).await?;
        indigo.send_keyboard(usage, ButtonState::Up).await
    }
    .await;
    // Release the modifier even when the key press failed, or the device is
    // left with Cmd held down.
    let released = indigo.send_keyboard(modifier, ButtonState::Up).await;
    tapped?;
    released
}

/// Opens both HID services. The universal service carries touch and keys; the
/// indigo service carries hardware buttons.
async fn connect(
    mut adapter: jktcp::handle::AdapterHandle,
    mut rsd: idevice::services::rsd::RsdHandshake,
) -> Result<
    (
        UniversalHidServiceClient<Box<dyn ReadWrite>>,
        IndigoHidClient<Box<dyn ReadWrite>>,
    ),
    String,
> {
    // `backboardd` needs a moment to pair the HID surfaces with the media
    // stream that just started; connecting immediately gets an empty surface
    // list and events that go nowhere.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let touch = UniversalHidServiceClient::connect_rsd(&mut adapter, &mut rsd)
        .await
        .map_err(|e| format!("connect to the HID service: {e}"))?;
    let indigo = IndigoHidClient::connect_rsd(&mut adapter, &mut rsd)
        .await
        .map_err(|e| format!("connect to the indigo HID service: {e}"))?;
    log::info!("ios: HID control connected");
    Ok((touch, indigo))
}

struct ResetFlag<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for ResetFlag<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Applies commands until the channel closes or the session stops.
async fn run(
    mut touch: UniversalHidServiceClient<Box<dyn ReadWrite>>,
    mut indigo: IndigoHidClient<Box<dyn ReadWrite>>,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Input>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    scrolling: Arc<std::sync::atomic::AtomicBool>,
) {
    let mut failing = 0u32;
    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let Some(input) = rx.recv().await else { break };
        let result = match input {
            Input::Touch { contact, u, v } => {
                let (x, y) = normalize(u, v);
                let state = if contact {
                    TOUCHSCREEN_STATE_CONTACT
                } else {
                    TOUCHSCREEN_STATE_RELEASE
                };
                touch.send_touchscreen(state, x, y, None).await
            }
            Input::Swipe { from, to } => {
                let _guard = ResetFlag(&scrolling);
                let mut sink = LiveHidSink {
                    touch: &mut touch,
                    indigo: &mut indigo,
                };
                swipe_points(&mut sink, from, to, SCROLL_STEPS, SCROLL_STEP_DELAY).await
            }
            Input::Key { usage, down } => {
                let state = if down {
                    ButtonState::Down
                } else {
                    ButtonState::Up
                };
                indigo.send_keyboard(usage, state).await
            }
            Input::KeyTap { usage, shift } => {
                let mut sink = LiveHidSink {
                    touch: &mut touch,
                    indigo: &mut indigo,
                };
                tap_key(&mut sink, usage, shift).await
            }
            Input::Button { page, code, down } => {
                let state = if down {
                    ButtonState::Down
                } else {
                    ButtonState::Up
                };
                indigo.send_button(page, code, state).await
            }
            // The side button is Generic Desktop / System Sleep, which is how
            // iOS reports both lock and wake.
            Input::Lock { down } => {
                let state = if down {
                    ButtonState::Down
                } else {
                    ButtonState::Up
                };
                indigo.send_button(0x01, 0x82, state).await
            }
            Input::Gesture { gesture } => {
                let mut sink = LiveHidSink {
                    touch: &mut touch,
                    indigo: &mut indigo,
                };
                perform_gesture(&mut sink, gesture).await
            }
            Input::Chord { modifier, usage } => chord(&mut indigo, modifier, usage).await,
        };
        match result {
            Ok(()) => failing = 0,
            Err(e) => {
                // A dead tunnel is not recoverable from here; the session's
                // stop flag will follow. Report the first few, then stay quiet
                // so a broken session does not flood the log at 60 lines/s.
                failing += 1;
                if failing <= 3 {
                    log::warn!("ios: HID input failed: {e}");
                }
            }
        }
    }
    log::debug!("ios: HID control stopped");
}

/// Hardware buttons, as HID usage-page / usage-code pairs.
pub mod button {
    /// Home: HID Consumer page, Menu (`kHIDUsage_Csmr_Menu`).
    pub const HOME: (u64, u64) = (0x0c, 0x40);
    /// Power / lock: HID Generic Desktop page, System Power Down.
    pub const POWER: (u64, u64) = (0x01, 0x81);
    /// Volume up / down live on the Consumer page.
    pub const VOLUME_UP: (u64, u64) = (0x0c, 0xe9);
    pub const VOLUME_DOWN: (u64, u64) = (0x0c, 0xea);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fraction_maps_across_the_whole_hid_space() {
        assert_eq!(normalize(0.0, 0.0), (0, 0));
        assert_eq!(normalize(0.5, 0.5), (32_768, 32_768));
        assert_eq!(normalize(1.0, 1.0), (65_535, 65_535));
    }

    #[test]
    fn out_of_range_and_invalid_points_are_clamped_not_dropped() {
        // A drag that leaves the window still has to end somewhere sensible.
        assert_eq!(normalize(-0.5, 1.5), (0, 65_535));
        assert_eq!(normalize(f32::NAN, f32::INFINITY), (0, 65_535));
    }

    #[test]
    fn letters_and_digits_use_the_us_layout_table() {
        assert_eq!(char_usage('a'), Some((0x04, false)));
        assert_eq!(char_usage('z'), Some((0x1d, false)));
        assert_eq!(char_usage('A'), Some((0x04, true)));
        assert_eq!(char_usage('1'), Some((0x1e, false)));
        assert_eq!(char_usage('0'), Some((0x27, false)));
        assert_eq!(char_usage(' '), Some((0x2c, false)));
        // A character with no US-layout key is refused rather than guessed.
        assert_eq!(char_usage('é'), None);
    }

    #[test]
    fn named_keys_do_not_collide_with_characters() {
        use pantul_video::Key;
        assert_eq!(named_key_usage(Key::Enter), Some(0x28));
        assert_eq!(named_key_usage(Key::Backspace), Some(0x2a));
        assert_eq!(named_key_usage(Key::Escape), Some(0x29));
        // 'a' goes through the character table, not the named one.
        assert_eq!(named_key_usage(Key::Char('a')), Some(0x04));
    }

    #[derive(Debug, PartialEq, Eq)]
    enum RecordedOp {
        Touch {
            state: u8,
            x: u16,
            y: u16,
        },
        Button {
            page: u64,
            code: u64,
            state: ButtonState,
        },
        Key {
            usage: u64,
            state: ButtonState,
        },
        Pause(std::time::Duration),
    }

    #[derive(Default)]
    struct RecordingSink {
        ops: Vec<RecordedOp>,
    }

    impl HidSink for RecordingSink {
        async fn touchscreen(
            &mut self,
            state: u8,
            x: u16,
            y: u16,
        ) -> Result<(), idevice::IdeviceError> {
            self.ops.push(RecordedOp::Touch { state, x, y });
            Ok(())
        }

        async fn button(
            &mut self,
            page: u64,
            code: u64,
            state: ButtonState,
        ) -> Result<(), idevice::IdeviceError> {
            self.ops.push(RecordedOp::Button { page, code, state });
            Ok(())
        }

        async fn keyboard(
            &mut self,
            usage: u64,
            state: ButtonState,
        ) -> Result<(), idevice::IdeviceError> {
            self.ops.push(RecordedOp::Key { usage, state });
            Ok(())
        }

        async fn pause(&mut self, duration: std::time::Duration) {
            self.ops.push(RecordedOp::Pause(duration));
        }
    }

    fn run_gesture(gesture: Gesture) -> Vec<RecordedOp> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("test runtime");
        let mut sink = RecordingSink::default();
        rt.block_on(perform_gesture(&mut sink, gesture))
            .expect("recording sink cannot fail");
        sink.ops
    }

    #[test]
    fn home_gesture_taps_consumer_menu_once() {
        let ops = run_gesture(Gesture::Home);
        assert_eq!(
            ops,
            vec![
                RecordedOp::Button {
                    page: 0x0c,
                    code: 0x40,
                    state: ButtonState::Down,
                },
                RecordedOp::Pause(HOME_HOLD),
                RecordedOp::Button {
                    page: 0x0c,
                    code: 0x40,
                    state: ButtonState::Up,
                },
            ]
        );
    }

    #[test]
    fn app_switcher_gesture_double_taps_consumer_menu() {
        let ops = run_gesture(Gesture::AppSwitcher);
        assert_eq!(
            ops,
            vec![
                RecordedOp::Button {
                    page: 0x0c,
                    code: 0x40,
                    state: ButtonState::Down,
                },
                RecordedOp::Pause(HOME_HOLD),
                RecordedOp::Button {
                    page: 0x0c,
                    code: 0x40,
                    state: ButtonState::Up,
                },
                RecordedOp::Pause(HOME_DOUBLE_GAP),
                RecordedOp::Button {
                    page: 0x0c,
                    code: 0x40,
                    state: ButtonState::Down,
                },
                RecordedOp::Pause(HOME_HOLD),
                RecordedOp::Button {
                    page: 0x0c,
                    code: 0x40,
                    state: ButtonState::Up,
                },
            ]
        );
    }

    #[test]
    fn back_gesture_drags_from_left_edge_and_releases() {
        let ops = run_gesture(Gesture::Back);
        assert_eq!(
            ops.first(),
            Some(&RecordedOp::Touch {
                state: TOUCHSCREEN_STATE_CONTACT,
                x: 0,
                y: 32_768,
            }),
            "must start right on the left edge (x = 0)"
        );
        let (end_x, end_y) = normalize(BACK_TO.0, BACK_TO.1);
        assert_eq!(
            ops.last(),
            Some(&RecordedOp::Touch {
                state: TOUCHSCREEN_STATE_RELEASE,
                x: end_x,
                y: end_y,
            }),
            "must lift past mid-screen so interactive pop completes"
        );
        let contacts: Vec<u16> = ops
            .iter()
            .filter_map(|op| match *op {
                RecordedOp::Touch {
                    state: TOUCHSCREEN_STATE_CONTACT,
                    x,
                    ..
                } => Some(x),
                _ => None,
            })
            .collect();
        assert_eq!(contacts.len(), usize::from(BACK_STEPS) + 1);
        assert!(
            contacts.windows(2).all(|w| w[1] > w[0]),
            "every step must advance strictly rightward"
        );
    }

    #[test]
    fn shift_is_reported_for_uppercase_and_symbols() {
        use pantul_video::Key;
        assert!(needs_shift(Key::Char('A')));
        assert!(needs_shift(Key::Char('?')));
        assert!(!needs_shift(Key::Char('a')));
        assert!(!needs_shift(Key::Enter));
    }

    #[test]
    fn shifted_key_tap_always_releases_shift_after_key_up() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("test runtime");
        let mut sink = RecordingSink::default();
        rt.block_on(tap_key(&mut sink, 0x04, true)).unwrap();
        assert_eq!(
            sink.ops,
            vec![
                RecordedOp::Key {
                    usage: KEY_LEFT_SHIFT,
                    state: ButtonState::Down,
                },
                RecordedOp::Key {
                    usage: 0x04,
                    state: ButtonState::Down,
                },
                RecordedOp::Key {
                    usage: 0x04,
                    state: ButtonState::Up,
                },
                RecordedOp::Key {
                    usage: KEY_LEFT_SHIFT,
                    state: ButtonState::Up,
                },
            ]
        );
    }

    #[test]
    fn scroll_swipe_drags_between_normalized_endpoints() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("test runtime");
        let mut sink = RecordingSink::default();
        rt.block_on(swipe_points(
            &mut sink,
            (0.5, 0.68),
            (0.5, 0.32),
            SCROLL_STEPS,
            SCROLL_STEP_DELAY,
        ))
        .unwrap();
        let ys: Vec<u16> = sink
            .ops
            .iter()
            .filter_map(|op| match *op {
                RecordedOp::Touch {
                    state: TOUCHSCREEN_STATE_CONTACT,
                    y,
                    ..
                } => Some(y),
                _ => None,
            })
            .collect();
        assert_eq!(ys.len(), usize::from(SCROLL_STEPS) + 1);
        assert!(
            ys.windows(2).all(|w| w[1] < w[0]),
            "Down-arrow scroll drags upward monotonically"
        );
        assert!(matches!(
            sink.ops.last(),
            Some(RecordedOp::Touch {
                state: TOUCHSCREEN_STATE_RELEASE,
                ..
            })
        ));
    }
}
