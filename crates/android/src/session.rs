//! The live Android session: adb → scrcpy server → decode → render + sound,
//! plus the control input. Implements [`pantul_core::Session`].

use std::io::Write;
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pantul_audio::{create_sink, JitterBuffer, SharedBuffer, CHANNELS};
use pantul_core::{DeviceId, Session, SessionState};
use pantul_video::{
    create_decoder, create_view, Codec, ConfigData, EncodedFrame, FrameSource, Key, KeyEvent,
    NativeWindow, PointerEvent, VideoView,
};

use crate::client::{check_server, start_server, AdbClient, Serial, ServerStatus, SERVER_VERSION};
use crate::control::{keycode, meta, Control, Position};
use crate::mirror::{Mirror, Options, Packet, StreamReader};
use crate::{adb, scrcpy};
use pantul_rec::{Recorder, RecorderConfig};

/// The mirror's video socket as a [`FrameSource`]: scrcpy packets become
/// Annex B encoded frames. A session packet (rotation) updates the shared
/// frame size and is not passed on; the next config packet is.
struct ScrcpySource {
    video: StreamReader<TcpStream>,
    frame: Arc<Mutex<FrameSize>>,
    /// Set while a recording runs: every access unit is remuxed as-is.
    rec: Arc<Mutex<Option<RecorderTap>>>,
    /// SPS/PPS seen on the stream. The device sends them once, in an early
    /// config packet — possibly long before a recording starts — so they are
    /// remembered here.
    codec_config: Option<ConfigData>,
}

/// An active recording plus the codec setup that must precede the first
/// sample. The recorder is fed straight from the device's bitstream — no
/// decode, no re-encode.
struct RecorderTap {
    recorder: Box<dyn Recorder>,
    codec: Codec,
    started: bool,
}

#[derive(Clone, Copy, Default)]
struct FrameSize {
    width: u16,
    height: u16,
}

impl ScrcpySource {
    /// Feeds one access unit to the active recorder, starting it on the first
    /// keyframe (the codec config arrives in that unit).
    fn tap(&self, annex_b: &[u8], pts_us: Option<u64>, keyframe: bool) {
        let mut guard = self.rec.lock().unwrap();
        let Some(tap) = guard.as_mut() else { return };
        if !tap.started {
            if !keyframe {
                return; // a file cannot start mid-GOP
            }
            // Parameter sets may be in this unit or were sent earlier in a
            // config packet; either way the recorder needs them first.
            let config = pantul_video::bitstream::config_from_annex_b(tap.codec, annex_b)
                .or_else(|| self.codec_config.clone());
            let Some(config) = config else {
                return; // nothing to build avcC from yet
            };
            let (w, h) = {
                let f = *self.frame.lock().unwrap();
                (f.width as u32, f.height as u32)
            };
            if let Err(e) = tap.recorder.start(tap.codec, &config, w, h) {
                log::warn!("record: {e}");
                *guard = None;
                return;
            }
            tap.started = true;
            log::info!("record: started");
        }
        tap.recorder.push(annex_b, pts_us, keyframe);
    }
}

impl FrameSource for ScrcpySource {
    fn next_frame(&mut self, _timeout: Duration) -> Option<EncodedFrame> {
        // Session packets never end the stream; a bounded number of them may
        // pass before the next config/media packet.
        for _ in 0..8 {
            match self.video.next_packet() {
                Ok(Packet::Session { width, height, .. }) => {
                    log::info!("android: capture {width}x{height}");
                    *self.frame.lock().unwrap() = FrameSize {
                        width: width.min(u16::MAX as u32) as u16,
                        height: height.min(u16::MAX as u32) as u16,
                    };
                }
                Ok(Packet::Config(data)) => {
                    if self.codec_config.is_none() {
                        let c = self.codec();
                        self.codec_config = pantul_video::bitstream::config_from_annex_b(c, &data);
                    }
                    self.tap(&data, None, true);
                    return Some(EncodedFrame {
                        annex_b: data,
                        pts_us: None,
                        keyframe: true,
                    });
                }
                Ok(Packet::Media { pts, key, data }) => {
                    self.tap(&data, Some(pts), key);
                    return Some(EncodedFrame {
                        annex_b: data,
                        pts_us: Some(pts),
                        keyframe: key,
                    });
                }
                Err(e) => {
                    log::info!("android: video stream ended ({e})");
                    return None;
                }
            }
        }
        None
    }

