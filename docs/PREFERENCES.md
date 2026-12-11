# Menu bar, Launcher Inspector, and Preferences

## Native Menu Bar + In-Window Quick Actions

Pantul exposes core actions in both the native OS menu bar (`muda`) and directly inside the Launcher header so they remain one click away on every desktop environment:

| Item | Shortcut / Trigger | What it does |
|---|---|---|
| Preferences | `Cmd/Ctrl + ,` or Header Gear / Footer button | Opens the 4-tab Preferences window |
| Open folder | Menu bar or Header Folder / Summary chip | Opens the capture folder in the file manager (or jumps to the Capture tab if unset) |
| Refresh | Menu bar or Footer button | Reloads the active platform's device list immediately |
| AirPlay | Menu bar or iOS tab pill | Starts the AirPlay receiver under the configured receiver name |
| + Wi-Fi IP / Pair + PIN | Android tab pill | Opens the collapsible wireless drawer for direct `IP:Port` connect, manual Android 11+ `IP:Port` + 6-digit PIN pairing, and saved endpoint management (`×` remove & disconnect) |
| Options | Platform bar pill | Toggles the inline Quick Options drawer (Stream Presets + `Audio`, `Screen Off`, `Stay Awake`, `Touches`, `Read-Only` toggles) |
| Diagnostics | Header button | Toggles the System & Network Diagnostics drawer (ADB runtime, Host LAN IP with one-click copy, `usbmuxd` & Xcode Cryptex1 DDI status, and `Check Updates`) |
| Quit Pantul | Menu bar / Tray | Exits the application |

## Dual-Mode Launcher (`Simple` & `Advanced`) & Control Rail

- **One-Click Mode Switcher (`Simple` vs `Advanced`)**:
  - **Simple Mode (`"simple"`, default)**: Keeps the launcher compact (~490 px) and free of technical jargon for everyday users — showing clean platform tabs, friendly device cards (`Android 16 · Batt 27% · Wi-Fi Ready`), automatic USB → Wi-Fi background pairing, AirPlay, and a primary `Connect` button.
  - **Advanced Mode (`"advanced"`)**: Unlocks the full 600 px workbench — Summary Strip, Quick Options Drawer, System Diagnostics Drawer, manual `IP:Port` + PIN pairing, Search/Filter bar, 2×2 Device Inspector (`ABI`, `DPI`, `SDK`, `transport_id`, `IP`), Nickname editor, and multi-device controls.
- **Summary Strip & Active Sessions Pill**: Displays active session count (clickable to focus open mirror windows), live ADB / `usbmuxd` daemon status, active stream profile (`1080p · 8M · 60fps · H.264 · Audio` plus active `Read-Only` / `Screen Off` tags), and capture folder status. Clicking a summary chip opens the corresponding Preferences tab.
- **Quick Options Drawer**: One-click stream presets (`Eco 720p`, `Balanced 1080p`, `Sharp 1440p`, `Native`, or `Custom`) and quick device behavior toggles synchronized live with `settings.json` and Preferences.
- **Multi-Device Controls & Instant Search**: Shows a `● Live` badge on actively mirrored devices, context-aware `Focus` / `Stop` controls per device, `Connect All` / `Stop All` footer actions when multiple devices or sessions are present, and an instant filter bar when 4+ devices are attached.
- **Two-Line Device Cards, Nicknames & Quick Actions**: Shows custom per-device nickname (`device_nicknames`), manufacturer/model, CPU ABI, transport badge (`USB`, `Wi-Fi · IP:Port`, `Wi-Fi TLS`, `Emulator`), Android/iOS version, screen resolution + DPI, battery `%` + charging `⚡`, `wlan0` LAN IP, Xcode Cryptex1 DDI status, capability badges (`Video`, `Audio`, `Input`, `MP4 Rec`, `Clipboard`, `Auto-Shot`), and one-click actions (`Nickname`, `USB → Wi-Fi`, `Quick Shot`, `Copy ID`, `Copy IP`).
- **Floating Control Rail**: Supports an optional live telemetry header (device name, live stream dimensions, codec, `● REC` / `● AUTO` state), audio mute/unmute toggle, Android notification shade pull-down, and an optional compact icon-only mode.

