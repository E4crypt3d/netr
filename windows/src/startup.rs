//! Per-user startup registration through HKCU\...\Run.
//!
//! Per-user (HKCU) rather than HKLM so no elevation is needed and the entry is
//! removed cleanly when the user turns it off.

#![cfg(windows)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "Netr";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn open_run_key(access: u32) -> Option<HKEY> {
    let mut hkey: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            0,
            access,
            &mut hkey,
        )
    };
    if status == ERROR_SUCCESS {
        Some(hkey)
    } else {
        None
    }
}

/// Is Netr registered to start with Windows?
pub fn is_enabled() -> bool {
    let Some(hkey) = open_run_key(KEY_QUERY_VALUE) else {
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

/// Does the Run entry already point at this executable?
///
/// A new build dropped over the old one keeps autostart on: the first run of
/// the new copy claims the entry so the next login starts it, not the old one.
pub fn points_at(exe: &str) -> bool {
    let Some(hkey) = open_run_key(KEY_QUERY_VALUE) else {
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
    if status != ERROR_SUCCESS || size == 0 {
        unsafe { RegCloseKey(hkey) };
        return false;
    }
    let mut buf = vec![0u16; (size as usize / 2) + 1];
    let mut len = size;
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            wide(VALUE_NAME).as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut u8,
            &mut len,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if status != ERROR_SUCCESS {
        return false;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let stored = String::from_utf16_lossy(&buf[..end]);
    let stored = stored.trim().trim_matches('"');
    stored.eq_ignore_ascii_case(exe)
}

/// Register (or unregister) Netr for the current user.
pub fn set_enabled(enabled: bool) -> bool {
    if !enabled {
        let Some(hkey) = open_run_key(KEY_SET_VALUE) else {
            return true;
        };
        let status = unsafe { RegDeleteValueW(hkey, wide(VALUE_NAME).as_ptr()) };
        unsafe { RegCloseKey(hkey) };
        return status == ERROR_SUCCESS;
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