    fn codec(&self) -> Codec {
        match self.video.codec {
            crate::mirror::CODEC_H265 => Codec::H265,
            _ => Codec::H264,
        }
    }
}

/// The control socket writer; every send is best-effort (the session dies
/// with the stream anyway).
struct ControlWriter {
    stream: Mutex<Option<TcpStream>>,
}

impl ControlWriter {
    fn send(&self, msgs: &[Control]) {
        let mut guard = self.stream.lock().unwrap();
        if let Some(s) = guard.as_mut() {
            for m in msgs {
                let bytes = m.encode();
                if s.write_all(&bytes).is_err() {
                    log::warn!("android: control send failed");
                    return;
                }
            }
        }
    }
}

const SCROLL_STEPS: u16 = 8;
const SCROLL_STEP_DELAY: Duration = Duration::from_millis(12);

type EscapeHook = Box<dyn Fn() -> bool + Send + Sync>;

/// Converts pointer + keyboard events into scrcpy control messages.
pub struct ControlBridge {
    writer: Arc<ControlWriter>,
    frame: Arc<Mutex<FrameSize>>,
    scrolling: Arc<AtomicBool>,
    scroll_tx: std::sync::mpsc::Sender<((f32, f32), (f32, f32))>,
    escape_override: Mutex<Option<EscapeHook>>,
}

impl ControlBridge {
    fn new(writer: Arc<ControlWriter>, frame: Arc<Mutex<FrameSize>>) -> Arc<Self> {
        let scrolling = Arc::new(AtomicBool::new(false));
        let (scroll_tx, rx) = std::sync::mpsc::channel::<((f32, f32), (f32, f32))>();
        {
            let writer = writer.clone();
            let frame = frame.clone();
            let scrolling = scrolling.clone();
            std::thread::Builder::new()
                .name("android-scroll".into())
                .spawn(move || {
                    while let Ok((from, to)) = rx.recv() {
                        run_swipe(&writer, &frame, from, to);
                        scrolling.store(false, Ordering::Relaxed);
                    }
                })
                .expect("spawn android scroll thread");
        }
        Arc::new(Self {
            writer,
            frame,
            scrolling,
            scroll_tx,
            escape_override: Mutex::new(None),
        })
    }

    fn pos(&self, u: f32, v: f32) -> Position {
        frame_pos(&self.frame, u, v)
    }

    fn touch(&self, action: u8, u: f32, v: f32) {
        self.writer.send(&[touch_msg(action, self.pos(u, v))]);
    }

    fn on_pointer(&self, ev: PointerEvent) {
        use crate::control as c;
        match ev {
            PointerEvent::Down(u, v) => self.touch(c::ACTION_DOWN, u, v),
            PointerEvent::Move(u, v) => self.touch(c::ACTION_MOVE, u, v),
            PointerEvent::Up(u, v) => self.touch(c::ACTION_UP, u, v),
            // Android convention (like scrcpy): right click = BACK.
            PointerEvent::Secondary => {
                for m in Control::key_tap(keycode::BACK, 0) {
                    self.writer.send(&[m]);
                }
            }
            PointerEvent::Wheel(_, dy) => {
                // Wheel up is negative in most UIs; Android scroll up is positive.
                self.writer.send(&[Control::Scroll {
                    pos: self.pos(0.5, 0.5),
                    h: 0.0,
                    v: -dy.clamp(-16.0, 16.0),
                    buttons: 0,
                }]);
            }
            PointerEvent::Pinch(_, s) => {
                // A pinch is not mappable without two fingers; ignore for now.
                log::debug!("android: pinch ignored ({s})");
            }
        }
    }

