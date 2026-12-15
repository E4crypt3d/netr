//! Windows notification-area icon: the durable way back into Netr.
//!
//! The taskbar pill is a live layered window, so it disappears with the
//! process. The tray icon exists for exactly that moment: while Netr runs it
//! is always visible, and it is the target a pinned shortcut cannot provide
//! once the pill is gone.
//!
//! Left-click opens the popup card, right-click shows the same menu as the
//! pill (Start with Windows / Exit). Explorer restarts destroy the icon, so
//! the owner window re-adds it on `TaskbarCreated`.

#![cfg(windows)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{HICON, WM_APP};

/// Tray callback message. The owner window receives it with the mouse message
/// (`WM_LBUTTONUP`, `WM_RBUTTONUP`, `WM_CONTEXTMENU`) in `lparam`.
pub const WM_TRAY: u32 = WM_APP + 2;

/// One icon per window, so the id is arbitrary but must be stable.
const ICON_ID: u32 = 1;
const TIP: &str = "Netr — download and upload rates";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Build the icon record. `NIF_SHOWTIP` makes the tooltip appear on hover
/// rather than only on click, which newer shells default to.
fn data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = icon;
    let tip = wide(TIP);
    let n = tip.len().min(nid.szTip.len());
    nid.szTip[..n].copy_from_slice(&tip[..n]);
    nid
}

/// Add the icon to the notification area.
pub unsafe fn add(hwnd: HWND, icon: HICON) -> bool {
    Shell_NotifyIconW(NIM_ADD, &data(hwnd, icon)) != 0
}

/// Remove the icon, e.g. on Exit so it does not linger as a ghost.
pub unsafe fn remove(hwnd: HWND) {
    let _ = Shell_NotifyIconW(NIM_DELETE, &data(hwnd, std::ptr::null_mut()));
}

/// Re-register after an Explorer restart: modify the existing entry, or add it
/// again if Explorer forgot it. Returns whether the icon is present after.
pub unsafe fn refresh(hwnd: HWND, icon: HICON) -> bool {
    let data = data(hwnd, icon);
    if Shell_NotifyIconW(NIM_MODIFY, &data) != 0 {
        return true;
    }
    Shell_NotifyIconW(NIM_ADD, &data) != 0
}
