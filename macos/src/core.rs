//! Shared, platform-independent logic for Netr.
#![allow(dead_code)]
//!
//! Windows and macOS both feed raw interface counters into these types, so the
//! speed math, state resolution and formatting behave identically on both.

/// What kind of link an interface is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Wifi,
    Ethernet,
    Vpn,
    Other,
}

impl LinkKind {
    pub fn label(self) -> &'static str {
        match self {
            LinkKind::Wifi => "Wi-Fi",
            LinkKind::Ethernet => "Ethernet",
            LinkKind::Vpn => "VPN",
            LinkKind::Other => "Other",
        }
    }
}

/// One interface as reported by the OS at a point in time.
#[derive(Debug, Clone)]
pub struct InterfaceSample {
    pub name: String,
    pub kind: LinkKind,
    pub up: bool,
    /// Cumulative received bytes since the interface came up.
    pub rx_bytes: u64,
    /// Cumulative transmitted bytes since the interface came up.
    pub tx_bytes: u64,
    /// Negotiated link speed in bits per second, when the OS reports it.
    pub speed_bps: Option<u64>,
}

/// Bytes/sec for one interface.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rate {
    pub rx: f64,
    pub tx: f64,
}

/// Overall connectivity state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connectivity {
    Online,
    Offline,
}

/// Compute per-interface rates between two samples.
///
/// The result is index-aligned with `cur`: `out[i]` is the rate for `cur[i]`.
/// No interface names are cloned, so the steady-state sample path allocates
/// only the result vector itself.
///
/// Counters reset when an interface goes away, so a negative delta clamps to
/// zero instead of flashing a huge negative rate. Interfaces that are new in
/// `cur` get zero, since there is nothing to subtract from.
pub fn rates_between(
    prev: &[InterfaceSample],
    cur: &[InterfaceSample],
    elapsed_sec: f64,
) -> Vec<Rate> {
    let mut out = Vec::with_capacity(cur.len());
    rates_between_into(prev, cur, elapsed_sec, &mut out);
    out
}

/// Same as [`rates_between`], but writes into a caller-owned buffer so the
/// steady-state sample path allocates nothing. The buffer keeps its capacity
/// across calls.
pub fn rates_between_into(
    prev: &[InterfaceSample],
    cur: &[InterfaceSample],
    elapsed_sec: f64,
    out: &mut Vec<Rate>,
) {
    out.clear();
    out.reserve(cur.len());
    // NaN, infinities and non-positive intervals cannot produce a meaningful
    // rate: emit zeros so the result stays index-aligned with `cur`.
    if !elapsed_sec.is_finite() || elapsed_sec <= 0.0 {
        out.resize(cur.len(), Rate::default());
        return;
    }

    let rate = |c: &InterfaceSample, p: &InterfaceSample| Rate {
        rx: c.rx_bytes.saturating_sub(p.rx_bytes) as f64 / elapsed_sec,
        tx: c.tx_bytes.saturating_sub(p.tx_bytes) as f64 / elapsed_sec,
    };

    // Both platform samplers hand us name-sorted slices. Merge them in one
    // linear pass instead of scanning `prev` for every interface; fall back
    // to the general path if a caller ever passes unsorted data.
    let sorted = |v: &[InterfaceSample]| v.windows(2).all(|w| w[0].name <= w[1].name);
    if sorted(prev) && sorted(cur) {
        let mut pi = 0usize;
        for c in cur {
            while pi < prev.len() && prev[pi].name < c.name {
                pi += 1;
            }
            if pi < prev.len() && prev[pi].name == c.name {
                out.push(rate(c, &prev[pi]));
            } else {
                out.push(Rate::default());
            }
        }
        return;
    }

    for c in cur {
        match prev.iter().find(|p| p.name == c.name) {
            Some(p) => out.push(rate(c, p)),
            None => out.push(Rate::default()),
        }
    }
}

/// Sum the rates of every interface that is up. `rates` is index-aligned with
/// `samples`, as returned by [`rates_between`].
pub fn totals(samples: &[InterfaceSample], rates: &[Rate]) -> Rate {
    let mut total = Rate::default();
    for (s, r) in samples.iter().zip(rates.iter()) {
        if !s.up {
            continue;
        }
        total.rx += r.rx;
        total.tx += r.tx;
    }
    total
}