    fn on_key(&self, ev: KeyEvent) {
        if !ev.down {
            // Text and key taps fire on press (including OS key-repeat).
            return;
        }
        // Unmodified arrow / page keys scroll via a background touch swipe so
        // touch-first Android apps (feeds, Reels/TikTok, launchers) scroll
        // smoothly without blocking the UI thread.
        if let Some((from, to)) = pantul_video::scroll_swipe_for_key(ev) {
            if self
                .scrolling
                .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
                && self.scroll_tx.send((from, to)).is_err()
            {
                self.scrolling.store(false, Ordering::Relaxed);
            }
            return;
        }
        let m = &ev.mods;
        // Esc is the back button unless the host window is in fullscreen
        // (where Esc exits fullscreen first so the user is never trapped).
        if ev.key == Key::Escape && !m.any() {
            if let Ok(guard) = self.escape_override.lock() {
                if let Some(hook) = guard.as_ref() {
                    if hook() {
                        return;
                    }
                }
            }
            self.writer.send(&Control::key_tap(keycode::BACK, 0)[..]);
            return;
        }
        // Copy and paste: Ctrl on a PC keyboard, Command on a Mac one. Android
        // understands both through the same meta flag, so either works.
        if (m.ctrl || m.meta) && !m.alt {
            if let Key::Char(c) = ev.key {
                // KEYCODE_A is 29 and the letters follow in order.
                let letter = |c: char| keycode::A + (c as i32 - 'a' as i32);
                let kc = match c.to_ascii_lowercase() {
                    l @ ('c' | 'v' | 'x' | 'a' | 'z') => Some(letter(l)),
                    _ => None,
                };
                if let Some(kc) = kc {
                    self.writer.send(&Control::key_tap(kc, meta_flags(m)));
                    return;
                }
            }
        }
        // Plain character: inject as text (the device's IME handles layout).
        if let Key::Char(c) = ev.key {
            if !m.any() {
                self.writer.send(&[Control::Text(c.to_string())]);
                return;
            }
            // Shortcut: map the character to an Android keycode + meta.
            let Some(kc) = keycode_from_char(c) else {
                return;
            };
            self.writer.send(&Control::key_tap(kc, meta_flags(m)));
            return;
        }
        let Some(kc) = (match ev.key {
            Key::Char(_) => None,
            Key::Enter => Some(keycode::ENTER),
            Key::Backspace => Some(keycode::DEL),
            Key::Tab => Some(keycode::TAB),
            Key::Escape => Some(keycode::ESCAPE),
            Key::Delete => Some(keycode::FORWARD_DEL),
            Key::Home => Some(keycode::MOVE_HOME),
            Key::End => Some(keycode::MOVE_END),
            Key::PageUp => Some(keycode::PAGE_UP),
            Key::PageDown => Some(keycode::PAGE_DOWN),
            Key::Left => Some(keycode::DPAD_LEFT),
            Key::Right => Some(keycode::DPAD_RIGHT),
            Key::Up => Some(keycode::DPAD_UP),
            Key::Down => Some(keycode::DPAD_DOWN),
        }) else {
            return;
        };
        self.writer.send(&Control::key_tap(kc, meta_flags(m)));
    }
}

fn frame_pos(frame: &Mutex<FrameSize>, u: f32, v: f32) -> Position {
    let f = *frame.lock().unwrap();
    // Before the first session packet the size is unknown; the server
    // ignores events with a wrong size, so pick something harmless.
    crate::control::position(u, v, f.width.max(1), f.height.max(1))
}

fn touch_msg(action: u8, pos: Position) -> Control {
    Control::Touch {
        action,
        pointer: crate::control::POINTER_ID_GENERIC_FINGER,
        pos,
        pressure: if action == crate::control::ACTION_UP {
            0.0
        } else {
            1.0
        },
        action_button: 0,
        buttons: 0,
    }
}

