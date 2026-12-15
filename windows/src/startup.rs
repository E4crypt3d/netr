//! Per-user startup registration through HKCU\...\Run.
//!
//! Per-user (HKCU) rather than HKLM so no elevation is needed and the entry is
//! removed cleanly when the user turns it off.

#![cfg(windows)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APPROVED_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const VALUE_NAME: &str = "Netr";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn open_key(path: &str, access: u32) -> Option<HKEY> {
    let mut hkey: HKEY = std::ptr::null_mut();
    let status =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, access, &mut hkey) };
    if status == ERROR_SUCCESS {
        Some(hkey)
    } else {
        None
    }
}

/// Is Netr registered to start with Windows?
pub fn is_enabled() -> bool {
    let Some(hkey) = open_key(RUN_KEY, KEY_QUERY_VALUE) else {
        return false;
    };
    let mut size: u32 = 0;
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            wide(VALUE_NAME).as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    unsafe { RegCloseKey(hkey) };
    status == ERROR_SUCCESS && size > 0
}

/// Delete a value from a key. A missing key or value already means "off".
fn delete_value(path: &str, name: &str) -> bool {
    let mut hkey: HKEY = std::ptr::null_mut();
    let open = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(path).as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if open == ERROR_FILE_NOT_FOUND {
        return true;
    }
    if open != ERROR_SUCCESS {
        return false;
    }
    let status = unsafe { RegDeleteValueW(hkey, wide(name).as_ptr()) };
    unsafe { RegCloseKey(hkey) };
    status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND
}

/// Register (or unregister) Netr for the current user.
///
/// Enabling always rewrites the Run value with the current executable path, so
/// an updated or moved copy claims the entry on its next launch without the
/// user having to toggle the switch again. The StartupApproved value is
/// cleared in both directions so a previously disabled entry in Task Manager
/// cannot override what Netr just set.
pub fn set_enabled(enabled: bool) -> bool {
    // Forget any Task Manager enable/disable state for this entry.
    let _ = delete_value(APPROVED_KEY, VALUE_NAME);

    if !enabled {
        return delete_value(RUN_KEY, VALUE_NAME);
    }

    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    let command = format!("\"{}\"", exe.display());

    let mut hkey: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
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

    let data = wide(&command);
    let bytes = (data.len() * 2) as u32;
    let status = unsafe {
        RegSetValueExW(
            hkey,
            wide(VALUE_NAME).as_ptr(),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            bytes,
        )
    };
    unsafe { RegCloseKey(hkey) };
    status == ERROR_SUCCESS
}
