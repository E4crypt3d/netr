// Run: gjs -m gnome/tests/sampler.test.js
import {
    parseProcNetDev, ratesBetween, classifyInterface, isLinkUp,
    connectivityIsOnline, resolveState, formatRate, formatBytes, History,
    isIgnoredInterface, panelText, panelIconName,
} from '../netr@e4crypt3d.github.io/lib/sampler.js';

let pass = 0, fail = 0;
function check(name, cond, got) {
    if (cond) { pass++; }
    else { fail++; print(`FAIL ${name}${got !== undefined ? ` (got ${JSON.stringify(got)})` : ''}`); }
}

const SAMPLE = `Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 70034102   65769    0    0    0     0          0         0 70034102   65769    0    0    0     0       0          0
wlp0s20f3: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0
docker0: 500 5 0 0 0 0 0 0 600 6 0 0 0 0 0 0
  us1: 300 3 0 0 0 0 0 0 400 4 0 0 0 0 0 0
`;

const parsed = parseProcNetDev(SAMPLE);
check('lo ignored', !parsed.has('lo'));
check('docker ignored', !parsed.has('docker0'));
check('wifi parsed rx', parsed.get('wlp0s20f3')?.rx === 1000, parsed.get('wlp0s20f3'));
check('wifi parsed tx', parsed.get('wlp0s20f3')?.tx === 2000);
check('vpn parsed', parsed.get('us1')?.rx === 300);
check('ignored prefix br-', isIgnoredInterface('br-11d99d'));
check('not ignored tun', !isIgnoredInterface('tun0'));

// rates
const prev = new Map([['wlp0s20f3', {rx: 1000, tx: 2000}]]);
const cur = new Map([['wlp0s20f3', {rx: 3000, tx: 2500}]]);
const r = ratesBetween(prev, cur, 2);
check('rx rate', r.get('wlp0s20f3').rx === 1000, r.get('wlp0s20f3'));
check('tx rate', r.get('wlp0s20f3').tx === 250);
// counter reset clamps
const reset = ratesBetween(new Map([['x', {rx: 5000, tx: 5000}]]), new Map([['x', {rx: 10, tx: 20}]]), 1);
check('reset clamps rx', reset.get('x').rx === 0);
check('reset clamps tx', reset.get('x').tx === 0);
check('zero elapsed -> empty', ratesBetween(prev, cur, 0).size === 0);

// classification
check('wifi', classifyInterface('wlp0s20f3', {wireless: true}) === 'wifi');
check('ethernet', classifyInterface('enp2s0', {wireless: false, type: 1}) === 'ethernet');
check('vpn by name', classifyInterface('wg0') === 'vpn');
check('vpn by type', classifyInterface('us1', {type: 65534}) === 'vpn');

// link up
check('up carrier', isLinkUp({operstate: 'up', carrier: 1, flags: 0x1003}));
check('down no carrier', !isLinkUp({operstate: 'down', carrier: 0, flags: 0x1002}));
check('admin down', !isLinkUp({operstate: 'up', carrier: 1, flags: 0x1002}));
check('unknown operstate with carrier', isLinkUp({operstate: 'unknown', carrier: 1, flags: 0x1003}));

// connectivity
check('conn 4 online', connectivityIsOnline(4));
check('conn 3 limited online', connectivityIsOnline(3));
check('conn 1 offline', !connectivityIsOnline(1));
check('conn 0 offline', !connectivityIsOnline(0));
check('resolve online', resolveState({connectivity: 4, anyLinkUp: true}) === 'online');
check('resolve offline from nm', resolveState({connectivity: 1, anyLinkUp: true}) === 'offline');
check('resolve fallback up', resolveState({connectivity: null, anyLinkUp: true}) === 'online');
check('resolve fallback down', resolveState({connectivity: null, anyLinkUp: false}) === 'offline');

// formatting
check('rate 0', formatRate(0) === '0 B/s', formatRate(0));
check('rate 1024', formatRate(1024) === '1.0 KB/s', formatRate(1024));
check('rate 1.5MB', formatRate(1.5 * 1024 * 1024) === '1.5 MB/s', formatRate(1.5 * 1024 * 1024));
check('rate bits', formatRate(125000, {bits: true}) === '1.0 Mbps', formatRate(125000, {bits: true}));
check('rate big', formatRate(150 * 1024 * 1024) === '150 MB/s', formatRate(150 * 1024 * 1024));
check('bytes', formatBytes(2048) === '2.0 KB', formatBytes(2048));

// history ring
const h = new History(3);
h.push(1, 2); h.push(3, 4); h.push(5, 6); h.push(7, 8);
const s = h.series();
check('history keeps last 3', s.rx.length === 3 && s.rx[0] === 3 && s.rx[2] === 7, s.rx);
check('history peak', h.peak() === 8, h.peak());
h.clear();
check('history clear', h.count === 0);

// seriesInto reuses caller-owned buffers instead of allocating fresh arrays.
const hb = new History(3);
const rxA = [], txA = [];
hb.push(1, 2); hb.push(3, 4);
hb.seriesInto(rxA, txA);
check('seriesInto values', rxA.length === 2 && rxA[1] === 3 && txA[1] === 4);
hb.push(5, 6); hb.push(7, 8);
hb.seriesInto(rxA, txA);
check('seriesInto wraps into same arrays',
    rxA.length === 3 && rxA[0] === 3 && rxA[2] === 7 && txA[0] === 4);

// panel text and icon: offline is an explicit word, not a zero rate
check('panel offline', panelText({online: false, rx: 500, tx: 500}) === 'Offline',
    panelText({online: false, rx: 500, tx: 500}));
check('panel online rates', panelText({online: true, rx: 1024, tx: 0}) === '↓ 1.0 KB/s  ↑ 0 B/s',
    panelText({online: true, rx: 1024, tx: 0}));
check('panel online no rates', panelText({online: true, rx: 1024, tx: 0, showRates: false}) === '');
check('panel offline beats showRates', panelText({online: false, showRates: false}) === 'Offline');
check('panel bits', panelText({online: true, rx: 125000, tx: 0, bits: true}) === '↓ 1.0 Mbps  ↑ 0 bps',
    panelText({online: true, rx: 125000, tx: 0, bits: true}));
check('icon offline', panelIconName({online: false, kind: 'wifi'}) === 'network-offline-symbolic');
check('icon wifi', panelIconName({online: true, kind: 'wifi'}) === 'network-wireless-signal-good-symbolic');
check('icon vpn', panelIconName({online: true, kind: 'vpn'}) === 'network-vpn-symbolic');
check('icon ethernet', panelIconName({online: true, kind: 'ethernet'}) === 'network-wired-symbolic');
check('icon unknown kind', panelIconName({online: true, kind: null}) === 'network-offline-symbolic');

print(`\n${pass} passed, ${fail} failed`);
if (fail > 0) imports.system.exit(1);