fn run_swipe(writer: &ControlWriter, frame: &Mutex<FrameSize>, from: (f32, f32), to: (f32, f32)) {
    use crate::control as c;
    writer.send(&[touch_msg(c::ACTION_DOWN, frame_pos(frame, from.0, from.1))]);
    for i in 1..=SCROLL_STEPS {
        let t = f32::from(i) / f32::from(SCROLL_STEPS);
        let u = from.0 + (to.0 - from.0) * t;
        let v = from.1 + (to.1 - from.1) * t;
        std::thread::sleep(SCROLL_STEP_DELAY);
        writer.send(&[touch_msg(c::ACTION_MOVE, frame_pos(frame, u, v))]);
    }
    writer.send(&[touch_msg(c::ACTION_UP, frame_pos(frame, to.0, to.1))]);
}

fn meta_flags(m: &pantul_video::Modifiers) -> i32 {
    // Command on macOS maps to Ctrl on Android so Cmd+C / Cmd+V / Cmd+A work.
    (i32::from(m.ctrl || m.meta) * meta::CTRL_ON)
        | (i32::from(m.shift) * meta::SHIFT_ON)
        | (i32::from(m.alt) * meta::ALT_ON)
}

/// `KeyEvent.KEYCODE_*` for A..Z, 0..9 on the US layout.
fn keycode_from_char(c: char) -> Option<i32> {
    let c = c.to_ascii_uppercase();
    match c {
        'A'..='Z' => Some(keycode::A + (c as i32 - 'A' as i32)),
        '0'..='9' => Some(7 + (c as i32 - '0' as i32)),
        ' ' => Some(keycode::SPACE),
        _ => None,
    }
}

/// Monotonic id for clipboard updates (the server drops stale sequences).
fn next_clipboard_sequence() -> i64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed) as i64
}

/// One live Android mirroring session.
pub struct AndroidSession {
    id: DeviceId,
    device_name: String,
    video_codec: Codec,
    state: SessionState,
    stop: Arc<AtomicBool>,
    /// The scrcpy server's shell + socket handles — MUST stay alive for the
    /// server to keep streaming; dropping it kills the server.
    mirror_session: Option<crate::mirror::Session>,
    stopper: Option<crate::mirror::Stopper>,
    threads: Vec<std::thread::JoinHandle<()>>,
    view: Option<Box<dyn VideoView>>,
    bridge: Option<Arc<ControlBridge>>,
    audio_sink: Option<Box<dyn pantul_audio::AudioSink>>,
    /// Where the recorder is fed from; `None` when nothing records.
    recorder_slot: Arc<Mutex<Option<RecorderTap>>>,
    /// Clipboard text the device pushed (taken once by the UI).
    clipboard_in: crate::mirror::ClipboardInbox,
    /// Where presented pictures go for auto-screenshots.
    tap: std::sync::Arc<pantul_video::FrameTap>,
}

impl AndroidSession {
    /// Connects and starts mirroring with default stream options.
    pub fn start(
        serial: &str,
        native_window: NativeWindow,
        data_dir: &Path,
    ) -> Result<Self, String> {
        Self::start_with_options(serial, native_window, data_dir, &Options::default(), false)
    }

