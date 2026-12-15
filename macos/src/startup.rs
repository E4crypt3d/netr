//! macOS startup registration through a per-user LaunchAgent.
#![allow(dead_code)]
//!
//! A LaunchAgent plist in ~/Library/LaunchAgents is the standard, unprivileged
//! way to start a menu bar app at login. No admin rights, and removal is just
//! deleting the file and unloading it.

#![cfg(target_os = "macos")]

use std::path::PathBuf;

const LABEL: &str = "com.e4crypt3d.netr";

fn plist_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist")),
    )
}

/// Is the LaunchAgent installed?
pub fn is_enabled() -> bool {
    plist_path().map(|p| p.exists()).unwrap_or(false)
}

/// Install or remove the LaunchAgent.
pub fn set_enabled(enabled: bool) -> bool {
    let Some(path) = plist_path() else {
        return false;
    };

    if !enabled {
        let _ = std::process::Command::new("launchctl")
            .args(["unload", "-w"])
            .arg(&path)
            .output();
        return std::fs::remove_file(&path).is_ok() || !path.exists();
    }

    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            return false;
        }
    }

    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#,
        exe.display()
    );

    if std::fs::write(&path, plist).is_err() {
        return false;
    }
    let _ = std::process::Command::new("launchctl")
        .args(["load", "-w"])
        .arg(&path)
        .output();
    true
}

/// Does the plist already point at this executable?
///
/// A new build dropped over the old one keeps autostart on: the first run of
/// the new copy rewrites the plist so the next login starts it, not the old one.
pub fn points_at(exe: &str) -> bool {
    let Some(path) = plist_path() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    text.contains(exe)
}
