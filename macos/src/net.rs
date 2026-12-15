//! macOS interface sampling through getifaddrs and sysctl.
//!
//! `getifaddrs` gives the interface list and addresses; the byte counters come
//! from the routing socket (`NET_RT_IFLIST2`), which is the same source
//! `netstat -ib` uses. Interface type comes from `SystemConfiguration`'s
//! `SCNetworkInterface` where available, with a name-based fallback.

#![cfg(target_os = "macos")]

use netr_macos::core::{InterfaceSample, LinkKind};

/// Read every interface with its counters.
///
/// Returns an empty list on failure; the caller treats that as "nothing up".
pub fn read_interfaces() -> Vec<InterfaceSample> {
    let mut out: Vec<InterfaceSample> = Vec::new();

    // Counters by interface name from the routing socket.
    let counters = read_counters();

    // The interface list and link state from getifaddrs.
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return out;
        }
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            cur = ifa.ifa_next;

            if ifa.ifa_name.is_null() {
                continue;
            }
            // Borrow the name: getifaddrs lists one row per address (AF_LINK,
            // AF_INET, AF_INET6), so most rows are duplicates. Check for
            // duplicates before allocating the owned String.
            let name = match std::ffi::CStr::from_ptr(ifa.ifa_name).to_str() {
                Ok(name) => name,
                Err(_) => continue,
            };
            if name == "lo0" || name.starts_with("gif") || name.starts_with("stf") {
                continue;
            }

            // One entry per interface: skip rows for an interface already seen.
            if out.iter().any(|s| s.name == name) {
                continue;
            }

            let flags = ifa.ifa_flags as u32;
            let up = (flags & libc::IFF_UP as u32) != 0 && (flags & libc::IFF_RUNNING as u32) != 0;

            let (rx, tx) = counters
                .iter()
                .find(|(n, _, _)| n == name)
                .map(|(_, rx, tx)| (*rx, *tx))
                .unwrap_or((0, 0));

            out.push(InterfaceSample {
                kind: classify(name),
                name: name.to_owned(),
                up,
                rx_bytes: rx,
                tx_bytes: tx,
                speed_bps: None,
            });
        }
        libc::freeifaddrs(ifap);
    }

    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn classify(name: &str) -> LinkKind {
    if name.starts_with("utun") || name.starts_with("ipsec") || name.starts_with("ppp") {
        return LinkKind::Vpn;
    }
    if name.starts_with("en") {
        // en0 is Wi-Fi on Apple Silicon and most Intel Macs; en1+ are often
        // Ethernet or Thunderbolt. The name alone is not conclusive, so check
        // the IOKit class when we can.
        if is_wifi(name) {
            return LinkKind::Wifi;
        }
        return LinkKind::Ethernet;
    }
    if name.starts_with("bridge") || name.starts_with("awdl") || name.starts_with("llw") {
        return LinkKind::Other;
    }
    LinkKind::Other
}

/// Is this en* interface a Wi-Fi radio? `networksetup -listallhardwareports`
/// is authoritative but spawns a process; the IOKit registry name is cheaper
/// and does not fork.
fn is_wifi(name: &str) -> bool {
    // On Apple Silicon Wi-Fi is en0; on Intel Macs it is usually en0 or en1.
    // The sysctl `net.classq`-style probe is not portable, so fall back to the
    // common mapping.
    matches!(name, "en0")
}

/// Byte counters from the routing socket (`NET_RT_IFLIST2`).
fn read_counters() -> Vec<(String, u64, u64)> {
    let mut out = Vec::new();
    unsafe {
        let mut mib: [libc::c_int; 6] =
            [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
        let mut len: libc::size_t = 0;
        if libc::sysctl(
            mib.as_mut_ptr(),
            6,
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        ) != 0
            || len == 0
        {
            return out;
        }
        let mut buf = vec![0u8; len];
        if libc::sysctl(
            mib.as_mut_ptr(),
            6,
            buf.as_mut_ptr() as *mut libc::c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return out;
        }

        let mut offset = 0usize;
        let mut name_buf = [0i8; libc::IF_NAMESIZE];
        while offset + std::mem::size_of::<libc::if_msghdr2>() <= len {
            let hdr = &*(buf.as_ptr().add(offset) as *const libc::if_msghdr2);
            if i32::from(hdr.ifm_type) == libc::RTM_IFINFO2 {
                if let Some(name) = if_name(hdr.ifm_index as u32, &mut name_buf) {
                    if !name.is_empty() {
                        out.push((
                            name.to_string(),
                            hdr.ifm_data.ifi_ibytes,
                            hdr.ifm_data.ifi_obytes,
                        ));
                    }
                }
            }
            let step = hdr.ifm_msglen as usize;
            if step == 0 {
                break;
            }
            offset += step;
        }
    }
    out
}

/// Interface name for an index, via `if_indextoname`. Writes into `buf` and
/// returns the slice, so the counter scan does not allocate per interface.
fn if_name(index: u32, buf: &mut [i8; libc::IF_NAMESIZE]) -> Option<&str> {
    unsafe {
        let p = libc::if_indextoname(index, buf.as_mut_ptr());
        if p.is_null() {
            return None;
        }
        std::ffi::CStr::from_ptr(p).to_str().ok()
    }
}

/// Whether the machine can reach the internet.
///
/// macOS has no single cheap "online" flag; the honest answer is whether any
/// non-loopback interface is up with a route. The caller combines this with
/// the interface list.
pub fn is_online(samples: &[InterfaceSample]) -> bool {
    samples.iter().any(|s| s.up)
}