    /// Connects and starts mirroring with caller-customized stream options.
    pub fn start_with_options(
        serial: &str,
        native_window: NativeWindow,
        data_dir: &Path,
        options: &Options,
        start_muted: bool,
    ) -> Result<Self, String> {
        let id = DeviceId(serial.to_string());
        let adb_bin = adb::ensure_adb(data_dir)?;
        let client = AdbClient::default();
        // Share a compatible server; never kill another tool's one.
        match check_server(&client, SERVER_VERSION) {
            ServerStatus::NotRunning => {
                start_server(&adb_bin, client.addr.port())
                    .map_err(|e| format!("adb start: {e}"))?;
            }
            ServerStatus::Compatible(_) => {}
            ServerStatus::Mismatch { found, expected } => {
                return Err(format!(
                    "another program runs an adb server with protocol {found}, this app needs {expected}; \
                     close that program (or set ANDROID_ADB_SERVER_PORT) and try again"
                ));
            }
            ServerStatus::Foreign(e) => {
                return Err(format!(
                    "port {} is not an adb server: {e}",
                    client.addr.port()
                ));
            }
        }
        let server_jar = scrcpy::ensure_server(data_dir)?;
        log::info!("android: starting session for {serial}");
        let mut mirror = Mirror::start(&client, &Serial(serial), &server_jar, options)?;
        let device_name = mirror.device_name.clone();

        let frame = Arc::new(Mutex::new(FrameSize::default()));
        let stop = Arc::new(AtomicBool::new(false));

        // Sound: one thread feeds the jitter buffer from the audio socket,
        // the sink plays from it on its own thread. Without sound (Android 10
        // or an output-less machine) mirroring goes on.
        let mut threads = Vec::new();
        let mut audio_sink: Option<Box<dyn pantul_audio::AudioSink>> = None;
        if let Some(audio) = mirror.audio.take() {
            let jitter: SharedBuffer = Arc::new(Mutex::new(JitterBuffer::default()));
            let stop_feed = stop.clone();
            let jitter_feed = jitter.clone();
            threads.push(
                std::thread::Builder::new()
                    .name("android-audio".into())
                    .spawn(move || feed_audio(audio, jitter_feed, stop_feed))
                    .expect("spawn audio feed thread"),
            );
            match create_sink(jitter.clone()) {
                // The sink's cpal worker runs on its own thread; the session
                // keeps only the handle and halts it on stop.
                Ok(sink) => {
                    if start_muted {
                        sink.set_muted(true);
                    }
                    audio_sink = Some(sink);
                }
                Err(e) => log::warn!("audio: {e}; mirroring without sound"),
            }
        }

        // Video: the stage owns decoding and rendering. Fail fast when the
        // platform cannot decode the stream's codec.
        let stopper = mirror.stopper().ok();
        // Keep the server's shell + sockets alive: dropping them shuts the
        // server down (this was the "streams end immediately" bug).
        let clipboard_in = mirror.clipboard_in.clone();
        let mirror_session = mirror.take_session();
        let recorder_slot: Arc<Mutex<Option<RecorderTap>>> = Arc::new(Mutex::new(None));
        let source = ScrcpySource {
            video: mirror.video,
            frame: frame.clone(),
            rec: recorder_slot.clone(),
            codec_config: None,
        };
        let video_codec = source.codec();
        create_decoder(video_codec).map_err(|e| format!("video decoder: {e}"))?;
        // The mirror window holds nothing but the picture (the controls live
        // in a separate floating panel).
        let insets = pantul_video::StageInsets::default();
        let mut view = create_view(native_window, insets)?;
        // Attached before `start` so the stage can publish from its first
        // frame; the tap does nothing until auto-screenshots enable it.
        let tap = pantul_video::FrameTap::new();
        view.set_frame_tap(tap.clone());

        // Control input (omitted in read-only / presentation mode).
        let writer = Arc::new(ControlWriter {
            stream: Mutex::new(mirror.control.take()),
        });
        let bridge = if options.control {
            if options.turn_screen_off {
                writer.send(&[Control::SetDisplayPower { on: false }]);
            }
            let bridge = ControlBridge::new(writer, frame);
            {
                let b = bridge.clone();
                view.on_pointer(Box::new(move |ev| b.on_pointer(ev)));
            }
            {
                let b = bridge.clone();
                view.on_key(Box::new(move |ev| b.on_key(ev)));
            }
            Some(bridge)
        } else {
            None
        };

        view.start(Box::new(source));

        Ok(Self {
            id,
            device_name,
            video_codec,
            state: SessionState::Streaming,
            stop,
            mirror_session: Some(mirror_session),
            stopper,
            threads,
            view: Some(view),
            bridge,
            audio_sink,
            recorder_slot,
            clipboard_in,
            tap,
        })
    }

