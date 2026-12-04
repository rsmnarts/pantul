//! The Preferences window: the output folder auto-screenshots require, plus
//! the folder opener.

use std::path::{Path, PathBuf};

use slint::ComponentHandle;

use crate::AppWindow;
use crate::PreferencesWindow;

/// The live Preferences window (one instance, reused so reopening is instant).
static PREFERENCES: std::sync::Mutex<Option<slint::Weak<PreferencesWindow>>> =
    std::sync::Mutex::new(None);

/// The folder as the user chose it, or `None` when it is not usable.
///
/// A folder that cannot be created or written is not a valid choice, and
/// saying so here is what stops auto-screenshots from silently failing later.
pub fn validate(dir: &str) -> Result<PathBuf, String> {
    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return Err("Choose a folder first.".into());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err("The folder must be a full path.".into());
    }
    if let Err(e) = std::fs::create_dir_all(&path) {
        return Err(format!("Cannot create that folder: {e}"));
    }
    // Writing a probe file is the only honest test: permissions can deny a
    // directory that exists perfectly well.
    let probe = path.join(".pantul-write-test");
    if let Err(e) = std::fs::write(&probe, b"ok") {
        return Err(format!("Cannot write to that folder: {e}"));
    }
    let _ = std::fs::remove_file(&probe);
    Ok(path)
}

/// Opens the folder in the platform's file manager.
pub fn open_folder(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = std::process::Command::new("explorer");
    #[cfg(target_os = "linux")]
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Cannot open the folder: {e}"))
}

/// Shows the Preferences window, creating it on first use.
pub fn show(launcher: &AppWindow) {
    let mut guard = PREFERENCES.lock().unwrap();
    let existing = guard.as_ref().and_then(|w| w.upgrade());
    let window = match existing {
        Some(w) => w,
        None => {
            let Ok(w) = PreferencesWindow::new() else {
                log::warn!("preferences: could not create the window");
                return;
            };
            wire(&w, launcher);
            *guard = Some(w.as_weak());
            w
        }
    };
    refresh(&window);
    window.show().ok();
}

/// Reads the saved setting into the window's properties.
fn refresh(window: &PreferencesWindow) {
    let settings = pantul_core::settings::load();
    match settings.output_dir.clone() {
        Some(dir) if settings.has_output_dir() => {
            window.set_output_dir(dir.into());
            window.set_output_dir_set(true);
        }
        _ => {
            window.set_output_dir("".into());
            window.set_output_dir_set(false);
        }
    }
    window.set_status_text(
        if settings.has_output_dir() {
            ""
        } else {
            "Auto-screenshots need a folder. Choose one to enable them."
        }
        .into(),
    );
}

/// Connects the window's buttons to their actions.
fn wire(window: &PreferencesWindow, launcher: &AppWindow) {
    let weak = window.as_weak();
    let launcher_weak = launcher.as_weak();
    window.on_choose_folder_requested(move || {
        let Some(w) = weak.upgrade() else { return };
        // The dialog is native and blocking; Slint must keep drawing, so it
        // runs after this callback returns.
        w.set_status_text("Waiting for the folder…".into());
        let picked = rfd::FileDialog::new()
            .set_title("Choose a screenshot folder")
            .pick_folder();
        let Some(dir) = picked else {
            w.set_status_text("".into());
            return;
        };
        match validate(&dir.to_string_lossy()) {
            Ok(path) => {
                let mut settings = pantul_core::settings::load();
                settings.output_dir = Some(path.to_string_lossy().to_string());
                if !pantul_core::settings::save(&settings) {
                    w.set_status_text("Could not save the setting.".into());
                    return;
                }
                w.set_output_dir(path.to_string_lossy().to_string().into());
                w.set_output_dir_set(true);
                w.set_status_text(format!("Saved: {}", path.display()).into());
                if let Some(l) = launcher_weak.upgrade() {
                    l.set_output_dir_set(true);
                }
                log::info!("preferences: output folder set to {}", path.display());
            }
            Err(e) => w.set_status_text(e.into()),
        }
    });

    window.on_close_requested({
        let weak = window.as_weak();
        move || {
            if let Some(w) = weak.upgrade() {
                w.hide().ok();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pantul-prefs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_usable_folder_is_accepted_and_created() {
        let dir = temp_dir("ok");
        let path = validate(dir.to_string_lossy().as_ref()).unwrap();
        assert!(path.is_dir(), "the folder was created");
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn an_empty_choice_is_refused() {
        // This is the gate: no folder, no auto-screenshots.
        assert!(validate("").is_err());
        assert!(validate("   ").is_err());
    }

    #[test]
    fn a_relative_path_is_refused() {
        // A relative path would land inside the app bundle or the CWD, which
        // the user cannot find afterwards.
        let err = validate("screenshots").unwrap_err();
        assert!(err.contains("full path"), "unhelpful: {err}");
    }

    #[test]
    fn an_unwritable_place_is_refused() {
        // /proc is read-only on Linux; /System is protected on macOS. Use a
        // path that cannot be created on any platform.
        let bad = "/dev/null/not-a-directory";
        assert!(validate(bad).is_err(), "must refuse an impossible path");
    }
}
