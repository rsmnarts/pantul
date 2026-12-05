<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/pantul-logo-horizontal-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/logo/pantul-logo-horizontal-light.svg">
    <img alt="Pantul" src="assets/logo/pantul-logo-horizontal-light.svg" height="48">
  </picture>
</p>

**English** · [Indonesia](README.id.md)

[![CI](https://github.com/rsmnarts/pantul/actions/workflows/ci.yml/badge.svg)](https://github.com/rsmnarts/pantul/actions/workflows/ci.yml)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2021%20stable-orange.svg)](rust-toolchain.toml)

**Your phone's screen on your desktop.** Hardware-decoded Android and iOS screen mirroring for **macOS and Windows** — written in Rust with a native Slint UI, shipped as one small binary with no WebView and zero telemetry.

> _Pantul_ comes from Indonesian, meaning **"to reflect"**.

---

## Highlights

- **Android over USB & Wi-Fi** — Powered by Google's official `adb` and unmodified `scrcpy-server` (downloaded on first use and verified with pinned SHA-256 checksums). Includes automatic USB-to-Wi-Fi switchover, remembered wireless endpoints, and in-app 6-digit pairing for Android 11+ Wireless Debugging.
- **iPhone & iPad via two paths**:
  - **AirPlay Receiver (no Developer Mode required)** — Advertises **Pantul** on your local network so you can mirror straight from iOS _Control Center → Screen Mirroring_.
  - **CoreDevice / USB & Tunnel** — Built on `idevice` with pure-Rust cryptography (no C toolchain required on Windows) for device discovery, live PNG screenshots, two-way pasteboard sync, Developer Disk Image mounting, HID control, and CoreDevice media streaming.
- **Multiple Devices at Once** — Mirror an Android phone and an iPhone (or several phones) side by side, each in its own window with an isolated control rail and automatic screen layout.
- **Full Input Control** — Mouse/trackpad touch & gestures, keyboard typing and shortcuts, scroll, screen rotation, volume, power, and Android navigation keys.
- **Lossless Screen Recording (MP4 Remux)** — Writes the device's own H.264 bitstream straight into an `.mp4` container without decoding or re-encoding. Near-zero CPU usage and identical source quality.
- **Screenshots & Smart Auto-Shot** — Save instant PNGs from the presented GPU frame, or enable **Auto-shot** to automatically capture a PNG whenever the screen changes and settles after an animation.
- **Two-Way Clipboard** — Copy text on your desktop and paste on your phone, or copy on your phone and paste on your desktop (`arboard` ⇄ `scrcpy` control / iOS `pasteboardservice`).
- **Native Desktop Integration** — Native OS menu bar (`muda`), system tray icon, dark Slint interface, and bilingual UI strings (English & Indonesian).

## Capability Matrix

Pantul only exposes controls in the side rail that are genuinely supported by the active transport:

| Capability              | Android (`scrcpy`)                             | iOS (`CoreDevice`)                                      | iOS (`AirPlay`)                                                      |
| ----------------------- | ---------------------------------------------- | ------------------------------------------------------- | -------------------------------------------------------------------- |
| Discovery (USB / Wi-Fi) | ✅ USB + Wi-Fi + mDNS pairing                  | ✅ USB + Wi-Fi (`usbmuxd`)                              | ✅ mDNS (`_airplay._tcp`)                                            |
| Live Video Mirror       | ✅ H.264 / HEVC                                | 🟡 Wired for iOS 27+ (see [`docs/IOS.md`](docs/IOS.md)) | 🟡 Receiver & stage wired (see [`docs/AIRPLAY.md`](docs/AIRPLAY.md)) |
| Desktop Audio           | ✅ Low-latency `cpal` jitter buffer            | ➖ Planned                                              | ➖ Video-only receiver                                               |
| Touch & Keyboard Input  | ✅ Full (`scrcpy` control)                     | ✅ USB HID over CoreDevice                              | ➖ Receive-only protocol                                             |
| MP4 Recording (Remux)   | ✅ Lossless H.264 remux                        | ➖ Pending stream capture                               | ➖ Receive-only                                                      |
| PNG Screenshot          | ✅ From presented frame                        | ✅ Via `screencaptureservice`                           | ✅ From presented frame                                              |
| Smart Auto-Screenshot   | ✅ Luminance settle detector                   | ✅ Thumbnail diff + full PNG                            | ✅ Luminance settle detector                                         |
| Two-Way Clipboard       | ✅ Text (see [vendor notes](docs/FEATURES.md)) | ✅ Text (`pasteboardservice`)                           | ➖ Receive-only                                                      |

### Desktop Backends

| Layer                 | macOS                                  | Windows                                                         |
| --------------------- | -------------------------------------- | --------------------------------------------------------------- |
| Hardware Video Decode | `VideoToolbox`                         | Media Foundation (`MFT`)                                        |
| Video Stage           | Layer-backed `NSView` (`CAMetalLayer`) | Direct3D 11 child `HWND`                                        |
| Audio Output          | CoreAudio (`cpal`)                     | WASAPI (`cpal`)                                                 |
| Runtime Verification  | ✅ Verified on hardware & fixtures     | 🟡 Cross-compiled & CI-tested; hardware runtime testing welcome |

## Quick Start

### Prerequisites

- **Rust `stable`** toolchain via [rustup](https://rustup.rs/).
- **Android**: Nothing else to install. Pantul uses an existing `adb` server if one is already running, or downloads Google's official `platform-tools` and `scrcpy-server` on first Android use (SHA-256 verified before extraction).
- **iOS (macOS)**: Built-in `usbmuxd` works out of the box for trusted devices and AirPlay. CoreDevice streaming on iOS 17+ requires Xcode's Developer Disk Image (`/Library/Developer/DeveloperDiskImages`).
- **iOS (Windows)**: Install _Apple Devices_ (or iTunes) so `usbmuxd` is available.

### Build & Run

```sh
git clone https://github.com/rsmnarts/pantul.git
cd pantul
cargo run --release -p pantul
```

### Connecting Your Phone

1. **Choose an Output Folder (for Screenshots & Recording)**: Open `Pantul → Preferences` in the menu bar to pick where captures are saved. Pantul never hides captures inside internal app-data folders.
2. **Android**:
   - **USB (first time)**: Enable _USB debugging_ on your phone and plug it in. Once you tap _Allow_, Pantul automatically switches it to Wi-Fi and remembers the address so you can unplug the cable.
   - **Cable-free (Android 11+)**: Open _Developer options → Wireless debugging → Pair device with pairing code_. Pantul detects the mDNS pairing service automatically and shows a 6-digit input box right in the launcher.
3. **iPhone / iPad**:
   - **No Developer Mode**: Switch to the _iPhone_ tab, click **AirPlay**, then open _Control Center → Screen Mirroring → Pantul_ on your iPhone or iPad.
   - **USB / CoreDevice**: Plug in your iPhone once and tap _Trust_. Select it in the _iPhone_ tab for screenshots, two-way clipboard, and CoreDevice sessions.

### Running Without a Physical Phone

Pantul ships with a synthetic `scrcpy` wire fixture (640×360 H.264 test pattern + 440 Hz stereo PCM) so you can exercise the real hardware decoder, video stage, audio jitter buffer, and multi-window layout without connecting a phone:

```sh
# Single mirror window
PANTUL_FIXTURE=apps/desktop/fixtures/synthetic-640x360.scrcpy cargo run -p pantul

# Side-by-side multi-device mirror windows
PANTUL_FIXTURE="apps/desktop/fixtures/synthetic-640x360.scrcpy:apps/desktop/fixtures/synthetic-640x360.scrcpy" cargo run -p pantul
```

## Architecture

Pantul enforces a strict one-way dependency graph across 8 workspace crates and the desktop binary:

```text
apps/desktop (pantul) ──▶ pantul-core ──▶ (no internal dependencies)
      │                        ▲
      ├──▶ pantul-android ─────┤
      ├──▶ pantul-ios ─────────┤ (device transports & session implementations)
      ├──▶ pantul-airplay ─────┤
      ├──▶ pantul-clip ────────┤
      ├──▶ pantul-rec ────────▶ pantul-video
      ├──▶ pantul-video ───────┘ (VideoToolbox / Media Foundation + NSView / D3D11)
      └──▶ pantul-audio          (portable jitter buffer + cpal sink)
```

- **Strict Platform Isolation**: All OS-specific graphics and media APIs (`AppKit`, `VideoToolbox`, `Win32`, `Direct3D 11`, `Media Foundation`) live exclusively inside `crates/video` and `crates/audio` behind platform-neutral traits (`VideoDecoder`, `VideoView`, `AudioSink`).
- **Non-Blocking UI Thread**: The Slint/winit UI thread never performs device I/O, video decoding, PNG encoding, or audio streaming.

### Deep-Dive Documentation

- [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md) — **Start here for contributors**: codebase navigation map, step-by-step recipes, debugging playbook, and open contribution ideas
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Crate boundaries, core traits, data flow, and threading rules
- [`docs/CONNECTING.md`](docs/CONNECTING.md) — Zero-config Android USB/Wi-Fi state machine and iOS discovery
- [`docs/FEATURES.md`](docs/FEATURES.md) — MP4 remux recording, screenshots, and per-OEM Android clipboard notes
- [`docs/AUTOSHOT.md`](docs/AUTOSHOT.md) — Screen-change detection, animation settle guard, and `FrameTap` design
- [`docs/MULTI_DEVICE.md`](docs/MULTI_DEVICE.md) — Multi-session routing and automatic side-by-side window placement
- [`docs/IOS.md`](docs/IOS.md) — iOS 17–27 CoreDevice tunnel, RSD, DDI mounting, and media negotiation notes
- [`docs/AIRPLAY.md`](docs/AIRPLAY.md) — AirPlay receiver pipeline and capability gating
- [`docs/PREFERENCES.md`](docs/PREFERENCES.md) — Native OS menu bar and capture directory validation
- [`docs/UPDATES.md`](docs/UPDATES.md) — Opt-in release feed checker and SHA-256 verification
- [`docs/THIRD_PARTY.md`](docs/THIRD_PARTY.md) — Pinned versions, SHA-256 digests, and third-party licenses

## Privacy & Security

- **100% Local**: All video, audio, input, and clipboard traffic stays strictly between your desktop and your device over USB or your local network.
- **Zero Telemetry**: No analytics, crash reporters, accounts, or background network calls (the release checker runs only when explicitly opted in via `PANTUL_UPDATE_FEED`).
- **Verified Downloads**: Every external runtime artifact (`adb` platform-tools, `scrcpy-server`, and release assets) is checked against a pinned SHA-256 digest before extraction or execution.

See [`SECURITY.md`](SECURITY.md) for the full trust model and vulnerability reporting instructions.

## Contributing

Contributions, bug reports, and real-hardware test results (especially across Windows GPUs, Android OEM ROMs, and iOS versions) are very welcome!

- Read [`CONTRIBUTING.md`](CONTRIBUTING.md) for workflow and PR requirements.
- Explore [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md) for a _"Where Do I Edit?"_ codebase map, hardware-free fixture testing, debugging guides, and **Good First Contribution** ideas.
- Please follow our [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).

## Inspiration & Acknowledgements

Pantul builds on the open-source ecosystem and draws inspiration from great projects in the mobile-mirroring space:

- **[Genymobile/scrcpy](https://github.com/Genymobile/scrcpy)** (Apache-2.0) — Unmodified `scrcpy-server` and inspiration for zero-install Android mirroring & lossless capture
- **[jkcoxson/idevice](https://github.com/jkcoxson/idevice)** (MIT) — Pure-Rust Apple `usbmuxd`, CoreDevice tunnel, DDI, and RSD services
- **[rust-airplay](https://crates.io/crates/rust-airplay)** (GPL-3.0-or-later) — AirPlay mirroring receiver protocol
- **[zenvyzenshiro/zenlink](https://github.com/zenvyzenshiro/zenlink)** (GPL-3.0) — Inspiration for multi-transport desktop mirroring and Windows Media Foundation / Direct3D 11 stage design
- **[Derrors/iphone-control](https://github.com/Derrors/iphone-control)** (MIT) — Inspiration for iOS 27+ CoreDevice display-stream negotiation and RTCP feedback

## License

Licensed under the **GNU General Public License v3.0 only** (`GPL-3.0-only`). See [`LICENSE`](LICENSE) and [`docs/THIRD_PARTY.md`](docs/THIRD_PARTY.md) for full details.