    /// Plays a recorded wire file through the real pipeline (no adb, no
    /// scrcpy): the fixture source feeds the stage, the PCM sidecar the
    /// jitter buffer. For verifying decode + render + sound without a device.
    pub fn start_fixture(
        source: pantul_video::FrameSourceBox,
        native_window: NativeWindow,
        audio_path: &Path,
    ) -> Result<Self, String> {
        let id = DeviceId("fixture".into());
        let stop = Arc::new(AtomicBool::new(false));

        let mut threads = Vec::new();
        let mut audio_sink: Option<Box<dyn pantul_audio::AudioSink>> = None;
        if audio_path.exists() {
            let jitter: SharedBuffer = Arc::new(Mutex::new(JitterBuffer::default()));
            let stop_feed = stop.clone();
            let jitter_feed = jitter.clone();
            let path = audio_path.to_path_buf();
            threads.push(
                std::thread::Builder::new()
                    .name("fixture-audio".into())
                    .spawn(move || {
                        let _ = crate::fixture::feed_fixture_audio(&path, jitter_feed, stop_feed);
                    })
                    .expect("spawn fixture audio thread"),
            );
            match create_sink(jitter) {
                Ok(sink) => audio_sink = Some(sink),
                Err(e) => log::warn!("audio: {e}; playing without sound"),
            }
        }

        let video_codec = source.codec();
        create_decoder(video_codec).map_err(|e| format!("video decoder: {e}"))?;
        // The mirror window holds nothing but the picture (the controls live
        // in a separate floating panel).
        let insets = pantul_video::StageInsets::default();
        let mut view = create_view(native_window, insets)?;
        let tap = pantul_video::FrameTap::new();
        view.set_frame_tap(tap.clone());
        view.start(source);

        Ok(Self {
            id,
            device_name: "Fixture".into(),
            video_codec,
            state: SessionState::Streaming,
            stop,
            mirror_session: None,
            stopper: None,
            threads,
            view: Some(view),
            bridge: None,
            audio_sink,
            recorder_slot: Arc::new(Mutex::new(None)),
            clipboard_in: crate::mirror::ClipboardInbox::default(),
            tap,
        })
    }

    /// Rotates the device (toolbar action).
    pub fn rotate(&self) {
        if let Some(b) = &self.bridge {
            b.writer.send(&[Control::RotateDevice]);
        }
    }

    /// Expands the Android notification shade (toolbar action).
    pub fn expand_notifications(&self) {
        if let Some(b) = &self.bridge {
            b.writer.send(&[Control::ExpandNotifications]);
        }
    }

    /// Sets the physical phone screen power state (`false` = screen off).
    pub fn set_display_power(&self, on: bool) {
        if let Some(b) = &self.bridge {
            b.writer.send(&[Control::SetDisplayPower { on }]);
        }
    }

    /// True when input control is active (false in read-only mode).
    pub fn has_control(&self) -> bool {
        self.bridge.is_some()
    }

    /// ADB serial this session was opened against.
    pub fn serial(&self) -> &str {
        &self.id.0
    }

    /// Device marketing/model name reported by scrcpy meta header.
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Active video stream codec (`Codec::H264` or `Codec::H265`).
    pub fn video_codec(&self) -> Codec {
        self.video_codec
    }

    /// True when an audio output sink is active for this session.
    pub fn has_audio(&self) -> bool {
        self.audio_sink.is_some()
    }

    /// True while audio playback is muted (or unavailable).
    pub fn is_muted(&self) -> bool {
        self.audio_sink.as_ref().is_none_or(|s| s.is_muted())
    }

    /// Mutes or unmutes audio playback; returns the new `muted` state if audio exists.
    pub fn set_muted(&self, muted: bool) -> Option<bool> {
        let sink = self.audio_sink.as_ref()?;
        sink.set_muted(muted);
        Some(sink.is_muted())
    }

