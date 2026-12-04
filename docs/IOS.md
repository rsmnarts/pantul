# iOS Architecture & Protocol Notes (`pantul-ios`)

How Pantul discovers, mirrors, controls, and captures iPhones and iPads over Apple's CoreDevice stack (`crates/ios`).

> For zero-setup mirroring **without Developer Mode**, see [`AIRPLAY.md`](AIRPLAY.md).

---

## End-to-End Pipeline

On iOS 17+, developer services live behind CoreDevice's encrypted L3 tunnel rather than plain lockdown sockets. Pantul models each step explicitly so any failure reports an actionable reason to the user:

```text
usbmuxd (USB / Wi-Fi)
  └─▶ CoreDeviceProxy (CDTunnel handshake)
        └─▶ User-space TCP/UDP stack over tunnel (jktcp)
              └─▶ RSD handshake (Remote Service Discovery)
                    ├─▶ Cryptex1 DDI mount (if display service is absent)
                    ├─▶ com.apple.coredevice.displayservice (HEVC over RTP/UDP + RTCP)
                    ├─▶ com.apple.coredevice.hid.* (touch, keyboard, Indigo hardware buttons)
                    ├─▶ com.apple.coredevice.screencaptureservice (PNG & thumbnail JPEG)
                    └─▶ Pasteboard sync (two-way text clipboard)
```

---

## Module Overview

| Module | File | Responsibility |
|---|---|---|
| Discovery | `crates/ios/src/discovery.rs` | Lists USB and Wi-Fi devices over `usbmuxd` and reads device name, model, and iOS version via lockdown |
| DDI Mount | `crates/ios/src/ddi.rs` | Locates Xcode's `iOS_DDI` (`Cryptex1Assets`) and mounts it automatically when `displayservice` is missing |
| Session | `crates/ios/src/session.rs` | Opens the multi-thread Tokio runtime, establishes the `CoreDeviceProxy` tunnel + RSD handshake, and coordinates services |
| Live Stream | `crates/ios/src/live.rs` | Performs `AVConference` / `displayservice` negotiation, drains keep-alive audio, and sends RTCP feedback |
| RTP → Annex B | `crates/ios/src/stream.rs` | Depacketizes RTP/HEVC into ordered Annex B access units with IRAP keyframe detection (`FrameSource`) |
| HID Input | `crates/ios/src/hid.rs` | Touch, drag, US keyboard chords, and Indigo HID hardware buttons (`Back`, `Home`, `App Switcher`) |
| Pasteboard & Shot | `crates/ios/src/pasteboard.rs` | Two-way text clipboard (`SET` / `PULL`) and full-resolution PNG screenshots |
| Auto-Shot | `crates/ios/src/autoshot.rs` | Thumbnail JPEG change detector that captures a full PNG once screen animations settle |

---

## Key Protocol Details (Important for Contributors)

### 1. Single Tunnel Rule (`CoreDeviceProxy`)

Opening a second `CoreDeviceProxy` connection to an iPhone **closes the existing tunnel**, silently killing any active video stream or HID controller.

- Always clone and reuse the active session's `AdapterHandle` and `RsdHandshake` across display, HID, screenshot, and clipboard tasks rather than opening a fresh tunnel while mirroring.

### 2. Multi-Thread Async Runtime Requirement

`session::runtime()` intentionally constructs a **multi-thread Tokio runtime** (`rt-multi-thread`), not `new_current_thread()`.

- Why: `start_session` returns control to the caller once stream negotiation completes. A `current_thread` runtime stops polling background tasks as soon as `block_on` exits, leaving tunnel datagrams unread even while the phone reports `running: true`.
- `RsdService::connect_rsd` futures that are not `Send` across all lifetimes (such as HID) run inside a dedicated worker thread owning a `tokio::task::LocalSet`, fed via an MPSC channel so the UI thread never blocks.

### 3. Developer Disk Image (DDI) Mounting

When an iOS 17+ device connects after a reboot, `com.apple.coredevice.displayservice` is absent from the RSD service list until a Developer Disk Image is mounted:

1. `ddi.rs` checks `/Library/Developer/DeveloperDiskImages/iOS_DDI/Restore/BuildManifest.plist` (and the per-user developer directory).
2. `Cryptex1Assets::load` reads the four Cryptex1 payloads and installs them via `cryptexd::install_ddi` over the open tunnel using Apple's personalization ticket.
3. No Apple Developer paid account is required — installing Xcode (or Xcode beta matching beta iOS builds) provides the local DDI files.

### 4. iOS 27+ Display Stream & Firmware Limits

- **iOS 27+**: Supports live HEVC streaming (`1296×2800` @ 60 fps, plaintext RTP payload type 100) and `dtuhidd` HID input.
  - Negotiation requires passing the **device's own tunnel IPv6 address** (`…::1`) as `senderIP` (passing the host's `…::2` causes `EADDRNOTAVAIL` / error 49), controller feature mask `140`, distinct sender ports (`50000` audio / `50001` video), and distinct uppercase call UUIDs.
  - Both the video and audio UDP sockets must remain bound and drained; dropping the audio socket causes the device to tear down screen sharing.
  - `live::receive_stream` sends per-frame acknowledgements, `RCTL` every 50 ms, receiver reports every 1 s, and PLI/FIR on sequence gaps so motion stays artifact-free.
- **iOS 17–26**: `getmediasupportinfo` reports `supportedFeatures = 0` for the newer CoreDevice media stream, and `dtuhidd` does not exist on iOS ≤ 26. Pantul detects `supportedFeatures = 0` explicitly and suggests **AirPlay** for live mirroring while keeping CoreDevice screenshots and two-way clipboard available.

### 5. macOS VideoToolbox HEVC Quirks (`crates/video`)

Two details in `crates/video/src/platform/macos/decode.rs` are critical for iOS HEVC streams:

- **Codec-aware NAL parsing**: H.264 NAL types live in `byte[0] & 0x1f`, whereas HEVC NAL types live in `(byte[0] >> 1) & 0x3f` (VPS = 32, SPS = 33, PPS = 34). Format descriptions for HEVC require all three parameter sets (`VPS + SPS + PPS`).
- **Software fallback allowed**: `EnableHardwareAcceleratedVideoDecoder` is set explicitly to `0` (omitting the key is insufficient) so VideoToolbox can fall back cleanly rather than failing silently with `kVTVideoDecoderBadDataErr` (`-12909`) on device profiles hardware blocks reject.

### 6. Touch, Keyboard & Indigo Navigation (`hid.rs`)

- **Authentication gate**: iOS silently drops synthetic `dtuhidd` events unless a `displayservice` media stream is active. Always start HID *after* `start_display_stream`.
- **Normalized coordinates**: Pointer positions arrive as `0.0..=1.0` fractions of the visible picture and scale directly to `0..=65535` HID coordinates, independent of window size.
- **System navigation on Face ID iPhones**: SpringBoard ignores synthetic bottom-edge touchscreen swipes, so Pantul combines touchscreen and Indigo HID (`com.apple.coredevice.hid.indigo`):
  - **Back**: Left-edge horizontal swipe (`x = 0.0 → 0.7` at mid-height) on `mainTouchscreen`.
  - **Home**: Single press of Indigo HID Consumer Menu (`0x0c, 0x40`).
  - **App Switcher (Recents)**: Double press of Indigo HID Consumer Menu (`0x0c, 0x40`, 120 ms gap).

---

## Current Limitations & Open Contribution Areas

- **RemotePairing (`tunneld`) discovery**: Devices that transition from `usbmuxd` to Apple's newer RemotePairing transport (visible in `xcrun devicectl` while absent from `usbmuxd`) are not listed yet.
- **Desktop audio playback for iOS**: Keep-alive audio datagrams are drained on the tunnel socket, but decoding and routing them to `pantul-audio` is not wired yet.
- **MP4 recording on iOS**: `pantul-rec` currently remuxes H.264 (`avcC`); adding HEVC (`hvcC`) sample-entry writing will unlock lossless MP4 recording for iOS streams.
- **Multi-touch gestures**: Pinch-to-zoom and two-finger scroll reports are not synthesized yet.
