//! Netr for Windows: a native notification-area network monitor.
//!
//! No Electron, no WebView, no Tauri. One hidden message window owns the tray
//! icon and a 1-second timer; a borderless popup window is painted with GDI.

#[cfg(windows)]
mod net;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod startup;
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
