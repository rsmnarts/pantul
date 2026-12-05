# Developer & Contributor Guide

Welcome! This guide is designed to help you get productive in **Pantul** in minutes — even if you do not have an Android phone, an iPhone, or a second OS handy.

---

## 1. Quick Setup (5 Minutes)

### Requirements

- **Rust `stable`** via [rustup](https://rustup.rs/) (automatically selected by [`rust-toolchain.toml`](../rust-toolchain.toml), with `rustfmt` and `clippy`).
- **macOS**: Xcode Command Line Tools (`xcode-select --install`).
- **Windows**: Visual Studio C++ Build Tools (for the `x86_64-pc-windows-msvc` linker and Windows SDK headers).
- **No external C libraries needed**: Cryptography, ADB sockets, MP4 muxing, PNG encoding, and UI rendering all compile straight from `Cargo.toml`.

### Build, Test & Smoke-Run (No Phone Needed!)

```sh
# 1. Run all unit & integration tests (190+ tests across 9 crates)
cargo test --workspace

# 2. Launch the desktop app
cargo run -p pantul

# 3. Play the built-in synthetic video + audio stream through the real GPU stage
PANTUL_FIXTURE=apps/desktop/fixtures/synthetic-640x360.scrcpy cargo run -p pantul

# 4. Test multi-device side-by-side layout with two concurrent mirror windows
PANTUL_FIXTURE="apps/desktop/fixtures/synthetic-640x360.scrcpy:apps/desktop/fixtures/synthetic-640x360.scrcpy" cargo run -p pantul
```

> **Tip:** Set `RUST_LOG=info` or `RUST_LOG=debug` to inspect transport, decoder, and UI state transitions in the terminal.

---

## 2. "Where Do I Edit?" — Codebase Map

Pantul splits responsibilities cleanly across 9 Cargo packages so you rarely have to read more than one or two crates for any task:

| If you want to work on... | Look here |
|---|---|
| **Launcher window, mirror window, or floating control rail UI** | `apps/desktop/ui/app.slint`, `apps/desktop/src/main.rs`, `apps/desktop/src/android.rs` |
| **Window sizing, fullscreen transitions, or 50:50 multi-device layout** | `apps/desktop/src/chrome.rs`, `apps/desktop/src/android.rs` |
| **Native OS menu bar or Preferences dialog** | `apps/desktop/src/menubar.rs`, `apps/desktop/src/prefs.rs`, `crates/core/src/settings.rs` |
| **UI translations (English / Indonesian / new language)** | `crates/core/src/i18n.rs`, `apps/desktop/src/main.rs` |
| **Android USB/Wi-Fi auto-connect or 6-digit wireless pairing** | `crates/android/src/connect.rs`, `crates/android/src/autoconnect.rs`, `crates/android/src/wireless.rs` |
| **Android `scrcpy` stream, touch, or keyboard mapping** | `crates/android/src/mirror.rs`, `crates/android/src/control.rs`, `crates/android/src/session.rs` |
| **iOS discovery, DDI mounting, CoreDevice video, or HID input** | `crates/ios/src/{discovery,ddi,session,live,stream,hid,pasteboard}.rs` |
| **AirPlay mirroring receiver** | `crates/airplay/src/lib.rs` |
| **macOS VideoToolbox decoder or Metal/`NSView` video stage** | `crates/video/src/platform/macos/{decode,stage}.rs` |
| **Windows Media Foundation decoder or Direct3D 11 video stage** | `crates/video/src/platform/windows/{mft,stage}.rs` |
| **Audio jitter buffer or `cpal` speaker output** | `crates/audio/src/{buffer,cpal_sink}.rs` |
| **MP4 remux recording, PNG screenshots, or smart Auto-Shot** | `crates/rec/src/{recorder,screenshot,autoshot}.rs`, `crates/video/src/tap.rs` |
| **Two-way desktop ⇄ phone clipboard** | `crates/clip/src/lib.rs` |

---

## 3. Architectural Guardrails

CI and code review enforce four invariants that keep Pantul fast, portable, and maintainable:

1. **One-Way Crate Graph**:
   - `pantul-core` depends on **zero** internal crates.
   - Device crates (`pantul-android`, `pantul-ios`, `pantul-airplay`) implement session/stream logic and emit compressed `EncodedFrame`s (`FrameSource`).
   - `apps/desktop` wires UI events to crate APIs.
2. **Platform Code Lives Only in `video` and `audio`**:
   - Never import `objc2`, `windows`, `AppKit`, `Win32`, `VideoToolbox`, or `Direct3D` in `core`, `android`, `ios`, `airplay`, `rec`, or `clip`. Put OS APIs behind `VideoDecoder`, `VideoView`, or `AudioSink`.
3. **Never Block the UI Thread**:
   - Slint/winit runs on the main thread. Any TCP socket, USB/tunnel handshake, file probe, video decode, or PNG encode belongs on a worker thread, reporting back via channels or `slint::invoke_from_event_loop`.
4. **Honest Capability Gating**:
   - Rail buttons are controlled by capability flags per session source (`android`, `ios`, `airplay`). Never show a button that silently does nothing on a given transport.

---

## 4. Common Contribution Recipes

### Recipe A: Add a New UI Translation Language

1. Add a variant to `Lang` in `crates/core/src/i18n.rs` (e.g., `Lang::Ja`) and map its BCP-47 prefix in `Lang::from_tag`.
2. Add a translation match arm in `t(lang, key)` covering every `Key` variant — the Rust compiler's exhaustiveness check guarantees no missing strings!
3. Add a unit test in `crates/core/src/i18n.rs` asserting non-empty strings for all keys.

### Recipe B: Add a Linux Video Backend (`VAAPI` / Wayland / X11)

1. Create `crates/video/src/platform/linux/` with implementations of:
   - `VideoDecoder` (`crates/video/src/decoder.rs`) — Annex B H.264/HEVC in, decoded `Frame`s out.
   - `VideoView` (`crates/video/src/view.rs`) — attaches to `raw_window_handle`, renders frames, publishes presented frames into `FrameTap`, and emits normalized `0.0..=1.0` `PointerEvent`s + `KeyEvent`s.
2. Wire `#[cfg(target_os = "linux")]` in `crates/video/src/platform/mod.rs`.
3. Verify using `PANTUL_FIXTURE=apps/desktop/fixtures/synthetic-640x360.scrcpy cargo run -p pantul`.

### Recipe C: Regenerate or Extend Synthetic Test Fixtures

If `ffmpeg` and `python3` are installed, you can inspect or regenerate the committed synthetic `scrcpy` fixture:

```sh
./apps/desktop/fixtures/make-fixture.sh
```

---

## 5. Debugging Playbook

### Debugging Android (`adb` & `scrcpy`)

- **Check which `adb` server is active**: Pantul checks `127.0.0.1:5037` (or `ANDROID_ADB_SERVER_PORT`). If another `adb` version is running, Pantul reports `ServerStatus::Mismatch` rather than killing your existing server.
- **Inspect downloaded runtime files**:
  - macOS: `~/Library/Application Support/pantul/`
  - Windows: `%LOCALAPPDATA%\pantul\`
- **Wireless auto-connect issues**: Check `remembered-devices.json` in the data directory. Dead endpoints time out after 4 seconds on a background worker and are pruned automatically.
- **Samsung / OEM clipboard quirks**: Android 10+ restricts background clipboard reads; see [`FEATURES.md`](FEATURES.md) for per-vendor behavior before assuming a socket bug.

### Debugging iOS (`usbmuxd`, CoreDevice & AirPlay)

- **Run standalone CLI probes** in `crates/ios/examples/`:
  ```sh
  # Probe lockdown & CoreDevice services for a connected UDID
  cargo run -p pantul-ios --example ios_probe -- <UDID>

  # Measure live PNG screenshot capture over CoreDevice
  cargo run -p pantul-ios --example shot -- <UDID>
  ```
- **Remember the Single-Tunnel Rule**: Do not run `ios_probe` or `shot` *at the same time* as an active Pantul iOS mirror session — opening a second `CoreDeviceProxy` closes the first tunnel (see [`IOS.md`](IOS.md)).
- **AirPlay discovery check on macOS**: Run `dns-sd -B _airplay._tcp` while the AirPlay receiver window is open to confirm `"Pantul"` is advertised on your LAN.

---

## 6. High-Impact Areas Open for Contributors

Looking for a great place to jump in? Here are well-scoped contributions that make an immediate difference:

- **Windows Hardware Verification & DXVA Zero-Copy**: Test Android, iOS, and AirPlay workflows on real Windows 10/11 GPUs (Intel, AMD, NVIDIA) and upgrade `crates/video/src/platform/windows/mft.rs` from CPU `yuvutils` conversion to hardware D3D11 texture sharing.
- **HEVC MP4 Remuxing (`pantul-rec`)**: Add `hvcC` configuration box writing in `crates/rec/src/recorder.rs` so HEVC streams (including iOS 27+) can be recorded losslessly alongside H.264.
- **AirPlay Audio (`pantul-airplay`)**: Implement `rust_airplay::render::AudioStream` (AAC-ELD decode → `pantul-audio` jitter buffer) so AirPlay sessions play sound on the desktop.
- **iOS CoreDevice Audio & RemotePairing (`pantul-ios`)**: Decode incoming CoreDevice audio RTP packets into `pantul-audio`, and support Apple's `tunneld` / RemotePairing discovery path.
- **Preferences UI for Language & Shortcuts**: Expose the existing `settings.lang` (`en` / `id`) toggle in the Preferences dialog and add customizable keyboard shortcuts.
- **Linux Desktop Backend (`pantul-video`)**: Implement `VideoDecoder` and `VideoView` for Linux so Linux joins macOS and Windows as a first-class target.
- **Code Signing & Self-Update Apply**: Layer optional Apple Developer ID notarization and Windows Authenticode signing onto `.github/workflows/release.yml`, and wire a user-confirmed download/open flow onto `pantul_core::update` (see [`UPDATES.md`](UPDATES.md)).

---

## 7. Pre-PR Checklist

Before opening a pull request, run the exact quality gate enforced by CI:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
