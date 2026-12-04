# Update checks and packaging

## What is implemented

`pantul_core::update` answers "is there a newer build, and is the file I would
download the one that was published?".

| Step | Function |
|---|---|
| Read the release feed | `check(url, current_version)` |
| Compare versions numerically | `is_newer("0.10.0", "0.9.0") == true` |
| Pick this platform's asset | `platform_asset()` |
| Verify the download | `verify(bytes, expected_sha256)` |

Design choices that matter:

- **A release without a SHA-256 is refused, not downloaded.** An unverifiable
  artifact is worse than no update.
- **Version comparison is numeric.** String comparison would call `0.10.0`
  older than `0.9.0`.
- **The check never blocks or breaks the app.** It is opt-in via
  `PANTUL_UPDATE_FEED`, runs on its own thread, and any failure is a log line.
- **The expected digest comes from the feed's `sha256:` field**, which is what
  GitHub fills in for an uploaded asset.

Verified against a local HTTP feed (parsed end to end) and against the real
GitHub API (a 404 is reported, not a crash).

## What is not implemented

- **Applying an update.** Downloading, replacing the running binary and
  restarting is platform-specific work (a `.dmg` mount on macOS, an MSI on
  Windows) and is not written.
- **Packaging.** No `.dmg`, no MSI, no codesign, no notarization. Those need an
  Apple Developer ID and a Windows machine, neither of which is available here.
- **Release assets.** The repository publishes no releases yet, so
  `platform_asset()` names are a convention rather than something served today.

## Asset names

| Platform | Asset |
|---|---|
| macOS arm64 | `pantul-aarch64-apple-darwin.dmg` |
| macOS x86_64 | `pantul-x86_64-apple-darwin.dmg` |
| Windows x86_64 | `pantul-x86_64-pc-windows-msvc.msi` |
| Linux | `pantul-linux.tar.gz` |
