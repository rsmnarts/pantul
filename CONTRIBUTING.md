# Contributing to Pantul

Thank you for your interest in contributing to **Pantul**! Whether you are fixing a bug, testing on physical Android/iOS devices or Windows hardware, or improving protocol support, this guide explains how the codebase is organized and what every pull request must pass.

## Design Philosophy

1. **Simple and honest first**: Write the minimum clear code needed to solve a real problem. Avoid speculative abstractions or dead configuration knobs. If a capability is not supported on a transport (for instance, input over receive-only AirPlay), hide or disable it cleanly and document the limitation honestly in `docs/`.
2. **Strict architectural boundaries**:
   - Dependency direction is strictly one-way:
     `apps/desktop → pantul-core ← {pantul-android, pantul-ios, pantul-airplay, pantul-clip}` and `pantul-rec → pantul-video`, plus `pantul-audio`.
   - `pantul-core` must **never** depend on any internal workspace crate.
   - OS-specific platform APIs (`AppKit`, `CAMetalLayer`, `VideoToolbox`, `Win32`, `Direct3D 11`, `Media Foundation`) are permitted **only** inside `crates/video` and `crates/audio`, behind platform-neutral traits (`VideoDecoder`, `VideoView`, `AudioSink`). Never call Win32 or AppKit from `core` or device crates.
3. **Never block the UI thread**: The Slint/winit UI thread handles rendering and user events only. Device discovery, TCP/USB I/O, video decoding, PNG encoding, MP4 remuxing, and audio playback must run on dedicated worker threads.
4. **Recording = remux, never re-encode**: `pantul-rec` writes the device's compressed H.264 bitstream directly into `.mp4` samples.
5. **Privacy-preserving logs**: Use the `log` crate with concise event prefixes (`adb:`, `ios:`, `video:`, `airplay:`). Never log private user payloads such as clipboard text, pairing codes, or Wi-Fi credentials. Never add telemetry.

## Workspace Layout

| Path | Crate | Responsibility |
|---|---|---|
| `apps/desktop` | `pantul` | Slint UI launcher, mirror windows, control rails, native menu bar, system tray |
| `crates/core` | `pantul-core` | Session traits, device registry, JSON settings, i18n (`en` + `id`), SHA-256 update check |
| `crates/android` | `pantul-android` | `adb` installer & smart-socket client, wireless pairing/auto-connect, `scrcpy` session & control |
| `crates/ios` | `pantul-ios` | `usbmuxd` discovery, CoreDevice tunnel, RSD, DDI mounting, HID input, pasteboard & screenshots |
| `crates/airplay` | `pantul-airplay` | AirPlay mirroring receiver seam bridging `rust-airplay` into `FrameSource` |
| `crates/video` | `pantul-video` | Annex B helpers, `FrameTap`, hardware decoders, and native GPU video stages (macOS & Windows) |
| `crates/audio` | `pantul-audio` | Portable lock-shared PCM jitter buffer and `cpal` audio output sink |
| `crates/rec` | `pantul-rec` | Lossless MP4 bitstream remuxer, PNG screenshot writer, and screen-change `autoshot` worker |
| `crates/clip` | `pantul-clip` | Desktop clipboard (`arboard`) and two-way device sync |

Read [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the trait and threading design, and [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md) for a task-by-task *"Where Do I Edit?"* navigation map, step-by-step recipes, debugging playbooks, and **Good First Contribution** ideas.

## Local Development

### Prerequisites

- Rust `stable` (pinned via [`rust-toolchain.toml`](rust-toolchain.toml)) with `rustfmt` and `clippy`.
- No external C/C++ SDKs are required to build or run tests.

### Testing Without Physical Devices

You do not need an Android phone or iPhone plugged in to verify video decoding, audio pacing, `FrameTap` screenshots, or multi-device window routing:

```sh
# Play the committed synthetic scrcpy stream through the real hardware decoder & stage
PANTUL_FIXTURE=apps/desktop/fixtures/synthetic-640x360.scrcpy cargo run -p pantul

# Open two independent mirror windows side by side
PANTUL_FIXTURE="apps/desktop/fixtures/synthetic-640x360.scrcpy:apps/desktop/fixtures/synthetic-640x360.scrcpy" cargo run -p pantul

# Run with debug logging
RUST_LOG=debug cargo run -p pantul
```

If you modify platform-gated code on macOS, you can also cross-check the Windows compilation path (after `rustup target add x86_64-pc-windows-msvc` if you have the Windows SDK/xwin, or rely on GitHub Actions CI which builds on both `macos-latest` and `windows-latest`).

## Quality Gate (Required Before Submitting a PR)

Every pull request is checked by CI on both **macOS** and **Windows** using these exact three commands. Run them locally before opening or updating your PR:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Pull Request Guidelines

- Keep pull requests focused on one logical change.
- Write code comments, documentation, and commit messages in **English**. User-facing UI strings in `crates/core/src/i18n.rs` must provide both **English (`en`)** and **Indonesian (`id`)** translations.
- Include unit or fixture tests for protocol parsing, state machines, and regressions.
- State clearly in your PR description what was **verified on real hardware**, what was **verified via synthetic fixtures/unit tests**, and what was **compile-checked only**.
- Fragile rapidly-evolving upstream crates (such as `idevice`) are pinned with `=x.y.z` on purpose; document the reason in `Cargo.toml` and `docs/THIRD_PARTY.md` if bumping them.

## License Compatibility

Pantul is distributed under **GPL-3.0-only** ([`LICENSE`](LICENSE)). By contributing to this repository, you agree that your contributions will be licensed under `GPL-3.0-only`. Any new third-party Rust dependency or bundled runtime component must have a GPL-3.0-compatible license and be documented in [`docs/THIRD_PARTY.md`](docs/THIRD_PARTY.md) if fetched at runtime.
