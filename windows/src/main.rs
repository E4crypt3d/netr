//! Netr for Windows: a native taskbar network monitor.
//!
//! No Electron, no WebView, no Tauri. A borderless GNOME-style indicator sits
//! on the taskbar with a popup card; one hidden message window owns the
//! 1-second timer. The binary uses the Windows GUI subsystem so it never opens
//! a console window.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod identity;
#[cfg(windows)]
mod net;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod startup;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() {
    ui::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("netr builds and runs on Windows only.");
}
