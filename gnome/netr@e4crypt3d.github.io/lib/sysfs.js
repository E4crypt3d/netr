// Reads interface facts from sysfs and /proc/net/dev. Kept separate from the
// sampler so the pure math stays testable.

import GLib from 'gi://GLib';
import Gio from 'gi://Gio';

import {
    parseProcNetDev, classifyInterface, isLinkUp, isIgnoredInterface,
} from './sampler.js';

const SYS_NET = '/sys/class/net';
const PROC_NET_DEV = '/proc/net/dev';

// One decoder reused for every file read: allocating a fresh TextDecoder per
// sysfs read was needless work on every tick.
const decoder = new TextDecoder();

function readText(path) {
    try {
        const [ok, bytes] = GLib.file_get_contents(path);
        if (!ok)
            return null;
        return decoder.decode(bytes).trim();
    } catch {
        return null;
    }
}

function readInt(path, fallback = 0) {
    const t = readText(path);
    if (t === null)
        return fallback;
    const n = Number.parseInt(t, 10);
    return Number.isFinite(n) ? n : fallback;
}

// Static facts about an interface that never change while it exists: its link
// kind. Reading them every second was five sysfs opens per interface per
// sample; caching them cuts that to two (operstate, carrier).
const kindCache = new Map();

function kindOf(name, base) {
    const cached = kindCache.get(name);
    if (cached !== undefined)
        return cached;
    const wireless = GLib.file_test(`${base}/wireless`, GLib.FileTest.EXISTS);
    const type = readInt(`${base}/type`, 1);
    const kind = classifyInterface(name, {wireless, type});
    kindCache.set(name, kind);
    return kind;
}

// One snapshot of every interface, joined with the byte counters from
// /proc/net/dev. The interface list comes from /proc/net/dev itself: it is
// the same set sysfs reports, and it saves a directory enumeration per sample.
// Interfaces with no counters (a downed NIC) are still listed so the popup can
// show them as down rather than hiding them.
export function readInterfaces() {
    const counters = parseProcNetDev(readText(PROC_NET_DEV) ?? '');
    const out = [];

    for (const [name, c] of counters) {
        const base = `${SYS_NET}/${name}`;
        const operstate = readText(`${base}/operstate`) ?? 'down';
        const carrier = readInt(`${base}/carrier`, 0);

        out.push({
            name,
            kind: kindOf(name, base),
            operstate,
            carrier,
            up: isLinkUp({operstate, carrier}),
            rx: c.rx,
            tx: c.tx,
        });
    }

    // Drop cached kinds for interfaces that have gone away, so a re-created
    // interface with a different type is classified fresh.
    if (kindCache.size > counters.size + 8) {
        for (const name of kindCache.keys()) {
            if (!counters.has(name))
                kindCache.delete(name);
        }
    }

    out.sort((a, b) => a.name.localeCompare(b.name));
    return out;
}

// One long-lived proxy for NetworkManager's global object. Null when
// NetworkManager is not running, so the caller falls back to link state.
export function createConnectivityProxy() {
    try {
        return Gio.DBusProxy.new_for_bus_sync(
            Gio.BusType.SYSTEM,
            Gio.DBusProxyFlags.DO_NOT_AUTO_START,
            null,
            'org.freedesktop.NetworkManager',
            '/org/freedesktop/NetworkManager',
            'org.freedesktop.NetworkManager',
            null
        );
    } catch {
        return null;
    }
}

// NetworkManager's own view of "can packets leave": 0 unknown, 1 none,
// 2 portal, 3 limited, 4 full. Read from the proxy cache, so it is free.
export function connectivityFromProxy(proxy) {
    if (!proxy)
        return null;
    try {
        const v = proxy.get_cached_property('Connectivity');
        return v ? v.get_uint32() : null;
    } catch {
        return null;
    }
}
