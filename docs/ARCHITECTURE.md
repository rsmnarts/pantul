# Pantul — Architecture

## Crate graph (dependency direction, one way)

```
apps/desktop ──▶ pantul-core ──▶ (nothing internal)
      │                ▲
      ├──▶ pantul-android ─┤
      ├──▶ pantul-ios ─────┤ (device crates implement core's Session traits)
      ├──▶ pantul-airplay ─┤
      ├──▶ pantul-clip ────┤
      ├──▶ pantul-rec ────▶ pantul-video
      ├──▶ pantul-video ───┘
      └──▶ pantul-audio
```

- `core` defines the shared types and traits; it depends on no internal crate.
- Device crates (`android`, `ios`, `airplay`) depend on `core` and produce frames.
- `video` and `audio` are the **only** crates with platform code.
- `rec` and `clip` are pure Rust; they consume `video` types and produce files.

## Key traits (in `core` + `video`/`audio`)

```rust
// core::session — one live device
trait Session { fn id(&self) -> &DeviceId; fn state(&self) -> SessionState; fn stop(&mut self); }
struct SessionManager { /* HashMap<DeviceId, Arc<Mutex<Box<dyn Session>>>> */ }

// video::decoder — hardware decode, per platform
trait VideoDecoder {
    fn push(&mut self, frame: &EncodedFrame) -> Vec<Frame>;
    fn codec_data(&self) -> Option<ConfigData>;   // SPS/PPS/hvcC — for the recorder
    fn next_frame(&mut self, timeout: Duration) -> Option<Frame>;
}

// video::view — the on-screen stage, per platform
trait VideoView {
    fn start(&mut self, source: Box<dyn FrameSource>);
    fn snapshot(&self, timeout: Duration) -> Option<Frame>;   // screenshots
    fn on_pointer(&mut self, cb: PointerCb);                  // control input
}

// audio::sink — output, one impl for all platforms (cpal)
trait AudioSink { fn run(self: Box<Self>); }

// clip — two-way clipboard
trait DeviceClipboard { fn get(&self) -> Result<ClipItem, String>; fn set(&self, i: &ClipItem) -> Result<(), String>; }
```

`SessionManager` is a map **by device id** from day one — multiple devices can
stream concurrently, each bound to its own window and control rail (see
[`MULTI_DEVICE.md`](MULTI_DEVICE.md)).

## Data flow

```
device ──H.264/HEVC Annex B──▶ FrameSource ──▶ VideoDecoder (hw) ──▶ Frame ──▶ VideoView
                                     │
                                     └──▶ Recorder (remux → .mp4, no re-encode)
decoded frame ──snapshot──▶ PNG (rec::screenshot)
audio ──AAC/Opus──▶ decoder ──▶ JitterBuffer ──▶ AudioSink (cpal) ──▶ speaker
clipboard: arboard ⇄ ClipSync ⇄ DeviceClipboard (scrcpy ctrl / iOS pasteboard)
```

**Recording = remux, not re-encode.** The device stream is already H.264/HEVC; the
recorder wraps NAL units into MP4 samples (`mp4` crate). Near-zero CPU, source
quality, one path for Android and iOS.

## Platform backends

| Concern | Windows | macOS | Later |
|---|---|---|---|
| Decode | Media Foundation (DXVA) | VideoToolbox | VAAPI |
| Render | D3D11 child HWND, flip model | CAMetalLayer child NSView | — |
| Audio out | WASAPI via cpal | CoreAudio via cpal | PulseAudio via cpal |
| Device transport | adb (Android) / usbmuxd via Apple Devices (iOS) | adb / built-in usbmuxd | — |
| Clipboard | arboard | arboard | arboard |
| Clipboard → device | scrcpy control (Android), pasteboard sync (iOS) | same | — |

## Threading rules

- The UI thread runs Slint/winit only — never device I/O, decode, or audio.
- Each session owns its I/O threads; frames cross to the stage via the `FrameSource`
  trait, not shared mutable state.
- Audio runs on its own thread pulling from the jitter buffer.
