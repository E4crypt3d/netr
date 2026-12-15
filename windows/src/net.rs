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
    IfOperStatusUnknown, IfOperStatusUp, MediaConnectStateConnected, MediaConnectStateDisconnected,
    TUNNEL_TYPE_6TO4, TUNNEL_TYPE_ISATAP, TUNNEL_TYPE_NONE, TUNNEL_TYPE_TEREDO,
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
    // Loopback pseudo-interfaces are not "the network".
    if row.Type == IF_TYPE_SOFTWARE_LOOPBACK {
        return None;
    }
    let name = wide_to_string(&row.Alias);
    if name.is_empty() {
        return None;
    }
    let description = wide_to_string(&row.Description);
    if is_pseudo_interface(row, &name, &description) {
        return None;
    }
    let kind = classify(row, &name, &description);
    let up = interface_is_up(row, kind);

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

/// Auto-created Windows adapters that are never a real network link:
/// Wi-Fi Direct / hosted-network virtual adapters (the many "Local Area
/// Connection* N" entries), WAN miniports, debug/loopback adapters and the
/// automatic Teredo/ISATAP/6to4 pseudo-tunnels. NDIS filter interfaces are
/// skipped as well. Without this, dozens of phantom adapters either show up
/// as connected or fill the interface list when "List down interfaces" is off.
fn is_pseudo_interface(row: &MIB_IF_ROW2, name: &str, description: &str) -> bool {
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    // FilterInterface: an NDIS filter driver, not a link.
    if flags & 0x02 != 0 {
        return true;
    }
    if row.Type == IF_TYPE_TUNNEL
        && matches!(
            row.TunnelType,
            TUNNEL_TYPE_6TO4 | TUNNEL_TYPE_ISATAP | TUNNEL_TYPE_TEREDO
        )
    {
        return true;
    }
    const PSEUDO_DESCRIPTIONS: &[&str] = &[
        "wi-fi direct virtual adapter",
        "hosted network virtual adapter",
        "kernel debug network adapter",
        "wan miniport",
        "pseudo-interface",
        "teredo tunneling",
        "isatap",
        "6to4 adapter",
        "loopback adapter",
        "npcap loopback",
        "virtual wifi",
    ];
    if PSEUDO_DESCRIPTIONS
        .iter()
        .any(|needle| contains_ignore_case(description, needle))
    {
        return true;
    }
    // Windows names its auto-created Wi-Fi Direct virtual adapters
    // "Local Area Connection* N" (localized on some installs, hence the
    // description check above as well).
    name.starts_with("Local Area Connection*")
}

