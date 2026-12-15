/* Netr — per-interface network speed for the GNOME top bar.
 *
 * Panel: link-state icon plus live download/upload rates, or an explicit
 * "Offline" state when nothing can leave the host.
 * Popup: current totals, a 60-second traffic graph, and one row per
 * interface with its kind, link state and rates.
 */

import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import St from 'gi://St';
import Clutter from 'gi://Clutter';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {
    ratesBetween, resolveState, formatRate, formatBytes, History,
    panelText, panelIconName,
} from './lib/sampler.js';
import {
    readInterfaces, createConnectivityProxy, connectivityFromProxy,
} from './lib/sysfs.js';

const KIND_LABEL = {
    wifi: 'Wi-Fi',
    ethernet: 'Ethernet',
    vpn: 'VPN',
};

// Panel colours, tuned for the dark shell; the `netr-light` class swaps in the
// light palette from stylesheet.css.
const COLORS = {
    dark: {rx: [0.34, 0.85, 0.55], tx: [0.36, 0.62, 0.98], grid: [1, 1, 1, 0.12]},
    light: {rx: [0.07, 0.50, 0.24], tx: [0.13, 0.42, 0.80], grid: [0, 0, 0, 0.12]},
};

// Only touch a style class when it actually changes. Every add/remove makes
// St recompute the style, and the tick used to do it per row per second
// whether or not the value had moved.
function setClass(actor, cls, on) {
    const has = actor.has_style_class_name(cls);
    if (on && !has)
        actor.add_style_class_name(cls);
    else if (!on && has)
        actor.remove_style_class_name(cls);
}

// Set a label's text only when it differs: assigning the same string still
// triggers a relayout in St.
function setText(label, text) {
    if (label.text !== text)
        label.text = text;
}

class NetrIndicator {
    constructor(extension) {
        this._extension = extension;
        this._settings = extension.getSettings();
        this._light = false;
        this._menuOpen = false;
        this._timerId = null;
        this._proxy = createConnectivityProxy();

        this._prev = new Map();
        this._prevUs = null;
        this._rates = new Map();
        this._interfaces = [];
        this._state = 'online';
        this._totalRx = 0;
        this._totalTx = 0;
        this._primary = null;
        this._history = new History(this._settings.get_int('history-seconds'));
        this._historyVersion = 0;
        this._drawnVersion = -1;

        this._button = new PanelMenu.Button(0.0, 'Netr', false);
        this._buildPanel();
        this._buildMenu();
        this._applyThemeVariant();

        Main.panel.addToStatusArea('netr', this._button, 0, 'right');

        this._stSettings = St.Settings.get();
        this._schemeSignals = [
            this._stSettings.connect('notify::color-scheme',
                () => this._applyThemeVariant()),
        ];
        try {
            this._schemeSignals.push(this._stSettings.connect(
                'notify::shell-color-scheme', () => this._applyThemeVariant()));
        } catch {
            // Older shell: color-scheme is the only signal that matters.
        }

        this._settingsSignals = [
            this._settings.connect('changed::use-bits', () => this._refresh()),
            this._settings.connect('changed::show-panel-rates', () => this._refresh()),
            this._settings.connect('changed::show-inactive', () => this._refresh()),
            this._settings.connect('changed::interval', () => this._restartTimer()),
        ];

        this._sample();
        this._restartTimer();
    }

