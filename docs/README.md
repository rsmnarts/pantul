# Pantul Documentation

Technical design notes, protocol references, and contributor guides for **Pantul**.

## Start Here (Contributors)

- [**Developer & Contributor Guide (`DEVELOPMENT.md`)**](DEVELOPMENT.md) — 5-minute local setup, synthetic fixture testing without a phone, *"Where Do I Edit?"* codebase map, debugging playbook, and open contribution ideas.
- [**Architecture (`ARCHITECTURE.md`)**](ARCHITECTURE.md) — One-way crate dependency graph, core traits (`Session`, `VideoDecoder`, `VideoView`, `AudioSink`), data flow, and threading rules.

## Features & Desktop UX

- [**Connecting a Phone (`CONNECTING.md`)**](CONNECTING.md) — Zero-config Android USB/Wi-Fi state machine, remembered endpoints, 6-digit pairing, and iOS discovery.
- [**Recording, Screenshots & Clipboard (`FEATURES.md`)**](FEATURES.md) — Lossless H.264 MP4 remuxing, instant PNG snapshots, two-way clipboard sync, and per-OEM Android notes.
- [**Smart Auto-Screenshots (`AUTOSHOT.md`)**](AUTOSHOT.md) — `FrameTap` zero-redecode capture, luminance signature diffing, and animation settle guard.
- [**Multiple Devices at Once (`MULTI_DEVICE.md`)**](MULTI_DEVICE.md) — Concurrent Android + iOS session routing and automatic side-by-side window layout.
- [**Menu Bar & Preferences (`PREFERENCES.md`)**](PREFERENCES.md) — Native OS menu bar integration (`muda`) and capture folder validation.
- [**Update Checks & Packaging (`UPDATES.md`)**](UPDATES.md) — Opt-in GitHub release feed checker and SHA-256 verification.
- [**Brand & Logo Guidelines (`BRAND.md`)**](BRAND.md) — Official *Kaca Bias* logo masters, colour specifications, clear-space rules, and web/app icon usage.

## Transport & Legal References

- [**iOS CoreDevice Notes (`IOS.md`)**](IOS.md) — `usbmuxd`, CoreDevice L3 tunnel, RSD, Xcode DDI mounting, iOS 27+ HEVC streaming, and USB/Indigo HID control.
- [**AirPlay Receiver Notes (`AIRPLAY.md`)**](AIRPLAY.md) — Developer-Mode-free iOS mirroring via `rust-airplay` and per-source capability gating.
- [**Third-Party Notices & Inspiration (`THIRD_PARTY.md`)**](THIRD_PARTY.md) — Pinned `adb` & `scrcpy-server` SHA-256 checksums, protocol crates, licenses, and project inspiration.
