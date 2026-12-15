//! Windows interface sampling through the IP Helper API.
//!
//! `GetIfTable2` gives every interface with its counters in one call, which is
//! cheaper and more complete than polling `GetIfEntry2` per interface.

#![cfg(windows)]

use netr::core::{InterfaceSample, LinkKind};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, IF_TYPE_PPP,
    IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows_sys::Win32::NetworkManagement::Ndis::{
    IfOperStatusUp, MediaConnectStateConnected, TUNNEL_TYPE_NONE,
};

/// Read every interface from the IP Helper table.
///
/// Returns an empty list if the API call fails; the caller treats that as
/// "nothing up", which is the safe direction for a network monitor.
pub fn read_interfaces() -> Vec<InterfaceSample> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: GetIfTable2 allocates the table and writes the pointer; we free
    // it with FreeMibTable before returning.
    let status = unsafe { GetIfTable2(&mut table) };
    if status != 0 || table.is_null() {
        return Vec::new();
    }

    let mut out = Vec::new();
    // SAFETY: the table is valid until FreeMibTable; NumEntries bounds the
    // flexible array member.
    unsafe {
        let count = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        for row in rows {
            if let Some(sample) = row_to_sample(row) {
                out.push(sample);
            }
        }
        FreeMibTable(table as *const core::ffi::c_void);
    }

    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn row_to_sample(row: &MIB_IF_ROW2) -> Option<InterfaceSample> {
    // Loopback and tunnel pseudo-interfaces are not "the network".
    if row.Type == IF_TYPE_SOFTWARE_LOOPBACK {
        return None;
    }
    let name = wide_to_string(&row.Alias);
    if name.is_empty() {
        return None;
    }
    let kind = classify(row, &name, &wide_to_string(&row.Description));
    let up = row.OperStatus == IfOperStatusUp
        || (row.OperStatus == 4 /* IfOperStatusUnknown */ && row.MediaConnectState == MediaConnectStateConnected);

    Some(InterfaceSample {
        name,
        kind,
        up,
        rx_bytes: row.InOctets,
        tx_bytes: row.OutOctets,
        speed_bps: if row.ReceiveLinkSpeed > 0 {
            Some(row.ReceiveLinkSpeed)
        } else {
            None
        },
    })
}

fn classify(row: &MIB_IF_ROW2, name: &str, description: &str) -> LinkKind {
    if row.Type == IF_TYPE_IEEE80211 {
        return LinkKind::Wifi;
    }
    if row.Type == IF_TYPE_TUNNEL || row.Type == IF_TYPE_PPP {
        return LinkKind::Vpn;
    }
    if row.TunnelType != TUNNEL_TYPE_NONE {
        return LinkKind::Vpn;
    }
    // Case-insensitive substring checks on the borrowed strings: no
    // lowercased copy of both names is built per interface per sample.
    let has = |needle: &str| {
        contains_ignore_case(name, needle) || contains_ignore_case(description, needle)
    };
    if has("wi-fi") || has("wifi") || has("wireless") || has("wlan") {
        return LinkKind::Wifi;
    }
    if has("vpn")
        || has("tunnel")
        || has("wireguard")
        || has("tap-")
        || has("tun")
        || has("tailscale")
    {
        return LinkKind::Vpn;
    }
    if row.Type == IF_TYPE_ETHERNET_CSMACD {
        return LinkKind::Ethernet;
    }
    LinkKind::Other
}

/// ASCII case-insensitive substring test, without allocating.
fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len())
        .any(|w| w.iter().zip(n).all(|(a, b)| a.eq_ignore_ascii_case(b)))
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Whether Windows thinks the machine has internet access.
///
/// `GetIfTable2` reports per-interface state; the overall answer is "is any
/// non-loopback interface up with carrier". That is the same rule the GNOME
/// build falls back to when NetworkManager is absent.
pub fn is_online(samples: &[InterfaceSample]) -> bool {
    samples.iter().any(|s| s.up)
}
