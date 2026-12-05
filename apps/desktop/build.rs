fn main() {
    slint_build::compile("ui/app.slint").unwrap();
    embed_windows_icon();
}

/// Embeds `pantul.ico` into the Windows `.exe` binary when `rc.exe` (Windows SDK)
/// is available on a Windows build host. Skips cleanly when cross-compiling or
/// when `rc.exe` is not in `PATH` so local builds never break without extra tools.
fn embed_windows_icon() {
    println!("cargo:rerun-if-changed=../../assets/logo/icons/pantul.ico");
    let is_windows_target = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if !cfg!(windows) || !is_windows_target {
        return;
    }

    let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") else {
        return;
    };
    let Ok(out_dir) = std::env::var("OUT_DIR") else {
        return;
    };
    let ico_path = std::path::Path::new(&manifest_dir).join("../../assets/logo/icons/pantul.ico");
    let Ok(ico_abs) = std::fs::canonicalize(&ico_path) else {
        return;
    };
    // Strip `\\?\` extended-length prefix produced by `canonicalize` on Windows
    // because `rc.exe` expects a standard Win32 path with escaped backslashes.
    let ico_str = ico_abs.to_string_lossy();
    let ico_clean = ico_str.strip_prefix(r"\\?\").unwrap_or(&ico_str);
    let ico_escaped = ico_clean.replace('\\', "\\\\");

    let rc_path = std::path::Path::new(&out_dir).join("pantul.rc");
    let res_path = std::path::Path::new(&out_dir).join("pantul.res");
    if std::fs::write(&rc_path, format!("1 ICON \"{ico_escaped}\"\r\n")).is_err() {
        return;
    }

    let status = std::process::Command::new("rc.exe")
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status();

    match status {
        Ok(s) if s.success() && res_path.exists() => {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
        _ => {
            println!("cargo:warning=rc.exe not found in PATH; skipping embedded .exe icon");
        }
    }
}