    /// Toggles audio mute and returns `Some(is_muted)` when an audio sink exists.
    pub fn toggle_muted(&self) -> Option<bool> {
        let sink = self.audio_sink.as_ref()?;
        let next = !sink.is_muted();
        sink.set_muted(next);
        Some(next)
    }

    /// Starts an MP4 recording of the device bitstream (remux, no re-encode).
    /// Returns once the recorder is armed; it starts at the next keyframe.
    pub fn start_recording(&self, dir: &Path) -> Result<(), String> {
        if self.video_codec != Codec::H264 {
            return Err(
                "MP4 recording requires H.264 codec (change in Preferences › Stream)".into(),
            );
        }
        if self.recorder_slot.lock().unwrap().is_some() {
            return Err("already recording".into());
        }
        let recorder = pantul_rec::create_recorder(RecorderConfig {
            dir: dir.to_path_buf(),
            name: None,
        })?;
        *self.recorder_slot.lock().unwrap() = Some(RecorderTap {
            recorder,
            codec: Codec::H264,
            started: false,
        });
        Ok(())
    }

    /// Stops recording and finalizes the file. `None` when nothing recorded.
    pub fn stop_recording(&self) -> Result<Option<std::path::PathBuf>, String> {
        let tap = self.recorder_slot.lock().unwrap().take();
        let Some(tap) = tap else { return Ok(None) };
        if !tap.started {
            // Nothing was captured (no keyframe yet): drop the empty file.
            let path = tap.recorder.finish()?;
            std::fs::remove_file(&path).ok();
            log::info!("record: stopped before the first keyframe");
            return Ok(None);
        }
        let path = tap.recorder.finish()?;
        log::info!("record: saved {path:?}");
        Ok(Some(path))
    }

    /// True while a recording is armed.
    pub fn is_recording(&self) -> bool {
        self.recorder_slot.lock().unwrap().is_some()
    }

    /// Saves the picture currently on screen as a PNG.
    pub fn screenshot(&self, dir: &Path) -> Result<std::path::PathBuf, String> {
        let view = self.view.as_ref().ok_or("no video stage")?;
        let frame = view
            .snapshot(Duration::from_secs(2))
            .ok_or("no frame on screen yet")?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let path = pantul_rec::default_png_name(dir, now);
        pantul_rec::save_png(&frame.bgra, frame.width, frame.height, &path)?;
        log::info!("screenshot: saved {path:?}");
        Ok(path)
    }

    /// Copies text to the device clipboard (optionally pasting it).
    pub fn set_clipboard(&self, text: &str, paste: bool) {
        if let Some(b) = &self.bridge {
            b.writer.send(&[Control::SetClipboard {
                sequence: next_clipboard_sequence(),
                paste,
                text: text.to_string(),
            }]);
        }
    }

    /// Asks the device for its clipboard; the answer arrives on the control
    /// socket and is read by [`Self::take_clipboard`].
    pub fn request_clipboard(&self) {
        if let Some(b) = &self.bridge {
            b.writer.send(&[Control::GetClipboard {
                copy_key: crate::control::COPY_KEY_NONE,
            }]);
        }
    }

