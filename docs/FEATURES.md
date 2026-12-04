# Feature notes: recording, screenshots, clipboard (Android)

Phase 2 behaviour, plus the per-vendor limits you will meet in the field. The
goal is that nobody has to guess why a feature behaves oddly on a given phone.

## Recording (MP4)

The device's own H.264 bitstream is remuxed into MP4 — the frames are copied,
never decoded and re-encoded (CPU cost is a memcpy, quality is identical to
what the phone sends).

Things that follow from that design:

| Behaviour | Why | What the user sees |
|---|---|---|
| Recording starts at a keyframe, not instantly | An MP4 cannot begin mid-GOP; the file would be undecodable | "Recording — starts at the next keyframe". scrcpy sends a keyframe every ~10 s by default, so start can take up to that long |
| Stopping before the first keyframe produces nothing | There is no decodable sample yet | "Recording stopped (nothing captured yet)"; no empty file is left behind |
| The first frame's duration is assumed to be 1/30 s | The container needs a duration before the next sample arrives | Only affects the very first frame's timing |
| H.264 only | The server is asked for `video_codec=h264`; the `mp4` crate cannot write HEVC parameter sets | A HEVC stream reports a clear error instead of writing a broken file |
| Rotation mid-recording keeps the original size | The MP4 track's dimensions are fixed at the first keyframe | Record again after rotating for a correctly sized file |

Recordings land in the app data directory under `captures/`
(`~/Library/Application Support/pantul/captures` on macOS).

## Screenshots (PNG)

The PNG is taken from the decoded picture that is currently on screen, so it
matches what you see (rotation and size included), and it works whether or not
a recording is running.

- macOS: the last presented `CVPixelBuffer` is copied out.
- Windows: the render thread keeps the latest converted frame.
- Nothing has been decoded yet (first seconds of a session) → the action
  reports "no frame on screen yet" instead of writing an empty image.

## Clipboard (two-way)

Text only in this phase; images arrive later.

| Direction | Mechanism |
|---|---|
| Desktop → device | scrcpy `SetClipboard` on the control socket. The text is placed on the device clipboard; it is not pasted automatically |
| Device → desktop | The device pushes its clipboard when something is copied; the session stores it and the UI writes it to the desktop clipboard on the next tick |

Limit: 256 KiB per clipboard message (the server truncates anything longer).

### Per-vendor notes

| Vendor / Android | Behaviour |
|---|---|
| Android 7+ (general) | `get/set clipboard` is the documented path; expected to work |
| Android 10+ | Clipboard access is restricted to the foreground app and the active IME. While mirroring, the app you are looking at is the foreground app, so copying there still reaches the desktop |
| Samsung (One UI) | The clipboard history is mediated by the Samsung keyboard; `get clipboard` can return `null` when the keyboard is not the active IME. Workaround: open any text field (keyboard shows), copy again |
| Xiaomi / POCO (MIUI, HyperOS) | Verified on a POCO 2311DRK48G (Android 16): device → desktop works without extra steps. MIUI may show a clipboard-access toast |
| Devices with a locked-down clipboard (some enterprise ROMs) | The request returns nothing; the desktop keeps its previous clipboard. Nothing is lost, but no sync happens |
| Android ≤ 6 | Unsupported; the control message type does not exist. Mirroring and recording still work |

## What is verified

- Recording from a real POCO 2311DRK48G (Android 16, 848×1920): MP4 written,
  `ffprobe` reports H.264 183 frames / 3.85 s, full decode with `ffmpeg -f null`
  completes with zero errors.
- Screenshot from the same device: valid RGBA PNG at 848×1920.
- Clipboard both ways on the same device (desktop → device text, device →
  desktop push).
- The remux path is also covered by an automated test that reads the checked-in
  fixture and asserts the MP4 structure (`crates/rec/tests/remux_fixture.rs`).

Windows was compile-checked only (`cargo check --target x86_64-pc-windows-msvc`);
the screenshot path there reads the render thread's texture and has not run on
real hardware yet.