## 4-Tab Preferences (`settings.json`)

All settings are persisted to `settings.json` in the user's local data directory (`pantul_core::settings`) and backward-compatible via `#[serde(default)]`:

1. **General (`Umum`)**
   - **Launcher Interface Mode**: `Simple (Easy)` (`"simple"`) or `Advanced (Full)` (`"advanced"`), synchronized live with the header mode pill.
   - **Interface Language**: `English` (`en`) and `Bahasa Indonesia` (`id`), applied live across all open windows and the native menu bar without restarting.
   - **Color Theme**: `Obsidian Dark`, `Midnight Slate`, and `Crisp Light`, driven by the global `Theme` palette (`apps/desktop/ui/app.slint`) aligned with `BRAND.md`.
   - **Default Launcher Tab**: `Android`, `iPhone / iPad`, or `Remember Last` (`default_platform`, `last_platform`).
   - **Default Mirror Window Size**: `Compact (560 px)`, `Balanced (720 px)`, `Large (900 px)`, or `Fit Monitor`.
   - **Window, Rail & Startup Toggles**: `Keep mirror windows always on top`, `Hide launcher when mirroring starts`, `Show live telemetry on control rail`, `Compact control rail (icons only)`, and `Check for updates automatically on startup`.

2. **Stream (`Stream`)**
   - **Maximum Video Resolution**: `720p`, `1080p` (default), `1440p`, or `Native`.
   - **Video Bitrate**: `4 Mbps`, `8 Mbps` (default), `16 Mbps`, or `24 Mbps`.
   - **Frame Rate Limit**: `30 fps`, `60 fps` (default), `90 fps`, `120 fps`, or `Max`.
   - **Android Video Codec**: `H.264` (default, supports lossless MP4 remux recording) or `H.265 (HEVC)`.
   - **Audio**: `Forward device audio` and `Start sessions muted`.
   - **Android Device Behavior (`scrcpy`)**: `Keep device awake while plugged in` (`stay_awake`), `Turn physical device screen off on mirror` (`turn_screen_off` via `TYPE_SET_DISPLAY_POWER`), `Show physical touch indicators on device` (`show_touches`), `View-only mode (disable touch & keyboard input)` (`read_only` / `control=false`), and `Lock / turn off device screen when closing mirror` (`power_off_on_close`).
   - **AirPlay Receiver Name**: Custom name advertised in iPhone Control Center → Screen Mirroring.

3. **Capture (`Tangkapan`)**
   - **Capture & Recording Folder**: Validated to be absolute, creatable, and writable via a probe file before saving.
   - **Auto-Screenshot Tuning**: Sensitivity (`High`, `Balanced`, `Low`), minimum cooldown (`0.5 s` – `5.0 s`), animation settle wait (`250 ms` – `800 ms`), and `Start Auto-Shot automatically on connect`.

4. **Connection (`Koneksi`)**
   - **Wireless & Clipboard**: `Auto-reconnect & switch USB to Wi-Fi` (proactively arms Android USB devices onto Wi-Fi `:5555` / mDNS TLS without disrupting active mirrors, and automatically enables iOS `EnableWifiConnections` & `EnableWifiDebugging` over a trusted USB Lockdown TLS session), `Sync device clipboard to desktop automatically`, and `Paste immediately when pushing clipboard`.
   - **Saved Wi-Fi & App Data**: Displays remembered wireless endpoints (`remembered-devices.json`) with a one-click clear button, plus direct access to the application data & logs directory.
   - **Reset Defaults**: Restores default preferences while preserving the chosen capture folder.