    /// Takes the newest clipboard text the device sent, if any.
    pub fn take_clipboard(&self) -> Option<String> {
        self.clipboard_in
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Presses and releases a device key (toolbar navigation buttons:
    /// back, home, recents, volume, power).
    pub fn press_keycode(&self, keycode: i32) {
        if let Some(b) = &self.bridge {
            b.writer.send(&Control::key_tap(keycode, 0));
        }
    }

    /// True while the session streams (the UI's status line reads this).
    pub fn is_live(&self) -> bool {
        self.state == SessionState::Streaming
    }

    /// The stage's frame tap, for auto-screenshots.
    pub fn frame_tap(&self) -> std::sync::Arc<pantul_video::FrameTap> {
        self.tap.clone()
    }

    /// The device's serial or name, for labelling a capture folder.
    pub fn label(&self) -> String {
        self.id.0.clone()
    }

    /// The size of the frame actually on screen (the host window follows
    /// this aspect). `None` until the first frame is presented.
    pub fn capture_size(&self) -> Option<(u32, u32)> {
        self.view.as_ref().and_then(|v| v.frame_size())
    }

    /// Moves/resizes the stage to the rect the UI measured. Called from the
    /// main thread (Slint callback or session start).
    pub fn set_stage_bounds(&mut self, x: i32, y: i32, w: u32, h: u32) {
        if let Some(view) = self.view.as_mut() {
            view.set_bounds(x, y, w, h, true);
        }
    }

    /// Returns keyboard focus to the stage after a rail button click.
    pub fn focus(&self) {
        if let Some(view) = self.view.as_ref() {
            view.focus();
        }
    }

    /// Installs a hook invoked on unmodified `Escape`; returning `true`
    /// consumes the key (used to leave borderless fullscreen).
    pub fn set_escape_override(&self, hook: impl Fn() -> bool + Send + Sync + 'static) {
        if let Some(b) = &self.bridge {
            *b.escape_override.lock().unwrap() = Some(Box::new(hook));
        }
    }
}

impl Session for AndroidSession {
    fn id(&self) -> &DeviceId {
        &self.id
    }

    fn state(&self) -> SessionState {
        self.state
    }

    fn stop(&mut self) {
        if self.state == SessionState::Idle {
            return;
        }
        self.state = SessionState::Idle;
        self.stop.store(true, Relaxed);
        self.bridge = None; // drops the control socket
        if let Some(s) = &self.stopper {
            s.stop();
        }
        self.mirror_session = None; // drop the shell + sockets (already stopped)
        if let Some(mut sink) = self.audio_sink.take() {
            sink.halt();
        }
        if let Some(mut view) = self.view.take() {
            view.stop();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        log::info!("android: session stopped");
    }
}

impl Drop for AndroidSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Audio socket → jitter buffer. The sink thread pulls from the buffer.
fn feed_audio(
    mut audio: StreamReader<TcpStream>,
    jitter: Arc<Mutex<JitterBuffer>>,
    stop: Arc<AtomicBool>,
) {
    loop {
        if stop.load(Relaxed) {
            return;
        }
        match audio.next_packet() {
            Ok(Packet::Media { data, .. }) => {
                // PCM s16le stereo; the jitter buffer wants host-endian i16.
                let pairs = data.as_chunks::<2>().0;
                let mut samples = Vec::with_capacity(pairs.len());
                for chunk in pairs {
                    samples.push(i16::from_le_bytes(*chunk));
                }
                if !samples.len().is_multiple_of(CHANNELS) {
                    samples.truncate(samples.len() / CHANNELS * CHANNELS);
                }
                jitter.lock().unwrap().feed(&samples);
            }
            Ok(_) => {} // a raw-PCM stream has no other packets, but be safe
            Err(e) => {
                log::info!("android: audio stream ended ({e})");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pantul_video::Modifiers;

    #[test]
    fn command_and_ctrl_both_set_android_ctrl_meta_flag() {
        let cmd = Modifiers {
            meta: true,
            ..Modifiers::default()
        };
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        assert_eq!(meta_flags(&cmd), meta::CTRL_ON);
        assert_eq!(meta_flags(&ctrl), meta::CTRL_ON);
    }

    #[test]
    fn touch_release_carries_zero_pressure() {
        let pos = Position {
            x: 100,
            y: 200,
            width: 1080,
            height: 2400,
        };
        let down = touch_msg(crate::control::ACTION_DOWN, pos);
        let up = touch_msg(crate::control::ACTION_UP, pos);
        assert!(matches!(down, Control::Touch { pressure, .. } if pressure == 1.0));
        assert!(matches!(up, Control::Touch { pressure, .. } if pressure == 0.0));
    }
}