    _restartTimer() {
        if (this._timerId) {
            GLib.source_remove(this._timerId);
            this._timerId = null;
        }
        const secs = Math.max(1, this._settings.get_int('interval'));
        this._timerId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, secs, () => {
            this._sample();
            return GLib.SOURCE_CONTINUE;
        });
    }

    destroy() {
        if (this._timerId) {
            GLib.source_remove(this._timerId);
            this._timerId = null;
        }
        if (this._schemeSignals && this._stSettings) {
            for (const id of this._schemeSignals)
                this._stSettings.disconnect(id);
        }
        this._schemeSignals = null;
        this._stSettings = null;
        if (this._settingsSignals) {
            for (const id of this._settingsSignals)
                this._settings.disconnect(id);
        }
        this._settingsSignals = null;
        this._button?.destroy();
        this._button = null;
        this._settings = null;
        this._proxy = null;
        this._interfaces = [];
        this._rates = new Map();
        this._prev = new Map();
    }

    // ---- panel -----------------------------------------------------------

    _buildPanel() {
        this._panelBox = new St.BoxLayout({
            style_class: 'netr-panel-box',
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._panelIcon = new St.Icon({
            icon_name: 'network-wireless-signal-good-symbolic',
            style_class: 'netr-panel-icon',
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._panelLabel = new St.Label({
            text: '—',
            style_class: 'netr-panel-label',
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._panelBox.add_child(this._panelIcon);
        this._panelBox.add_child(this._panelLabel);
        this._button.add_child(this._panelBox);
    }

    _renderPanel() {
        const online = this._state === 'online';
        const primary = this._primary;
        const kind = online && primary ? primary.kind : null;
        const iconName = panelIconName({online, kind});
        if (this._panelIcon.icon_name !== iconName)
            this._panelIcon.icon_name = iconName;
        setClass(this._panelIcon, 'netr-offline', !online);

        const bits = this._settings.get_boolean('use-bits');
        setText(this._panelLabel, panelText({
            online,
            rx: this._totalRx,
            tx: this._totalTx,
            bits,
            showRates: this._settings.get_boolean('show-panel-rates'),
        }));
        setClass(this._panelLabel, 'netr-offline', !online);
    }

    // ---- popup -----------------------------------------------------------

    _buildMenu() {
        this._button.menu.connect('open-state-changed', (_menu, open) => {
            this._menuOpen = open;
            if (open)
                this._refresh();
        });

        this._buildHeader();
        this._buildHero();
        this._buildGraph();
        this._buildInterfaces();

        this._button.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        this._bitsItem = new PopupMenu.PopupSwitchMenuItem(
            'Show rates in bits per second',
            this._settings.get_boolean('use-bits'));
        this._bitsItem.connect('toggled', (_i, s) => this._settings.set_boolean('use-bits', s));
        this._button.menu.addMenuItem(this._bitsItem);

        this._panelRatesItem = new PopupMenu.PopupSwitchMenuItem(
            'Show rates in the panel',
            this._settings.get_boolean('show-panel-rates'));
        this._panelRatesItem.connect('toggled', (_i, s) =>
            this._settings.set_boolean('show-panel-rates', s));
        this._button.menu.addMenuItem(this._panelRatesItem);

        this._inactiveItem = new PopupMenu.PopupSwitchMenuItem(
            'List down interfaces',
            this._settings.get_boolean('show-inactive'));
        this._inactiveItem.connect('toggled', (_i, s) =>
            this._settings.set_boolean('show-inactive', s));
        this._button.menu.addMenuItem(this._inactiveItem);
    }

    _section(styleClass) {
        const item = new PopupMenu.PopupBaseMenuItem({
            reactive: false,
            can_focus: false,
            style_class: 'netr-item',
        });
        const box = new St.BoxLayout({
            vertical: true,
            x_expand: true,
            style_class: styleClass,
        });
        item.add_child(box);
        this._button.menu.addMenuItem(item);
        return box;
    }

    _buildHeader() {
        const box = this._section('netr-header');
        const row = new St.BoxLayout({x_expand: true, style_class: 'netr-header-row'});

        const title = new St.Label({
            text: 'Netr',
            style_class: 'netr-title',
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
        });
        row.add_child(title);

        const badge = new St.BoxLayout({
            style_class: 'netr-badge',
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._dot = new St.Widget({
            style_class: 'netr-dot',
            y_align: Clutter.ActorAlign.CENTER,
        });
        badge.add_child(this._dot);
        this._badgeLabel = new St.Label({
            style_class: 'netr-badge-text',
            y_align: Clutter.ActorAlign.CENTER,
        });
        badge.add_child(this._badgeLabel);
        row.add_child(badge);
        box.add_child(row);
    }

    _buildHero() {
        const box = this._section('netr-hero');

        const rates = new St.BoxLayout({x_expand: true, style_class: 'netr-rates'});
        const rxCol = new St.BoxLayout({vertical: true, x_expand: true});
        rxCol.add_child(new St.Label({text: 'Download', style_class: 'netr-caption'}));
        this._rxValue = new St.Label({text: '—', style_class: 'netr-value'});
        rxCol.add_child(this._rxValue);
        rates.add_child(rxCol);

        const txCol = new St.BoxLayout({vertical: true, x_expand: true});
        txCol.add_child(new St.Label({text: 'Upload', style_class: 'netr-caption'}));
        this._txValue = new St.Label({text: '—', style_class: 'netr-value'});
        txCol.add_child(this._txValue);
        rates.add_child(txCol);
        box.add_child(rates);

        this._sessionLabel = new St.Label({style_class: 'netr-caption'});
        box.add_child(this._sessionLabel);
    }

    _buildGraph() {
        const box = this._section('netr-graph-box');
        this._area = new St.DrawingArea({
            style_class: 'netr-graph',
            x_expand: true,
        });
        this._area.connect('repaint', () => this._drawGraph());
        box.add_child(this._area);

        const legend = new St.BoxLayout({x_expand: true, style_class: 'netr-legend'});
        this._legendRx = new St.Label({style_class: 'netr-legend-rx', x_expand: true});
        this._legendTx = new St.Label({style_class: 'netr-legend-tx', x_expand: true});
        legend.add_child(this._legendRx);
        legend.add_child(this._legendTx);
        box.add_child(legend);
    }

    _buildInterfaces() {
        const box = this._section('netr-interfaces');
        this._ifaceCaption = new St.Label({style_class: 'netr-caption'});
        box.add_child(this._ifaceCaption);

        this._ifaceRows = [];
        for (let i = 0; i < 6; i++) {
            const row = new St.BoxLayout({x_expand: true, style_class: 'netr-iface-row'});
            const name = new St.Label({text: '', style_class: 'netr-iface-name', x_expand: true});
            const kind = new St.Label({text: '', style_class: 'netr-iface-kind'});
            const rate = new St.Label({text: '', style_class: 'netr-iface-rate'});
            row.add_child(name);
            row.add_child(kind);
            row.add_child(rate);
            box.add_child(row);
            this._ifaceRows.push({row, name, kind, rate});
        }
    }

    // ---- sampling --------------------------------------------------------

    _sample() {
        if (!this._button)
            return;

        const nowUs = GLib.get_monotonic_time();
        const elapsed = this._prevUs === null ? 0 : (nowUs - this._prevUs) / 1e6;

        const current = new Map();
        const interfaces = readInterfaces();
        for (const iface of interfaces)
            current.set(iface.name, {rx: iface.rx, tx: iface.tx});

        if (elapsed > 0)
            this._rates = ratesBetween(this._prev, current, elapsed);
        else
            this._rates = new Map();

        this._interfaces = interfaces;
        this._prev = current;
        this._prevUs = nowUs;

        const anyLinkUp = interfaces.some(i => i.up && !i.name.startsWith('lo'));
        const connectivity = connectivityFromProxy(this._proxy);
        this._state = resolveState({connectivity, anyLinkUp});

        // Totals and the primary interface are derived from the sample, so
        // compute them once here and let the panel and popup reuse them.
        const {rx, tx} = this._totals();
        this._totalRx = rx;
        this._totalTx = tx;
        this._primary = this._primaryInterface();

        // History only advances while online; an offline stretch should not
        // draw a flat line that looks like "no traffic".
        if (this._state === 'online' && elapsed > 0) {
            this._history.push(rx, tx);
            this._historyVersion++;
        }

        this._refresh();

        if (GLib.getenv('NETR_DEBUG')) {
            const primary = this._primary;
            log(`netr: state=${this._state} primary=${primary?.name ?? '-'} ` +
                `rx=${Math.round(rx)} tx=${Math.round(tx)} panel="${this._panelLabel.text}" ` +
                `ifaces=${interfaces.map(i => `${i.name}:${i.kind}:${i.up ? 'up' : 'down'}`).join(',')}`);
        }
    }

    _totals() {
        let rx = 0, tx = 0;
        for (const iface of this._interfaces) {
            if (!iface.up)
                continue;
            const r = this._rates.get(iface.name);
            if (!r)
                continue;
            rx += r.rx;
            tx += r.tx;
        }
        return {rx, tx};
    }

    _primaryInterface() {
        // Prefer a VPN when one is up (it is the path traffic actually takes),
        // then Wi-Fi, then Ethernet.
        const up = this._interfaces.filter(i => i.up);
        for (const kind of ['vpn', 'wifi', 'ethernet']) {
            const found = up.find(i => i.kind === kind);
            if (found)
                return found;
        }
        return up[0] ?? null;
    }

    _refresh() {
        if (!this._button)
            return;

        this._renderPanel();

        if (!this._menuOpen)
            return;

        const online = this._state === 'online';
        const bits = this._settings.get_boolean('use-bits');
        const rx = this._totalRx;
        const tx = this._totalTx;

        // Header badge.
        setClass(this._dot, 'netr-dot-online', online);
        setClass(this._dot, 'netr-dot-offline', !online);
        setText(this._badgeLabel, online ? 'Online' : 'Offline');

        // Hero.
        setText(this._rxValue, online ? formatRate(rx, {bits}) : '—');
        setText(this._txValue, online ? formatRate(tx, {bits}) : '—');
        const primary = this._primary;
        setText(this._sessionLabel, online
            ? (primary ? `via ${primary.name} · ${KIND_LABEL[primary.kind] ?? primary.kind}` : 'No active interface')
            : 'No network connection');

        // Graph. Repainted only when the history moved; a settings change or
        // theme flip does not need a new curve.
        if (this._historyVersion !== this._drawnVersion) {
            this._drawnVersion = this._historyVersion;
            this._area.queue_repaint();
        }
        const peak = this._history.peak();
        setText(this._legendRx, `↓ peak ${formatRate(peak, {bits})}`);
        setText(this._legendTx, `↑ ${formatRate(tx, {bits})}`);

        // Interfaces.
        const showInactive = this._settings.get_boolean('show-inactive');
        const listed = this._interfaces.filter(i =>
            i.name !== 'lo' && (showInactive || i.up));
        setText(this._ifaceCaption, `Interfaces · ${listed.length}`);
        this._ifaceRows.forEach((row, i) => {
            const iface = listed[i];
            if (!iface) {
                row.row.visible = false;
                return;
            }
            row.row.visible = true;
            setText(row.name, iface.name);
            setText(row.kind, iface.up
                ? (KIND_LABEL[iface.kind] ?? iface.kind)
                : 'down');
            const r = this._rates.get(iface.name);
            setText(row.rate, iface.up && r
                ? `↓ ${formatRate(r.rx, {bits})}  ↑ ${formatRate(r.tx, {bits})}`
                : '—');
            setClass(row.row, 'netr-iface-down', !iface.up);
        });
    }

    _drawGraph() {
        const cr = this._area.get_context();
        const [width, height] = this._area.get_surface_size();
        if (width <= 0 || height <= 0) {
            cr.$dispose();
            return;
        }

        const palette = this._light ? COLORS.light : COLORS.dark;
        const {rx, tx} = this._history.series();
        const n = rx.length;

        // Baseline.
        cr.setSourceRGBA(...palette.grid);
        cr.rectangle(0, height - 1, width, 1);
        cr.fill();

        if (n < 2) {
            cr.$dispose();
            return;
        }

        const peak = Math.max(1, this._history.peak());
        const stepX = width / (n - 1);

        const drawSeries = (values, color) => {
            cr.setSourceRGBA(color[0], color[1], color[2], 0.95);
            cr.setLineWidth(1.5);
            cr.moveTo(0, height - (values[0] / peak) * (height - 2));
            for (let i = 1; i < n; i++)
                cr.lineTo(i * stepX, height - (values[i] / peak) * (height - 2));
            cr.stroke();
        };

        drawSeries(rx, palette.rx);
        drawSeries(tx, palette.tx);
        cr.$dispose();
    }

    // ---- theme -----------------------------------------------------------

    _applyThemeVariant() {
        if (!this._button)
            return;
        this._light = Main.getStyleVariant() === 'light';
        const actors = [this._button, this._button.menu?.actor];
        for (const actor of actors.filter(a => a)) {
            actor.remove_style_class_name('netr-light');
            if (this._light)
                actor.add_style_class_name('netr-light');
        }
        this._area?.queue_repaint();
        this._refresh();
    }
}

export default class NetrExtension extends Extension {
    enable() {
        this._indicator = new NetrIndicator(this);
    }

    disable() {
        this._indicator?.destroy();
        this._indicator = null;
    }
}