/// A link is up only when it is operationally up, has carrier and is not
/// paused, unauthenticated or in low-power state. Requiring the media flags
/// stops disconnected or virtual adapters from being reported as up.
fn interface_is_up(row: &MIB_IF_ROW2, kind: LinkKind) -> bool {
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    let not_authenticated = flags & 0x08 != 0;
    let not_media_connected = flags & 0x10 != 0;
    let paused = flags & 0x20 != 0;
    let low_power = flags & 0x40 != 0;
    let carrier = row.MediaConnectState != MediaConnectStateDisconnected;
    if row.OperStatus == IfOperStatusUp
        && carrier
        && !not_authenticated
        && !not_media_connected
        && !paused
        && !low_power
    {
        return true;
    }
    // Some VPN/tunnel drivers report an unknown operational status while
    // connected; they are still the active path for traffic.
    kind == LinkKind::Vpn
        && row.OperStatus == IfOperStatusUnknown
        && row.MediaConnectState == MediaConnectStateConnected
        && !not_media_connected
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
    if has("wi-fi") || has("wifi") || has("wireless") || has("wlan") || has("802.11") {
        return LinkKind::Wifi;
    }
    if has("vpn")
        || has("tunnel")
        || has("wireguard")
        || has("wintun")
        || has("tap-")
        || has("tun")
        || has("tailscale")
        || has("nordlynx")
        || has("openvpn")
        || has("anyconnect")
        || has("globalprotect")
        || has("zerotier")
        || has("softether")
        || has("ipsec")
        || has("l2tp")
        || has("pptp")
        || has("sstp")
        || has("ikev2")
        || has("fortinet")
        || has("fortissl")
        || has("citrix")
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

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, description: &str) -> MIB_IF_ROW2 {
        let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
        row.Type = IF_TYPE_ETHERNET_CSMACD;
        row.OperStatus = IfOperStatusUp;
        row.MediaConnectState = MediaConnectStateConnected;
        for (i, c) in name.encode_utf16().enumerate() {
            row.Alias[i] = c;
        }
        for (i, c) in description.encode_utf16().enumerate() {
            row.Description[i] = c;
        }
        row
    }

    #[test]
    fn pseudo_adapters_are_filtered() {
        let wifi_direct = row(
            "Local Area Connection* 3",
            "Microsoft Wi-Fi Direct Virtual Adapter #2",
        );
        assert!(is_pseudo_interface(
            &wifi_direct,
            "Local Area Connection* 3",
            "Microsoft Wi-Fi Direct Virtual Adapter #2"
        ));
        let hosted = row(
            "Local Area Connection* 9",
            "Microsoft Hosted Network Virtual Adapter",
        );
        assert!(is_pseudo_interface(
            &hosted,
            "Local Area Connection* 9",
            "Microsoft Hosted Network Virtual Adapter"
        ));
        let wan = row("WAN Miniport (L2TP)", "WAN Miniport (L2TP)");
        assert!(is_pseudo_interface(
            &wan,
            "WAN Miniport (L2TP)",
            "WAN Miniport (L2TP)"
        ));
        let real = row("Ethernet 2", "Realtek PCIe GbE Family Controller");
        assert!(!is_pseudo_interface(
            &real,
            "Ethernet 2",
            "Realtek PCIe GbE Family Controller"
        ));
        let wireguard = row("wg0", "WireGuard Tunnel");
        assert!(!is_pseudo_interface(&wireguard, "wg0", "WireGuard Tunnel"));
    }

    #[test]
    fn filter_interfaces_and_transition_tunnels_are_filtered() {
        let mut filtered = row("Ethernet 3", "Some NDIS Filter");
        filtered.InterfaceAndOperStatusFlags._bitfield = 0x02;
        assert!(is_pseudo_interface(
            &filtered,
            "Ethernet 3",
            "Some NDIS Filter"
        ));

        let mut teredo = row("Teredo Tunneling Pseudo-Interface", "");
        teredo.Type = IF_TYPE_TUNNEL;
        teredo.TunnelType = TUNNEL_TYPE_TEREDO;
        assert!(is_pseudo_interface(
            &teredo,
            "Teredo Tunneling Pseudo-Interface",
            ""
        ));
    }

    #[test]
    fn up_requires_carrier_and_media_flags() {
        let ethernet = row("Ethernet", "Realtek");
        assert!(interface_is_up(&ethernet, LinkKind::Ethernet));

        let mut disconnected = row("Ethernet", "Realtek");
        disconnected.MediaConnectState = MediaConnectStateDisconnected;
        assert!(!interface_is_up(&disconnected, LinkKind::Ethernet));

        let mut no_media = row("Ethernet", "Realtek");
        no_media.InterfaceAndOperStatusFlags._bitfield = 0x10;
        assert!(!interface_is_up(&no_media, LinkKind::Ethernet));

        let mut down = row("Ethernet", "Realtek");
        down.OperStatus = 2; // IfOperStatusDown
        assert!(!interface_is_up(&down, LinkKind::Ethernet));

        // VPN drivers that report an unknown operational status still count
        // as up while connected.
        let mut vpn = row("wg0", "WireGuard Tunnel");
        vpn.OperStatus = IfOperStatusUnknown;
        assert!(interface_is_up(&vpn, LinkKind::Vpn));
        assert!(!interface_is_up(&vpn, LinkKind::Ethernet));
    }

    #[test]
    fn vpn_adapters_are_classified() {
        let wireguard = row("wg0", "WireGuard Tunnel");
        assert_eq!(
            classify(&wireguard, "wg0", "WireGuard Tunnel"),
            LinkKind::Vpn
        );
        let wintun = row("Ethernet 5", "Wintun Userspace Tunnel");
        assert_eq!(
            classify(&wintun, "Ethernet 5", "Wintun Userspace Tunnel"),
            LinkKind::Vpn
        );
        let nord = row("NordLynx", "NordLynx");
        assert_eq!(classify(&nord, "NordLynx", "NordLynx"), LinkKind::Vpn);
        let realtek = row("Ethernet", "Realtek PCIe GbE Family Controller");
        assert_eq!(
            classify(&realtek, "Ethernet", "Realtek PCIe GbE Family Controller"),
            LinkKind::Ethernet
        );
    }
}
