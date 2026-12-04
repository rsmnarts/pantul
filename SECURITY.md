# Security Policy

## Supported Versions

Pantul is currently in `0.1.x` active development. Security fixes are applied to the latest `main` branch and the newest `0.1.x` release:

| Version | Supported |
|---|---|
| `0.1.x` / `main` | ✅ Yes |
| `< 0.1.0` | ❌ No |

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues.**

Instead, please use [**GitHub Private Vulnerability Reporting**](https://github.com/rsmnarts/pantul/security/advisories/new) on this repository to submit a confidential report.

Include as much of the following information as possible:

- Affected crate(s), file path(s), and operating system (macOS / Windows).
- Step-by-step reproduction instructions or a minimal proof-of-concept.
- Impact assessment (e.g., arbitrary file write, checksum bypass, unauthorized LAN access, command injection).

You can expect an initial acknowledgement within **72 hours** and status updates as a fix is prepared and verified.

## Security & Trust Model

Pantul interacts directly with mobile developer transports (`adb`, Apple `usbmuxd` / CoreDevice, and AirPlay). Understanding its security boundaries helps distinguish vulnerabilities from expected transport behavior:

### 1. Local-Only Operation & Zero Telemetry

- Pantul never routes screen frames, audio, input events, or clipboard data through external servers.
- Pantul makes **no network requests on startup** unless `PANTUL_UPDATE_FEED` is explicitly set by the user, or when downloading `adb` / `scrcpy-server` on first Android use.

### 2. Verified Runtime Downloads & Extraction Safety

- On first Android use (when no `adb` server is already running), Pantul downloads Google's official `platform-tools` archive over HTTPS and verifies its **pinned SHA-256 digest** (`crates/android/src/adb.rs`) before extracting any file. Zip extraction rejects path-traversal entries (`..` / absolute paths).
- `scrcpy-server` is downloaded from the official Genymobile GitHub release, verified against a **pinned SHA-256 digest** (`crates/android/src/scrcpy.rs`) on download, and **re-verified before every push** to `/data/local/tmp/pantul-scrcpy-server.jar`.
- Release update checks (`crates/core/src/update.rs`) refuse any release asset that lacks a published `sha256:` digest.

### 3. Device Authorization Boundaries

- **Android (`adb`)**: Pantul relies on Android's RSA key authorization prompt (*"Allow USB debugging?"*) or Android 11+ TLS 6-digit wireless pairing. Pantul never kills or hijacks a foreign `adb` server started by another tool.
- **iOS (`CoreDevice`)**: Requires the user to unlock the iPhone/iPad and tap *Trust This Computer* over USB first.
- **AirPlay Receiver**: When started by the user, the AirPlay receiver binds to the local network (`0.0.0.0` on an ephemeral port advertised via mDNS) so an iPhone or iPad on the same Wi-Fi LAN can cast its screen. Only run the AirPlay receiver on trusted local networks.

### 4. Sensitive Data & Logging

- Logs never record clipboard contents, wireless pairing codes, or QR pairing passwords. If you discover any code path that leaks sensitive user payloads into stdout/stderr or files, please report it as a security issue.
