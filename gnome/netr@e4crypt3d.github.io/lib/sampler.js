// Pure sampling logic for Netr. No GNOME imports here so it can be unit
// tested under plain gjs.

// Interfaces that are never "the network" the user cares about. VPN-ish names
// (tun, tap, wg, ppp) are deliberately NOT ignored: they are real traffic.
export const IGNORED_PREFIXES = [
    'lo', 'docker', 'br-', 'veth', 'virbr', 'vboxnet', 'dummy', 'ifb',
];

export function isIgnoredInterface(name) {
    return IGNORED_PREFIXES.some(p => name === p || name.startsWith(p));
}

// Parse /proc/net/dev into a flat map: name -> {rx, tx} in bytes.
// Layout: "iface: rx_bytes rx_packets ... tx_bytes ..." with 8 fields each side.
export function parseProcNetDev(text) {
    const out = new Map();
    const lines = text.split('\n');
    for (let i = 2; i < lines.length; i++) {
        const line = lines[i];
        const colon = line.indexOf(':');
        if (colon < 0)
            continue;
        const name = line.slice(0, colon).trim();
        if (!name || isIgnoredInterface(name))
            continue;
        const f = line.slice(colon + 1).trim().split(/\s+/);
        const rx = Number(f[0]);
        const tx = Number(f[8]);
        if (!Number.isFinite(rx) || !Number.isFinite(tx))
            continue;
        out.set(name, {rx, tx});
    }
    return out;
}

// Bytes/sec between two samples. Counters reset when an interface goes away,
// so a negative delta clamps to zero instead of flashing a huge negative rate.
export function ratesBetween(prev, cur, elapsedSec) {
    const out = new Map();
    if (!(elapsedSec > 0))
        return out;
    for (const [name, c] of cur) {
        const p = prev.get(name);
        const rx = p ? Math.max(0, c.rx - p.rx) / elapsedSec : 0;
        const tx = p ? Math.max(0, c.tx - p.tx) / elapsedSec : 0;
        out.set(name, {rx, tx});
    }
    return out;
}

// What kind of link is this? sysfs facts only, no NetworkManager needed.
//   wireless: /sys/class/net/<if>/wireless exists
//   vpn:      tun/tap/wg/ppp/ipsec style names, or ARPHRD_NONE (65534)
//   ethernet: everything else that carries traffic
export function classifyInterface(name, {wireless = false, type = 1} = {}) {
    if (wireless)
        return 'wifi';
    if (/^(tun|tap|wg|ppp|ipsec|nordlynx|tailscale|utun)/.test(name) || type === 65534)
        return 'vpn';
    return 'ethernet';
}

// A link is "up" when it has carrier and is not administratively down.
// operstate is 'up' or 'unknown' for links that work (tun, wg); 'down' for
// a cable with nothing on the other end.
//
// `flags` is optional: sysfs `carrier` already reads 0 for an administratively
// down interface, so the common path needs only operstate and carrier.
export function isLinkUp({operstate = 'down', carrier = 0, flags = null} = {}) {
    if (flags !== null && (flags & 0x1) === 0)
        return false;
    if (carrier === 1)
        return true;
    return operstate === 'up' || operstate === 'unknown';
}

// NetworkManager Connectivity: 0 unknown, 1 none, 2 portal, 3 limited,
// 4 full, 5 full (newer). Anything >= 2 means packets can leave the host.
export function connectivityIsOnline(connectivity) {
    return connectivity >= 2;
}

// Decide the overall state. NetworkManager is authoritative when it answered;
// otherwise fall back to "does any real interface have carrier".
export function resolveState({connectivity = null, anyLinkUp = false} = {}) {
    if (connectivity !== null)
        return connectivityIsOnline(connectivity) ? 'online' : 'offline';
    return anyLinkUp ? 'online' : 'offline';
}

// Panel label text. Offline is an explicit word, never a zero rate: a user
// who sees "0 B/s" cannot tell a quiet link from a dead one.
export function panelText({online, rx = 0, tx = 0, bits = false, showRates = true}) {
    if (!online)
        return 'Offline';
    if (!showRates)
        return '';
    return `↓ ${formatRate(rx, {bits})}  ↑ ${formatRate(tx, {bits})}`;
}

// Panel icon name for the current state and primary link kind.
export function panelIconName({online, kind = null}) {
    if (!online)
        return 'network-offline-symbolic';
    switch (kind) {
    case 'wifi':
        return 'network-wireless-signal-good-symbolic';
    case 'vpn':
        return 'network-vpn-symbolic';
    case 'ethernet':
        return 'network-wired-symbolic';
    default:
        return 'network-offline-symbolic';
    }
}

// Human-readable rate. Bytes or bits, 1024 vs 1000, one decimal under 100.
export function formatRate(bytesPerSec, {bits = false} = {}) {
    let v = bits ? bytesPerSec * 8 : bytesPerSec;
    const div = bits ? 1000 : 1024;
    const units = bits
        ? ['bps', 'Kbps', 'Mbps', 'Gbps']
        : ['B/s', 'KB/s', 'MB/s', 'GB/s'];
    let i = 0;
    while (v >= div && i < units.length - 1) {
        v /= div;
        i++;
    }
    const decimals = v >= 100 || i === 0 ? 0 : 1;
    return `${v.toFixed(decimals)} ${units[i]}`;
}

export function formatBytes(bytes) {
    let v = bytes;
    const units = ['B', 'KB', 'MB', 'GB', 'TB'];
    let i = 0;
    while (v >= 1024 && i < units.length - 1) {
        v /= 1024;
        i++;
    }
    return `${v.toFixed(v >= 100 || i === 0 ? 0 : 1)} ${units[i]}`;
}

// Ring buffer for the sparkline. Fixed capacity, no allocation per push.
export class History {
    constructor(capacity = 60) {
        this.capacity = capacity;
        this.rx = new Float64Array(capacity);
        this.tx = new Float64Array(capacity);
        this.count = 0;
        this.head = 0;
    }

    push(rx, tx) {
        this.rx[this.head] = rx;
        this.tx[this.head] = tx;
        this.head = (this.head + 1) % this.capacity;
        if (this.count < this.capacity)
            this.count++;
    }

    // Oldest -> newest, as plain arrays for the drawing code.
    series() {
        const rx = new Array(this.count);
        const tx = new Array(this.count);
        this.seriesInto(rx, tx);
        return {rx, tx};
    }

    // Oldest -> newest into caller-owned arrays, so the per-frame draw path
    // does not allocate a pair of arrays every repaint.
    seriesInto(rx, tx) {
        const start = (this.head - this.count + this.capacity) % this.capacity;
        for (let i = 0; i < this.count; i++) {
            const idx = (start + i) % this.capacity;
            rx[i] = this.rx[idx];
            tx[i] = this.tx[idx];
        }
        rx.length = this.count;
        tx.length = this.count;
        return {rx, tx};
    }

    peak() {
        let m = 0;
        for (let i = 0; i < this.count; i++)
            m = Math.max(m, this.rx[i], this.tx[i]);
        return m;
    }

    clear() {
        this.count = 0;
        this.head = 0;
    }
}
