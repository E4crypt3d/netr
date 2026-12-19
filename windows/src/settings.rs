//! Per-user UI settings stored under HKCU\Software\Netr.
//!
//! Defaults match the GNOME extension schema: bytes per second, panel rates
//! shown, down interfaces hidden. Loaded once at startup and written only
//! when a switch in the popup is toggled.

#![cfg(windows)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use netr::core::Settings;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD,
};

const SETTINGS_KEY: &str = "Software\\Netr";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn read_bool(hkey: HKEY, name: &str, default: bool) -> bool {
    unsafe {
        let mut value: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let mut kind: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            wide(name).as_ptr(),
            null(),
            &mut kind,
            &mut value as *mut u32 as *mut u8,
            &mut size,
        );
        if status == 0 && kind == REG_DWORD {
            value != 0
        } else {
            default
        }
    }
}

/// Read the persisted settings, falling back to the shared defaults.
pub fn load() -> Settings {
    let default = Settings::default();
    unsafe {
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(SETTINGS_KEY).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != 0
        {
            return default;
        }
        let settings = Settings {
            use_bits: read_bool(hkey, "UseBits", default.use_bits),
            show_panel_rates: read_bool(hkey, "ShowPanelRates", default.show_panel_rates),
            show_inactive: read_bool(hkey, "ShowInactive", default.show_inactive),
        };
        RegCloseKey(hkey);
        settings
    }
}

/// Unix time of the last GitHub update check, stored beside the settings so
/// the automatic check runs at most once a day.
pub fn last_update_check() -> i64 {
    unsafe {
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(SETTINGS_KEY).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != 0
        {
            return 0;
        }
        let mut value: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let mut kind: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            wide("LastUpdateCheck").as_ptr(),
            null(),
            &mut kind,
            &mut value as *mut u32 as *mut u8,
            &mut size,
        );
        RegCloseKey(hkey);
        if status == 0 && kind == REG_DWORD {
            value as i64
        } else {
            0
        }
    }
}

/// Persist the timestamp of the last update check (clamped to u32).
pub fn set_last_update_check(secs: i64) -> bool {
    unsafe {
        let mut hkey: HKEY = null_mut();
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(SETTINGS_KEY).as_ptr(),
            0,
            null(),
            0,
            KEY_SET_VALUE,
            null(),
            &mut hkey,
            null_mut(),
        );
        if status != 0 {
            return false;
        }
        let data = secs.clamp(0, u32::MAX as i64) as u32;
        let status = RegSetValueExW(
            hkey,
            wide("LastUpdateCheck").as_ptr(),
            0,
            REG_DWORD,
            &data as *const u32 as *const u8,
            std::mem::size_of::<u32>() as u32,
        );
        RegCloseKey(hkey);
        status == 0
    }
}

/// Persist the settings. Called only when a switch changes.
pub fn save(settings: &Settings) -> bool {
    unsafe {
        let mut hkey: HKEY = null_mut();
        let status = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(SETTINGS_KEY).as_ptr(),
            0,
            null(),
            0,
            KEY_SET_VALUE,
            null(),
            &mut hkey,
            null_mut(),
        );
        if status != 0 {
            return false;
        }
        let mut ok = true;
        for (name, value) in [
            ("UseBits", settings.use_bits),
            ("ShowPanelRates", settings.show_panel_rates),
            ("ShowInactive", settings.show_inactive),
        ] {
            let data: u32 = u32::from(value);
            let status = RegSetValueExW(
                hkey,
                wide(name).as_ptr(),
                0,
                REG_DWORD,
                &data as *const u32 as *const u8,
                std::mem::size_of::<u32>() as u32,
            );
            ok &= status == 0;
        }
        RegCloseKey(hkey);
        ok
    }
}
