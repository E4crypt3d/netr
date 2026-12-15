//! Netr for macOS: a native menu bar network monitor.
//!
//! No Swift, no Objective-C application code, no Electron, no WebView. AppKit
//! is reached through Rust bindings (objc2); the UI is an NSStatusItem and an
//! NSPopover painted with NSBezierPath.

#[cfg(target_os = "macos")]
mod net;
#[cfg(target_os = "macos")]
mod startup;
#[cfg(target_os = "macos")]
mod ui;

#[cfg(target_os = "macos")]
fn main() {
    ui::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("netr builds and runs on macOS only.");
}