/// The interface traffic is actually taking: a VPN when one is up, then Wi-Fi,
/// then Ethernet, then anything else that is up.
pub fn primary_interface(samples: &[InterfaceSample]) -> Option<&InterfaceSample> {
    let up = || samples.iter().filter(|s| s.up);
    for kind in [
        LinkKind::Vpn,
        LinkKind::Wifi,
        LinkKind::Ethernet,
        LinkKind::Other,
    ] {
        if let Some(found) = up().find(|s| s.kind == kind) {
            return Some(found);
        }
    }
    None
}

/// Decide online/offline. The OS connectivity answer wins when present;
/// otherwise any interface with carrier counts as online.
pub fn resolve_state(os_online: Option<bool>, samples: &[InterfaceSample]) -> Connectivity {
    match os_online {
        Some(true) => Connectivity::Online,
        Some(false) => Connectivity::Offline,
        None => {
            if samples.iter().any(|s| s.up) {
                Connectivity::Online
            } else {
                Connectivity::Offline
            }
        }
    }
}

/// Human-readable rate. Bytes or bits, 1024 vs 1000, one decimal under 100.
pub fn format_rate(bytes_per_sec: f64, bits: bool) -> String {
    // Rates are clamped at the source; guard the formatter as well so a
    // non-finite value can never leak "NaN" or "inf" into the UI.
    let bytes_per_sec = if bytes_per_sec.is_finite() && bytes_per_sec > 0.0 {
        bytes_per_sec
    } else {
        0.0
    };
    let mut v = if bits {
        bytes_per_sec * 8.0
    } else {
        bytes_per_sec
    };
    let div = if bits { 1000.0 } else { 1024.0 };
    let units: &[&str] = if bits {
        &["bps", "Kbps", "Mbps", "Gbps"]
    } else {
        &["B/s", "KB/s", "MB/s", "GB/s"]
    };
    let mut i = 0;
    while v >= div && i < units.len() - 1 {
        v /= div;
        i += 1;
    }
    let decimals = if v >= 100.0 || i == 0 { 0 } else { 1 };
    format!("{:.decimals$} {}", v, units[i])
}

/// User-visible options shared by every platform. Defaults match the GNOME
/// extension's settings schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub use_bits: bool,
    pub show_panel_rates: bool,
    pub show_inactive: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            use_bits: false,
            show_panel_rates: true,
            show_inactive: false,
        }
    }
}

/// Text for the always-visible panel/tray indicator. Mirrors the GNOME
/// extension's `panelText`: an explicit "Offline" instead of a stale zero,
/// an empty label when rates are hidden, otherwise download and upload rates
/// separated by two spaces.
pub fn panel_text_with(online: bool, rx: f64, tx: f64, bits: bool, show_rates: bool) -> String {
    if !online {
        "Offline".to_string()
    } else if !show_rates {
        String::new()
    } else {
        format!("↓ {}  ↑ {}", format_rate(rx, bits), format_rate(tx, bits))
    }
}

/// Default panel label: bytes per second, rates shown.
pub fn panel_text(online: bool, rx: f64, tx: f64) -> String {
    panel_text_with(online, rx, tx, false, true)
}

/// Session line for the popup hero, matching the GNOME extension.
pub fn session_label(online: bool, primary: Option<&InterfaceSample>) -> String {
    if !online {
        return "No network connection".to_string();
    }
    match primary {
        Some(iface) => format!("via {} · {}", iface.name, iface.kind.label()),
        None => "No active interface".to_string(),
    }
}

// Human-readable byte count.
pub fn format_bytes(bytes: f64) -> String {
    let mut v = bytes;
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    let decimals = if v >= 100.0 || i == 0 { 0 } else { 1 };
    format!("{:.decimals$} {}", v, units[i])
}

/// Fixed-capacity traffic history for the popup graph.
///
/// A ring buffer: pushing at capacity overwrites the oldest sample in place
/// instead of shifting the whole buffer down by one.
#[derive(Debug, Clone)]
pub struct History {
    capacity: usize,
    rx: Vec<f64>,
    tx: Vec<f64>,
    head: usize,
    count: usize,
}

