# Third-Party Notices & Inspiration

Everything **Pantul** runs on is local. External runtime binaries used for Android sessions are downloaded on first use and verified against pinned SHA-256 digests before extraction or execution.

---

## Runtime Components (Downloaded on First Android Use)

### 1. Android SDK Platform-Tools (`adb`)

- **What**: Google's official Android SDK Platform-Tools (`adb` and its companion files), extracted **unmodified**. Pantul spawns this `adb` binary only when no compatible ADB server is already running on the machine, and never terminates an external ADB server.
- **Pinned Version**: `37.0.1` (`crates/android/src/adb.rs`)
  - **Windows** (`platform-tools_r37.0.1-win.zip`, 8,044,989 bytes):
    `45f4d63113e895ebde0c90f194099a4676b6ac653bd28d54314a9e022bbc1a99`
  - **macOS** (`platform-tools_r37.0.1-darwin.zip`, 16,110,554 bytes):
    `ee39ad5967e95c2a07f04dbcbde96b1a0c916ba376096db5d2f498b7727a5d1d`
- **Verification**: The archive's SHA-256 digest is verified before any entry is extracted.
- **License**: Distributed under the Android SDK License Agreement; `adb` itself is AOSP open-source software (**Apache-2.0**, with `NOTICE.txt` preserved alongside the extracted binary) invoked as a separate child process.

### 2. `scrcpy-server`

- **What**: The **unmodified** `scrcpy-server` JAR from the official [Genymobile/scrcpy](https://github.com/Genymobile/scrcpy) release, pushed temporarily to `/data/local/tmp/pantul-scrcpy-server.jar` during an active session and started via `app_process`.
- **Pinned Version**: `5.0.1` (`crates/android/src/scrcpy.rs`)
  - **Source**: `https://github.com/Genymobile/scrcpy/releases/download/v5.0.1/scrcpy-server-v5.0.1` (733,930 bytes)
  - **SHA-256**: `764eb6f79811d5211fe9df341120882ba9994c7a61b897d7bf3fb662e53bc536`
- **Verification**: Verified against the pinned SHA-256 on download and re-verified before every push to a device.
- **License**: **Apache-2.0** — Copyright (C) 2018 Genymobile, Copyright (C) 2018–2026 Romain Vimont (compatible with GPL-3.0).

---

## Bundled UI Typography (`assets/fonts/`)

- **[Inter](https://github.com/rsms/inter)** (`Regular`, `Medium`, `SemiBold`, `Bold` — **SIL Open Font License 1.1**) — Copyright (c) The Inter Project Authors (Rasmus Andersson). Embedded into the Slint desktop UI for consistent cross-platform kerning and optical legibility at small UI sizes.
- **[Fira Code](https://github.com/tonsky/FiraCode)** (`Regular`, `Medium` — **SIL Open Font License 1.1**) — Copyright (c) The Fira Code Project Authors (Nikita Prokopov). Embedded for device serials, UDIDs, version badges, and `IP:Port` network endpoints.

---

## Core Protocol Libraries

- **[`idevice`](https://github.com/jkcoxson/idevice)** (`=0.1.68`, **MIT**) — Pure-Rust Apple `usbmuxd`, lockdown, CoreDevice L3 tunnel (`CDTunnel`), RSD service discovery, Cryptex1 Developer Disk Image mounting, pasteboard, screenshot, and display/HID service clients.
- **[`rust-airplay`](https://crates.io/crates/rust-airplay)** (`0.3.2`, **GPL-3.0-or-later**) — AirPlay 1/2 receiver protocol (mDNS advertisement, RTSP control, FairPlay/SRP pairing, RTP decryption, and Annex B video framing).

---

## Inspiration & Attribution

Pantul was built with inspiration and technical insights from several open-source projects in the mobile-mirroring ecosystem:

- **[Genymobile/scrcpy](https://github.com/Genymobile/scrcpy)** (**Apache-2.0**) — Inspiration for zero-install Android mirroring, wire framing (`doc/develop.md`), and lossless bitstream capture.
- **[zenvyzenshiro/zenlink](https://github.com/zenvyzenshiro/zenlink)** (**GPL-3.0**) — Inspiration for desktop multi-transport mirroring architecture and Windows Media Foundation (`MFT`) / Direct3D 11 swapchain stage design (portions of `crates/video/src/platform/windows` adapted under GPL-3.0).
- **[Derrors/iphone-control](https://github.com/Derrors/iphone-control)** (**MIT**) — Inspiration and protocol reference for iOS 27+ CoreDevice display-stream negotiation and RTCP feedback cadence.
