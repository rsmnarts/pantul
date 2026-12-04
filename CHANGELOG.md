# Changelog

All notable changes to **Pantul** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-05

Initial open-source release of **Pantul**.

### Added

- **Desktop App (`pantul`)**:
  - Native Slint dark UI with Android & iPhone device tabs, native OS menu bar (`muda`), preferences window, and system tray icon.
  - Multi-device mirroring: run multiple Android and/or iOS sessions simultaneously, each in an isolated window + control rail with automatic side-by-side placement.
  - Bilingual UI support (`en` English and `id` Bahasa Indonesia).
  - Synthetic `scrcpy` fixture playback (`PANTUL_FIXTURE`) for hardware-free testing of decode, stage rendering, audio, and multi-window layout.
- **Android (`pantul-android`)**:
  - Automatic first-run download and SHA-256 verification of Google's `platform-tools` (`adb`) and Genymobile's `scrcpy-server` v5.0.1.
  - Pure-Rust ADB smart-socket client, automatic USB-to-Wi-Fi handoff, remembered wireless endpoints with dead-address pruning, and in-app Android 11+ 6-digit wireless pairing.
  - Full `scrcpy` video/audio streaming and input control (touch, gestures, keyboard, scroll, rotation, volume, power, Back/Home/Recents).
- **iOS (`pantul-ios` & `pantul-airplay`)**:
  - `usbmuxd` USB & Wi-Fi device discovery and lockdown metadata lookup.
  - AirPlay mirroring receiver (`rust-airplay`) advertising **Pantul** on `_airplay._tcp` for iPhone/iPad mirroring without Developer Mode.
  - CoreDevice L3 tunnel, RSD handshake, automatic Xcode Developer Disk Image (`Cryptex1`) mounting, RTP/HEVC depacketizer, CoreDevice media negotiation, and USB HID touch/keyboard/gesture controller.
  - Direct iOS PNG screenshots (`screencaptureservice`), thumbnail-diff auto-screenshots, and two-way text clipboard (`pasteboardservice`).
- **Video, Audio, Capture & Clipboard (`pantul-video`, `pantul-audio`, `pantul-rec`, `pantul-clip`)**:
  - macOS `VideoToolbox` H.264/HEVC hardware decoder and `CAMetalLayer` `NSView` stage.
  - Windows Media Foundation (`MFT`) decoder and Direct3D 11 child-`HWND` stage.
  - Low-latency `cpal` audio sink backed by a portable resynchronizing PCM jitter buffer.
  - Lossless MP4 bitstream remuxer (`mp4` crate, zero re-encoding), instant PNG screenshots via `FrameTap`, and animation-aware screen-change **Auto-shot**.
  - Two-way desktop ⇄ device text clipboard sync (`arboard`).
- **Core & CI (`pantul-core`)**:
  - Opt-in GitHub release update checker (`PANTUL_UPDATE_FEED`) with numeric version comparison and mandatory SHA-256 digest verification.
  - GitHub Actions CI matrix running `rustfmt`, `clippy -D warnings`, and `cargo test` on macOS and Windows.
