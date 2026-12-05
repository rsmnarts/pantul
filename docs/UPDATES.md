# Update Checks and Release Packaging

## 1. Automated GitHub Releases (`.github/workflows/release.yml`)

Pushing a version tag matching `v*.*.*` (or triggering the **Release** workflow manually via `workflow_dispatch`) builds, packages, checksums, and uploads release artifacts automatically:

```sh
# 1. Ensure [workspace.package] version in Cargo.toml matches the new tag
# 2. Add a ## [X.Y.Z] section to CHANGELOG.md (automatically used as release notes)
git tag v0.1.0
git push origin v0.1.0
```

What the workflow produces and attaches to the GitHub Release:

| Platform | Published Asset | Notes |
|---|---|---|
| macOS Apple Silicon (`aarch64`) | `pantul-aarch64-apple-darwin.dmg` | `Pantul.app` bundle (`pantul.icns`, `Info.plist`, ad-hoc signed) + `/Applications` link |
| macOS Intel (`x86_64`) | `pantul-x86_64-apple-darwin.dmg` | Cross-compiled `Pantul.app` bundle (`MACOSX_DEPLOYMENT_TARGET=11.0`) + `/Applications` link |
| Windows x64 (`MSVC`) | `pantul-x86_64-pc-windows-msvc.msi` | WiX installer (`Program Files\Pantul`, Start Menu shortcut, embedded `pantul.ico`) |
| Windows x64 (Portable) | `pantul-x86_64-pc-windows-msvc.zip` | Standalone `pantul.exe` + `LICENSE` + `README.md` |
| Checksums | `SHA256SUMS.txt` | SHA-256 digests of every release archive (GitHub also publishes `digest: "sha256:..."` per asset in the Releases API) |

> **Note on OS Gatekeeper / SmartScreen**: macOS `.app` bundles are ad-hoc signed (`codesign --sign -`) rather than Apple Developer ID notarized, and Windows binaries are unsigned. On first launch without paid certificates, macOS users may need *Right-click → Open* (or `xattr -cr /Applications/Pantul.app`).

---

## 2. In-App Update Verification (`pantul_core::update`)

`pantul_core::update` answers *"is there a newer build, and is the file I would download the exact one published?"*:

| Step | Function |
|---|---|
| Read the release feed | `check(url, current_version)` |
| Compare versions numerically | `is_newer("0.10.0", "0.9.0") == true` |
| Pick this platform's asset | `platform_asset()` |
| Verify the download | `verify(bytes, expected_sha256)` |

Design choices that matter:

- **A release without a SHA-256 is refused, not downloaded.** An unverifiable artifact is worse than no update.
- **Version comparison is numeric.** String comparison would call `0.10.0` older than `0.9.0`, and `.github/workflows/release.yml` enforces that the pushed git tag matches `Cargo.toml`'s `version`.
- **The check never blocks or breaks the app.** It is opt-in via `PANTUL_UPDATE_FEED`, runs on its own thread, and any failure is a log line.
- **The expected digest comes from the feed's `digest` (`sha256:...`) field**, which GitHub populates automatically for every uploaded release asset.

## 3. What Is Not Implemented Yet

- **In-place self-update**: Downloading, mounting/installing `.dmg` or `.msi`, and restarting the running binary is left to the user rather than performed silently in the background.
- **Paid certificate signing & notarization**: Apple Developer ID notarization and Windows Authenticode EV signing can be layered onto `.github/workflows/release.yml` once signing secrets are configured.
- **Linux release archive (`pantul-linux.tar.gz`)**: Reserved in `platform_asset()` for when a Linux `pantul-video` backend is implemented.