impl History {
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(2);
        Self {
            capacity,
            rx: vec![0.0; capacity],
            tx: vec![0.0; capacity],
            head: 0,
            count: 0,
        }
    }

    pub fn push(&mut self, rx: f64, tx: f64) {
        self.rx[self.head] = rx;
        self.tx[self.head] = tx;
        self.head = (self.head + 1) % self.capacity;
        if self.count < self.capacity {
            self.count += 1;
        }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Oldest-to-newest samples as owned vectors. Correct after the ring has
    /// wrapped. The draw path uses `series_into` to reuse its buffers instead.
    pub fn series(&self) -> (Vec<f64>, Vec<f64>) {
        let mut rx = Vec::with_capacity(self.count);
        let mut tx = Vec::with_capacity(self.count);
        self.series_into(&mut rx, &mut tx);
        (rx, tx)
    }

    /// Copy the samples oldest-to-newest into the provided buffers.
    /// Returns the number of samples written.
    pub fn series_into(&self, rx_out: &mut Vec<f64>, tx_out: &mut Vec<f64>) -> usize {
        rx_out.clear();
        tx_out.clear();
        rx_out.reserve(self.count);
        tx_out.reserve(self.count);
        let start = (self.head + self.capacity - self.count) % self.capacity;
        for i in 0..self.count {
            let idx = (start + i) % self.capacity;
            rx_out.push(self.rx[idx]);
            tx_out.push(self.tx[idx]);
        }
        self.count
    }

    /// Highest sample in the buffer.
    ///
    /// The ring is filled from slot 0 and `head` only wraps once `count`
    /// reaches `capacity`, so the occupied slots are always `0..count`; peak
    /// is order-independent, which is why scanning that range is correct
    /// after any number of wraps.
    pub fn peak(&self) -> f64 {
        let n = self.count.min(self.capacity);
        let mut m = 0.0_f64;
        for i in 0..n {
            m = m.max(self.rx[i]).max(self.tx[i]);
        }
        m
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.count = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str, kind: LinkKind, up: bool, rx: u64, tx: u64) -> InterfaceSample {
        InterfaceSample {
            name: name.into(),
            kind,
            up,
            rx_bytes: rx,
            tx_bytes: tx,
            speed_bps: None,
        }
    }

    #[test]
    fn rates_are_per_second() {
        let prev = vec![sample("wlan0", LinkKind::Wifi, true, 1000, 2000)];
        let cur = vec![sample("wlan0", LinkKind::Wifi, true, 3000, 2500)];
        let r = rates_between(&prev, &cur, 2.0);
        assert_eq!(
            r[0],
            Rate {
                rx: 1000.0,
                tx: 250.0
            }
        );
    }

    #[test]
    fn counter_reset_clamps_to_zero() {
        let prev = vec![sample("x", LinkKind::Ethernet, true, 5000, 5000)];
        let cur = vec![sample("x", LinkKind::Ethernet, true, 10, 20)];
        let r = rates_between(&prev, &cur, 1.0);
        assert_eq!(r[0], Rate { rx: 0.0, tx: 0.0 });
    }

    #[test]
    fn zero_elapsed_yields_nothing() {
        let prev = vec![sample("x", LinkKind::Ethernet, true, 0, 0)];
        let cur = vec![sample("x", LinkKind::Ethernet, true, 100, 100)];
        // Zero elapsed yields one zero rate per interface, not an empty vec:
        // the result stays index-aligned with `cur`.
        let r = rates_between(&prev, &cur, 0.0);
        assert_eq!(r.len(), cur.len());
        assert_eq!(r[0], Rate::default());
    }

    #[test]
    fn new_interface_gets_zero_rate() {
        let prev = vec![];
        let cur = vec![sample("x", LinkKind::Ethernet, true, 100, 100)];
        let r = rates_between(&prev, &cur, 1.0);
        assert_eq!(r[0], Rate::default());
    }

    #[test]
    fn totals_only_count_up_interfaces() {
        let samples = vec![
            sample("wlan0", LinkKind::Wifi, true, 0, 0),
            sample("eth0", LinkKind::Ethernet, false, 0, 0),
        ];
        let rates = vec![
            Rate { rx: 10.0, tx: 5.0 },
            Rate {
                rx: 999.0,
                tx: 999.0,
            },
        ];
        assert_eq!(totals(&samples, &rates), Rate { rx: 10.0, tx: 5.0 });
    }

    #[test]
    fn primary_prefers_vpn_then_wifi_then_ethernet() {
        let samples = vec![
            sample("eth0", LinkKind::Ethernet, true, 0, 0),
            sample("wlan0", LinkKind::Wifi, true, 0, 0),
            sample("tun0", LinkKind::Vpn, true, 0, 0),
        ];
        assert_eq!(primary_interface(&samples).unwrap().name, "tun0");

        let samples = vec![
            sample("eth0", LinkKind::Ethernet, true, 0, 0),
            sample("wlan0", LinkKind::Wifi, true, 0, 0),
        ];
        assert_eq!(primary_interface(&samples).unwrap().name, "wlan0");

        let samples = vec![sample("eth0", LinkKind::Ethernet, true, 0, 0)];
        assert_eq!(primary_interface(&samples).unwrap().name, "eth0");
    }

    #[test]
    fn primary_none_when_all_down() {
        let samples = vec![sample("eth0", LinkKind::Ethernet, false, 0, 0)];
        assert!(primary_interface(&samples).is_none());
    }

    #[test]
    fn state_prefers_os_answer() {
        let up = vec![sample("wlan0", LinkKind::Wifi, true, 0, 0)];
        assert_eq!(resolve_state(Some(false), &up), Connectivity::Offline);
        assert_eq!(resolve_state(Some(true), &[]), Connectivity::Online);
    }

    #[test]
    fn state_falls_back_to_link_state() {
        let up = vec![sample("wlan0", LinkKind::Wifi, true, 0, 0)];
        let down = vec![sample("wlan0", LinkKind::Wifi, false, 0, 0)];
        assert_eq!(resolve_state(None, &up), Connectivity::Online);
        assert_eq!(resolve_state(None, &down), Connectivity::Offline);
    }

    #[test]
    fn rate_formatting() {
        assert_eq!(format_rate(0.0, false), "0 B/s");
        assert_eq!(format_rate(1024.0, false), "1.0 KB/s");
        assert_eq!(format_rate(1.5 * 1024.0 * 1024.0, false), "1.5 MB/s");
        assert_eq!(format_rate(125_000.0, true), "1.0 Mbps");
        assert_eq!(format_rate(150.0 * 1024.0 * 1024.0, false), "150 MB/s");
    }

    #[test]
    fn byte_formatting() {
        assert_eq!(format_bytes(2048.0), "2.0 KB");
        assert_eq!(format_bytes(0.0), "0 B");
    }

    #[test]
    fn rates_between_into_reuses_buffer() {
        let prev = vec![sample("wlan0", LinkKind::Wifi, true, 1000, 2000)];
        let cur = vec![sample("wlan0", LinkKind::Wifi, true, 3000, 2500)];
        let mut out = Vec::with_capacity(8);
        rates_between_into(&prev, &cur, 2.0, &mut out);
        assert_eq!(
            out,
            vec![Rate {
                rx: 1000.0,
                tx: 250.0
            }]
        );
        let cap = out.capacity();
        // A second call reuses the same buffer, and a zero-elapsed call still
        // yields one zero rate per interface.
        rates_between_into(&prev, &cur, 0.0, &mut out);
        assert_eq!(out, vec![Rate::default()]);
        assert_eq!(out.capacity(), cap);
    }

    #[test]
    fn history_wraps_in_order() {
        // Push past capacity several times: series must stay oldest-to-newest
        // across the wrap boundary.
        let mut h = History::new(4);
        for i in 1..=10 {
            h.push(i as f64, i as f64 * 10.0);
        }
        let (rx, tx) = h.series();
        assert_eq!(rx, vec![7.0, 8.0, 9.0, 10.0]);
        assert_eq!(tx, vec![70.0, 80.0, 90.0, 100.0]);
        assert_eq!(h.len(), 4);
        assert_eq!(h.peak(), 100.0);
    }

    #[test]
    fn history_series_into_reuses_buffers() {
        let mut h = History::new(3);
        h.push(1.0, 2.0);
        h.push(3.0, 4.0);
        let mut rx = Vec::with_capacity(8);
        let mut tx = Vec::with_capacity(8);
        let n = h.series_into(&mut rx, &mut tx);
        assert_eq!(n, 2);
        assert_eq!(rx, vec![1.0, 3.0]);
        assert_eq!(tx, vec![2.0, 4.0]);
        let cap = rx.capacity();
        h.push(5.0, 6.0);
        h.series_into(&mut rx, &mut tx);
        assert_eq!(rx.capacity(), cap, "buffers keep their capacity");
    }

    #[test]
    fn history_keeps_last_n() {
        let mut h = History::new(3);
        h.push(1.0, 2.0);
        h.push(3.0, 4.0);
        h.push(5.0, 6.0);
        h.push(7.0, 8.0);
        let (rx, _) = h.series();
        assert_eq!(rx, vec![3.0, 5.0, 7.0]);
        assert_eq!(h.peak(), 8.0);
        h.clear();
        assert!(h.is_empty());
    }

    #[test]
    fn history_peak_forgets_overwritten_values() {
        let mut h = History::new(3);
        h.push(1000.0, 1000.0);
        h.push(1.0, 1.0);
        h.push(2.0, 2.0);
        h.push(3.0, 3.0);
        assert_eq!(h.peak(), 3.0);
    }

    #[test]
    fn non_finite_elapsed_yields_zero_rates() {
        let prev = vec![sample("x", LinkKind::Ethernet, true, 0, 0)];
        let cur = vec![sample("x", LinkKind::Ethernet, true, 100, 100)];
        for elapsed in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0] {
            let r = rates_between(&prev, &cur, elapsed);
            assert_eq!(r, vec![Rate::default()], "elapsed={elapsed}");
        }
    }

    #[test]
    fn sorted_merge_matches_linear_lookup() {
        let prev = vec![
            sample("a", LinkKind::Ethernet, true, 100, 100),
            sample("b", LinkKind::Wifi, true, 200, 200),
            sample("d", LinkKind::Vpn, true, 400, 400),
        ];
        let cur = vec![
            sample("a", LinkKind::Ethernet, true, 200, 150),
            sample("c", LinkKind::Ethernet, true, 50, 50),
            sample("d", LinkKind::Vpn, true, 500, 300),
        ];
        let sorted = rates_between(&prev, &cur, 1.0);
        assert_eq!(sorted.len(), 3);
        assert_eq!(
            sorted[0],
            Rate {
                rx: 100.0,
                tx: 50.0
            }
        );
        assert_eq!(sorted[1], Rate::default());
        assert_eq!(sorted[2], Rate { rx: 100.0, tx: 0.0 });

        // Reverse order takes the unsorted fallback and must agree.
        let prev_rev: Vec<_> = prev.into_iter().rev().collect();
        let cur_rev: Vec<_> = cur.into_iter().rev().collect();
        let unsorted = rates_between(&prev_rev, &cur_rev, 1.0);
        assert_eq!(unsorted.len(), 3);
        assert_eq!(unsorted[0], sorted[2]);
        assert_eq!(unsorted[1], sorted[1]);
        assert_eq!(unsorted[2], sorted[0]);
    }

    #[test]
    fn panel_text_matches_gnome_format() {
        assert_eq!(panel_text(false, 1000.0, 2000.0), "Offline");
        assert_eq!(panel_text(true, 1024.0, 0.0), "↓ 1.0 KB/s  ↑ 0 B/s");
        assert_eq!(
            panel_text(true, 1.5 * 1024.0 * 1024.0, 2048.0),
            "↓ 1.5 MB/s  ↑ 2.0 KB/s"
        );
    }

    #[test]
    fn format_rate_guards_non_finite_input() {
        assert_eq!(format_rate(f64::NAN, false), "0 B/s");
        assert_eq!(format_rate(f64::INFINITY, false), "0 B/s");
        assert_eq!(format_rate(-10.0, false), "0 B/s");
    }

    #[test]
    fn panel_text_with_matches_gnome_settings() {
        assert_eq!(panel_text_with(false, 1024.0, 0.0, true, false), "Offline");
        assert_eq!(panel_text_with(true, 1024.0, 0.0, false, false), "");
        assert_eq!(
            panel_text_with(true, 125_000.0, 0.0, true, true),
            "↓ 1.0 Mbps  ↑ 0 bps"
        );
        assert_eq!(
            Settings::default(),
            Settings {
                use_bits: false,
                show_panel_rates: true,
                show_inactive: false,
            }
        );
    }

    #[test]
    fn session_label_matches_gnome() {
        assert_eq!(session_label(false, None), "No network connection");
        assert_eq!(session_label(true, None), "No active interface");
        let iface = sample("wlan0", LinkKind::Wifi, true, 0, 0);
        assert_eq!(session_label(true, Some(&iface)), "via wlan0 · Wi-Fi");
    }
}
