//! Application identity: an explicit AppUserModelID, plus the display name
//! and icon Windows shows for it.
//!
//! Windows identifies taskbar pins, grouping, jump lists and notifications by
//! AUMID. A portable executable that never sets one is anonymous, so a pin
//! taken from the running app has no stable identity to attach to. Setting one
//! makes Netr a named app to the shell instead of an anonymous exe, and the
//! AppUserModelId key gives that id a name and icon even before the app has
//! ever run from a Start menu shortcut.

#![cfg(windows)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

/// The id the Windows shell groups everything Netr does under.
pub const APP_ID: &str = "E4crypt3d.Netr";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Claim the AUMID for this process and register its display name and icon.
/// Best effort: a failure only means Windows falls back to the exe path.
pub fn register() {
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(wide(APP_ID).as_ptr());
    }
    write_text(APP_ID, "DisplayName", "Netr");
    if let Ok(exe) = std::env::current_exe() {
        let icon = exe.display().to_string();
        write_text(APP_ID, "IconUri", &icon);
    }
}

/// Write one REG_SZ value under HKCU\Software\Classes\AppUserModelId\<id>.
fn write_text(app_id: &str, name: &str, value: &str) -> bool {
    let path = format!("Software\\Classes\\AppUserModelId\\{app_id}");
    let mut hkey: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(&path).as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        return false;
    }
    let data = wide(value);
    let bytes = (data.len() * 2) as u32;
    let status = unsafe {
        RegSetValueExW(
            hkey,
            wide(name).as_ptr(),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            bytes,
        )
    };
    unsafe { RegCloseKey(hkey) };
    status == ERROR_SUCCESS
}
