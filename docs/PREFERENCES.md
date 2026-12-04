# Menu bar and Preferences

## It was invisible for a while

The menu was built and "installed", and the log said so — yet nothing appeared.
Two things were wrong, and both were only found by asking the application
instead of trusting our own log:

1. **Installing before the event loop ran was undone.** The toolkit replaces the
   main menu during startup, so `NSApp.mainMenu` ended up holding a single
   "App" item. Fixed by installing again once the loop is running.
   Measured: `NSApp holds ["App"]` before, `["Pantul", "Device"]` after.
2. **One flat menu is not a menu bar.** All items sat in one submenu titled
   "App". It is now two, following the platform's habit: the application menu
   (Preferences, Quit) under the app name at the far left, and a "Device" menu
   (Open folder, Refresh, AirPlay).

The check itself is `menubar::installed_titles()`, which reads
`NSApp.mainMenu` back and logs the result. A log that says "installed 3 items"
only ever proved that an object was built.

## The menu bar is native

Not a row of buttons inside the window. On macOS it is the bar at the top of the
screen; on Windows it is the native menu inside the title bar, beside the close
button. Slint has no menu bar, so this drives the platform's own through `muda`
— the crate `tray-icon` already depends on, so nothing new is downloaded.

| Item | What it does |
|---|---|
| Preferences | Output folder, and the place future settings go |
| Open folder | Opens the capture folder in the file manager (greyed out until one is chosen) |
| Refresh | Reload the device list now |
| AirPlay | Start the receiver (added to the menu while the iPhone tab is active) |
| Quit Pantul | Standard quit item; macOS has no other way out |

Design notes that came out of building it:

- **`muda::Menu` is not `Send` and must be created on the main thread.** The menu
  is installed once at startup on the UI thread and kept for the process
  lifetime; menu *events* arrive on their own thread and are handed back to the
  UI thread with `slint::invoke_from_event_loop`.
- **"Open folder" is greyed out, never removed.** A menu that changes shape is
  harder to learn than one where an item is disabled.
- **Tests cannot build a `muda::Menu` off the main thread**, so the tests assert
  the id table instead of the native object.

## Preferences

Currently one setting, because it is the one that gates everything else:

- **Screenshot folder** — where recordings, manual screenshots and
  auto-screenshots are written.

Choosing a folder runs three checks before it is accepted:

1. the path is absolute (a relative path would land somewhere the user cannot
   find),
2. the directory can be created,
3. a probe file can actually be written into it — permissions can deny a
   directory that exists perfectly well.

Only then is it saved to `settings.json`. A failure is reported in the window
rather than silently ignored.

## Why capture needs a folder

There used to be a fallback to the app's data directory. That is invisible in a
file manager, so files effectively vanished. Now:

- the rail's capture buttons are dimmed while no folder is set,
- pressing one opens Preferences and says why,
- the crate functions refuse rather than writing somewhere unexpected.

## Status messages are never hidden

The launcher shows the status text inside the device list only when the list is
empty. That meant a real error — "no phone found", a failed ADB server — sat
behind a populated list and was never seen.

Rust now sets `status-is-hint`: true only for the ordinary "pick a device" line.
Anything else is drawn on top of the list, so a failure is always visible. Every
error path sets it, including the iOS one.

## Not implemented

- Language and theme are stored in settings but have no UI yet.
- No keyboard shortcuts for the menu items.
