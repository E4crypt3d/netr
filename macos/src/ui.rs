//! macOS menu bar item and popover, all AppKit through objc2.
//!
//! The status item shows a link-state icon and the live rate (or "Offline");
//! clicking it opens a popover that mirrors the GNOME extension: hero rates,
//! session line, 60-second graph with legend, interface list and the same
//! three option switches. Right-click opens the Start at Login / Quit menu.

#![cfg(target_os = "macos")]

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSStringDrawing;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBezierPath, NSCellImagePosition, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventMask, NSEventType, NSFont,
    NSImage, NSMenu, NSMenuItem, NSPopover, NSPopoverBehavior, NSStatusBar, NSStatusItem, NSView,
    NSViewController,
};
use objc2_foundation::{
    NSDictionary, NSObject, NSPoint, NSRect, NSRectEdge, NSRunLoop, NSRunLoopCommonModes, NSSize,
    NSString, NSTimer, NSUserDefaults,
};

use netr_macos::core::{
    format_rate, panel_text_with, primary_interface, rates_between_into, resolve_state,
    session_label, totals, Connectivity, History, InterfaceSample, LinkKind, Rate, Settings,
};
use netr_macos::update;

const VERSION: &str = env!("CARGO_PKG_VERSION");

// Popup layout shared with the Windows port and matched to the GNOME popup.
const POPUP_W: f64 = 360.0;
const POPUP_H: f64 = 484.0;
const PAD: f64 = 16.0;
const COL2: f64 = 188.0;
const GRAPH_TOP: f64 = 120.0;
const GRAPH_H: f64 = 70.0;
const IFC_TOP: f64 = 236.0;
const IFC_ROW_H: f64 = 22.0;
const IFC_MAX: usize = 6;
const SEP_Y: f64 = 378.0;
const TOGGLE_TOP: f64 = 388.0;
const TOGGLE_H: f64 = 28.0;
const TOGGLE_LABELS: [&str; 3] = [
    "Show rates in bits per second",
    "Show rates in the panel",
    "List down interfaces",
];
const UPDATE_PILL_H: f64 = 20.0;
const UPDATE_PILL_Y: f64 = 15.0;

enum UpdateResult {
    UpToDate,
    Updated { version: String, staged: PathBuf },
    Failed,
}

static UPDATE_RESULT: Mutex<Option<UpdateResult>> = Mutex::new(None);

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn idle_update_line() -> String {
    format!("v{VERSION} ↻")
}

fn status_update_line(status: &str) -> String {
    format!("v{VERSION} · {status}")
}

fn progress_update_line(next: &str) -> String {
    format!("v{VERSION} → v{next}…")
}

fn load_settings() -> Settings {
    let defaults = NSUserDefaults::standardUserDefaults();
    Settings {
        use_bits: defaults.boolForKey(&NSString::from_str("useBits")),
        // Stored inverted so an absent key means "show rates".
        show_panel_rates: !defaults.boolForKey(&NSString::from_str("hidePanelRates")),
        show_inactive: defaults.boolForKey(&NSString::from_str("showInactive")),
    }
}

fn save_settings(settings: &Settings) {
    let defaults = NSUserDefaults::standardUserDefaults();
    defaults.setBool_forKey(settings.use_bits, &NSString::from_str("useBits"));
    defaults.setBool_forKey(
        !settings.show_panel_rates,
        &NSString::from_str("hidePanelRates"),
    );
    defaults.setBool_forKey(settings.show_inactive, &NSString::from_str("showInactive"));
}

struct AppState {
    samples: Vec<InterfaceSample>,
    prev: Vec<InterfaceSample>,
    rates: Vec<Rate>,
    prev_tick: Option<std::time::Instant>,
    state: Connectivity,
    total: Rate,
    history: History,
    autostart: bool,
    settings: Settings,
    /// Tiny header line showing the version and update status.
    update_line: String,
    update_busy: bool,
    /// True when the user asked for this check (or clicked while the
    /// background check was already running), so the result is shown.
    update_manual: bool,
    last_update_check: i64,
    update_poll_timer: Option<Retained<NSTimer>>,
    exe: String,
    last_panel_key: Option<(bool, u64, u64, bool, bool)>,
    status_item: Option<Retained<NSStatusItem>>,
    popover: Option<Retained<NSPopover>>,
    card: Option<Retained<CardView>>,
    controller: Option<Retained<NSViewController>>,
    target: Option<Retained<Target>>,
    timer: Option<Retained<NSTimer>>,
    context_menu: Option<Retained<NSMenu>>,
    menu_autostart: Option<Retained<NSMenuItem>>,
    // Fonts and colours built once and reused on every draw. Creating them
    // per string was the bulk of the card's paint cost.
    font_title: Retained<NSFont>,
    font_value: Retained<NSFont>,
    font_body: Retained<NSFont>,
    font_small: Retained<NSFont>,
    col_rx: Retained<NSColor>,
    col_tx: Retained<NSColor>,
    col_sep: Retained<NSColor>,
    col_switch_on: Retained<NSColor>,
    col_switch_off: Retained<NSColor>,
    col_knob: Retained<NSColor>,
    col_green: Retained<NSColor>,
    col_red: Retained<NSColor>,
    col_pill: Retained<NSColor>,
    // Scratch buffers for the graph, reused across draws.
    graph_rx: Vec<f64>,
    graph_tx: Vec<f64>,
    last_title: String,
    last_icon: String,
}

impl AppState {
    fn new() -> Self {
        let defaults = NSUserDefaults::standardUserDefaults();
        let last_update_check = defaults.integerForKey(&NSString::from_str("LastUpdateCheck")) as i64;
        Self {
            samples: Vec::new(),
            prev: Vec::new(),
            rates: Vec::new(),
            prev_tick: None,
            state: Connectivity::Online,
            total: Rate::default(),
            history: History::new(60),
            autostart: crate::startup::is_enabled(),
            settings: load_settings(),
            update_line: idle_update_line(),
            update_busy: false,
            update_manual: false,
            last_update_check,
            update_poll_timer: None,
            exe: std::env::current_exe()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            last_panel_key: None,
            status_item: None,
            popover: None,
            card: None,
            controller: None,
            target: None,
            timer: None,
            context_menu: None,
            menu_autostart: None,
            font_title: NSFont::boldSystemFontOfSize(18.0),
            font_value: NSFont::boldSystemFontOfSize(20.0),
            font_body: NSFont::systemFontOfSize(13.0),
            font_small: NSFont::systemFontOfSize(11.0),
            col_rx: rgb(0.34, 0.85, 0.55, 0.95),
            col_tx: rgb(0.36, 0.62, 0.98, 0.95),
            col_sep: rgb(0.23, 0.23, 0.23, 1.0),
            col_switch_on: rgb(0.208, 0.518, 0.894, 1.0),
            col_switch_off: rgb(0.353, 0.353, 0.353, 1.0),
            col_knob: rgb(1.0, 1.0, 1.0, 1.0),
            col_green: NSColor::systemGreenColor(),
            col_red: NSColor::systemRedColor(),
            col_pill: NSColor::quaternaryLabelColor(),
            graph_rx: Vec::with_capacity(64),
            graph_tx: Vec::with_capacity(64),
            last_title: String::new(),
            last_icon: String::new(),
        }
    }

    fn sample(&mut self) {
        let now = std::time::Instant::now();
        let elapsed = self
            .prev_tick
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);

        let cur = crate::net::read_interfaces();
        // Reuse the rates buffer: after the first sample the steady state
        // allocates nothing here.
        rates_between_into(&self.prev, &cur, elapsed, &mut self.rates);
        // Move the previous sample into `prev` instead of cloning the new one.
        self.prev = std::mem::replace(&mut self.samples, cur);
        self.prev_tick = Some(now);

        let online = crate::net::is_online(&self.samples);
        self.state = resolve_state(Some(online), &self.samples);
        self.total = totals(&self.samples, &self.rates);

        if self.state == Connectivity::Online && elapsed > 0.0 && elapsed.is_finite() {
            self.history.push(self.total.rx, self.total.tx);
        }
    }

    fn panel_text(&self) -> String {
        panel_text_with(
            self.state == Connectivity::Online,
            self.total.rx,
            self.total.tx,
            self.settings.use_bits,
            self.settings.show_panel_rates,
        )
    }

    /// SF Symbol for the current link state, matching the GNOME panel icon.
    fn icon_symbol(&self) -> &'static str {
        if self.state == Connectivity::Offline {
            return "wifi.slash";
        }
        match primary_interface(&self.samples).map(|i| i.kind) {
            Some(LinkKind::Wifi) => "wifi",
            Some(LinkKind::Vpn) => "lock.shield",
            Some(LinkKind::Ethernet) | Some(LinkKind::Other) => "network",
            None => "wifi.slash",
        }
    }

    fn refresh(&mut self) {
        let panel_key = (
            self.state == Connectivity::Online,
            self.total.rx.to_bits(),
            self.total.tx.to_bits(),
            self.settings.use_bits,
            self.settings.show_panel_rates,
        );
        if let Some(item) = &self.status_item {
            if let Some(button) = item.button(unsafe { MainThreadMarker::new_unchecked() }) {
                // Skip formatting the panel text when none of its inputs moved:
                // a quiet link would otherwise allocate a string every second.
                if self.last_panel_key != Some(panel_key) {
                    self.last_panel_key = Some(panel_key);
                    let title = self.panel_text();
                    // Only set the title when it changed: assigning the same
                    // string still relayouts the status item.
                    if self.last_title != title {
                        button.setTitle(&NSString::from_str(&title));
                        self.last_title = title;
                    }
                }
                let symbol = self.icon_symbol();
                if self.last_icon != symbol {
                    if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                        &NSString::from_str(symbol),
                        Some(&NSString::from_str("Netr network status")),
                    ) {
                        image.setTemplate(true);
                        button.setImage(Some(&*image));
                        button.setImagePosition(NSCellImagePosition::ImageLeft);
                    }
                    self.last_icon = symbol.to_string();
                }
            }
        }
        // The card is only visible while the popover is shown; redrawing a
        // hidden view every second is wasted work.
        if let Some(card) = &self.card {
            if let Some(popover) = &self.popover {
                if popover.isShown() {
                    card.setNeedsDisplay(true);
                }
            }
        }
    }

    /// Flip one of the three GNOME-parity switches, persist it and refresh
    /// the menu bar item and open card immediately.
    fn toggle_setting(&mut self, index: usize) {
        match index {
            0 => self.settings.use_bits = !self.settings.use_bits,
            1 => self.settings.show_panel_rates = !self.settings.show_panel_rates,
            2 => self.settings.show_inactive = !self.settings.show_inactive,
            _ => return,
        }
        save_settings(&self.settings);
        self.refresh();
    }

    fn maybe_start_update_check(&mut self) {
        let now = now_secs();
        if !self.update_busy
            && update::check_due(now, self.last_update_check, update::CHECK_INTERVAL_SECS)
        {
            self.start_update_check(false);
        }
    }

    fn handle_update_click(&mut self) {
        if self.update_busy {
            self.update_manual = true;
            if self.update_line == idle_update_line() {
                self.update_line = status_update_line("Checking…");
            }
        } else {
            self.start_update_check(true);
        }
        self.refresh();
    }

    fn start_update_check(&mut self, manual: bool) {
        if self.update_busy {
            if manual {
                self.update_manual = true;
            }
            return;
        }
        self.update_busy = true;
        self.update_manual = manual;
        if manual {
            self.update_line = status_update_line("Checking…");
        }
        std::thread::spawn(|| {
            let result = perform_update_check();
            if let Ok(mut slot) = UPDATE_RESULT.lock() {
                *slot = Some(result);
            }
        });
        if let Some(timer) = self.update_poll_timer.take() {
            timer.invalidate();
        }
        if let Some(target) = self.target.clone() {
            let timer = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    0.25,
                    &target,
                    sel!(updatePoll:),
                    None,
                    true,
                )
            };
            self.update_poll_timer = Some(timer);
        }
    }

    fn poll_update(&mut self) {
        let Some(result) = UPDATE_RESULT.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        if let Some(timer) = self.update_poll_timer.take() {
            timer.invalidate();
        }
        self.update_busy = false;
        let manual = self.update_manual;
        self.update_manual = false;
        let now = now_secs();
        self.last_update_check = now;
        let defaults = NSUserDefaults::standardUserDefaults();
        defaults.setInteger_forKey(now as isize, &NSString::from_str("LastUpdateCheck"));
        match result {
            UpdateResult::UpToDate => {
                self.update_line = if manual {
                    status_update_line("Up to date")
                } else {
                    idle_update_line()
                };
            }
            UpdateResult::Failed => {
                self.update_line = if manual {
                    status_update_line("Check failed")
                } else {
                    idle_update_line()
                };
            }
            UpdateResult::Updated { version, staged } => {
                self.update_line = progress_update_line(&version);
                self.refresh();
                if apply_update(&staged, &self.exe) {
                    if let Some(timer) = self.update_poll_timer.take() {
                        timer.invalidate();
                    }
                    if let Some(timer) = self.timer.take() {
                        timer.invalidate();
                    }
                    let mtm = unsafe { MainThreadMarker::new_unchecked() };
                    NSApplication::sharedApplication(mtm).terminate(None);
                    return;
                }
                if let Some(work) = staged.parent() {
                    let _ = fs::remove_dir_all(work);
                }
                self.update_line = status_update_line("Check failed");
            }
        }
        self.refresh();
    }
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    APP.with(|cell| cell.borrow_mut().as_mut().map(f))
}

// ---- card view -----------------------------------------------------------

pub struct CardIvars;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "NetrCardView"]
    #[ivars = CardIvars]
    pub struct CardView;

    unsafe impl NSObjectProtocol for CardView {}

    impl CardView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            with_app(draw_card);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let hit_update = with_app(|app| {
                let state_text = if app.state == Connectivity::Online { "Online" } else { "Offline" };
                let state_w = text_width(state_text, &app.font_body);
                let (ux, uy, uw, uh) =
                    update_pill_rect(&app.update_line, &app.font_small, state_w);
                if p.x >= ux && p.x <= ux + uw && p.y >= uy && p.y <= uy + uh {
                    app.handle_update_click();
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if !hit_update && p.x >= PAD && p.x <= POPUP_W - PAD {
                for i in 0..TOGGLE_LABELS.len() {
                    let top = TOGGLE_TOP + i as f64 * TOGGLE_H;
                    if p.y >= top && p.y < top + TOGGLE_H {
                        with_app(|app| app.toggle_setting(i));
                        break;
                    }
                }
            }
        }
    }
);

impl CardView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(CardIvars);
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(POPUP_W, POPUP_H));
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

fn rgb(r: f64, g: f64, b: f64, a: f64) -> Retained<NSColor> {
    NSColor::colorWithRed_green_blue_alpha(r, g, b, a)
}

fn obj_ref<T>(value: &T) -> &AnyObject {
    // SAFETY: only called with Objective-C objects from objc2.
    unsafe { &*(value as *const T as *const AnyObject) }
}

fn attrs(font: &NSFont, color: &NSColor) -> Retained<NSDictionary<NSString, AnyObject>> {
    let font_key = unsafe { objc2_app_kit::NSFontAttributeName };
    let color_key = unsafe { objc2_app_kit::NSForegroundColorAttributeName };
    NSDictionary::from_slices(&[font_key, color_key], &[obj_ref(font), obj_ref(color)])
}

fn draw_string(text: &str, x: f64, y: f64, font: &NSFont, col: &NSColor) {
    let dict = attrs(font, col);
    let s = NSString::from_str(text);
    unsafe {
        s.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&dict));
    }
}

fn text_width(text: &str, font: &NSFont) -> f64 {
    let dict = attrs(font, &NSColor::labelColor());
    let s = NSString::from_str(text);
    unsafe { s.sizeWithAttributes(Some(&dict)).width }
}

fn update_pill_rect(text: &str, font: &NSFont, state_w: f64) -> (f64, f64, f64, f64) {
    let w = text_width(text, font) + 12.0;
    let state_left = POPUP_W - PAD - state_w - 14.0;
    let x = (state_left - 10.0 - w).max(PAD + 48.0);
    (x, UPDATE_PILL_Y, w, UPDATE_PILL_H)
}

fn draw_dot(x: f64, y: f64, color: &NSColor) {
    color.setFill();
    let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(8.0, 8.0));
    NSBezierPath::bezierPathWithOvalInRect(rect).fill();
}

fn draw_switch(app: &AppState, x: f64, y: f64, on: bool) {
    let track = NSRect::new(NSPoint::new(x, y), NSSize::new(40.0, 22.0));
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(track, 11.0, 11.0);
    if on {
        app.col_switch_on.setFill();
    } else {
        app.col_switch_off.setFill();
    }
    path.fill();
    let kx = if on { x + 21.0 } else { x + 3.0 };
    app.col_knob.setFill();
    let knob = NSRect::new(NSPoint::new(kx, y + 3.0), NSSize::new(16.0, 16.0));
    NSBezierPath::bezierPathWithOvalInRect(knob).fill();
}

fn draw_card(app: &mut AppState) {
    let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(POPUP_W, POPUP_H));
    NSColor::controlBackgroundColor().setFill();
    NSBezierPath::fillRect(bounds);

    let online = app.state == Connectivity::Online;
    let total = app.total;
    let bits = app.settings.use_bits;
    let show_inactive = app.settings.show_inactive;

    let font_title = app.font_title.clone();
    let font_value = app.font_value.clone();
    let font_body = app.font_body.clone();
    let font_small = app.font_small.clone();
    let col_rx = app.col_rx.clone();
    let col_tx = app.col_tx.clone();
    let col_sep = app.col_sep.clone();
    let col_green = app.col_green.clone();
    let col_red = app.col_red.clone();

    // Header: title + state badge (dot + label).
    draw_string("Netr", PAD, 10.0, &font_title, &NSColor::labelColor());
    let state_text = if online { "Online" } else { "Offline" };
    let state_color = if online {
        NSColor::systemGreenColor()
    } else {
        NSColor::systemRedColor()
    };
    let state_w = text_width(state_text, &font_body);
    let (pill_x, pill_y, pill_w, pill_h) =
        update_pill_rect(&app.update_line, &font_small, state_w);
    app.col_pill.setFill();
    let pill = NSRect::new(NSPoint::new(pill_x, pill_y), NSSize::new(pill_w, pill_h));
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(pill, pill_h / 2.0, pill_h / 2.0)
        .fill();
    draw_string(
        &app.update_line,
        pill_x + 6.0,
        pill_y + 3.0,
        &font_small,
        &NSColor::secondaryLabelColor(),
    );
    draw_string(
        state_text,
        POPUP_W - PAD - state_w,
        13.0,
        &font_body,
        &state_color,
    );
    draw_dot(
        POPUP_W - PAD - state_w - 14.0,
        18.0,
        if online { &col_green } else { &col_red },
    );

    // Hero: Download / Upload columns + session line.
    draw_string(
        "Download",
        PAD,
        46.0,
        &font_small,
        &NSColor::secondaryLabelColor(),
    );
    draw_string(
        "Upload",
        COL2,
        46.0,
        &font_small,
        &NSColor::secondaryLabelColor(),
    );
    let rx_text = if online {
        format_rate(total.rx, bits)
    } else {
        "—".to_string()
    };
    let tx_text = if online {
        format_rate(total.tx, bits)
    } else {
        "—".to_string()
    };
    draw_string(&rx_text, PAD, 62.0, &font_value, &NSColor::labelColor());
    draw_string(&tx_text, COL2, 62.0, &font_value, &NSColor::labelColor());
    let primary = primary_interface(&app.samples);
    let session = session_label(online, primary);
    draw_string(
        &session,
        PAD,
        96.0,
        &font_small,
        &NSColor::secondaryLabelColor(),
    );

    // Graph. The series is copied into the app's scratch buffers, which keep
    // their capacity across draws.
    app.history
        .series_into(&mut app.graph_rx, &mut app.graph_tx);
    let n = app.graph_rx.len();
    let gx = PAD;
    let gy = GRAPH_TOP;
    let gw = POPUP_W - 2.0 * PAD;
    let gh = GRAPH_H;
    let baseline = NSBezierPath::bezierPath();
    baseline.moveToPoint(NSPoint::new(gx, gy + gh - 1.0));
    baseline.lineToPoint(NSPoint::new(gx + gw, gy + gh - 1.0));
    baseline.setLineWidth(1.0);
    col_sep.setStroke();
    baseline.stroke();
    if n >= 2 {
        let peak = app.history.peak().max(1.0);
        let step = gw / (n - 1) as f64;
        for (series, col) in [(&app.graph_rx, &col_rx), (&app.graph_tx, &col_tx)] {
            let path = NSBezierPath::bezierPath();
            path.setLineWidth(1.5);
            for (i, v) in series.iter().enumerate() {
                let x = gx + i as f64 * step;
                let y = gy + gh - (v / peak) * (gh - 2.0);
                if i == 0 {
                    path.moveToPoint(NSPoint::new(x, y));
                } else {
                    path.lineToPoint(NSPoint::new(x, y));
                }
            }
            col.setStroke();
            path.stroke();
        }
    }
    let peak_text = format!("↓ peak {}", format_rate(app.history.peak(), bits));
    let tx_legend = format!("↑ {}", format_rate(total.tx, bits));
    draw_string(&peak_text, PAD, 194.0, &font_small, &col_rx);
    draw_string(&tx_legend, COL2, 194.0, &font_small, &col_tx);

    // Interfaces: caption + up to six rows, optionally including down links.
    let listed = app.samples.iter().filter(|s| show_inactive || s.up).count();
    let caption = format!("Interfaces · {}", listed);
    draw_string(
        &caption,
        PAD,
        216.0,
        &font_small,
        &NSColor::secondaryLabelColor(),
    );
    let mut shown = 0usize;
    for (idx, s) in app.samples.iter().enumerate() {
        if !s.up && !show_inactive {
            continue;
        }
        if shown >= IFC_MAX {
            break;
        }
        let y = IFC_TOP + shown as f64 * IFC_ROW_H;
        let row_color = if s.up {
            NSColor::labelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        draw_string(&s.name, PAD, y, &font_body, &row_color);
        let kind = if s.up { s.kind.label() } else { "down" };
        draw_string(
            kind,
            210.0,
            y + 2.0,
            &font_small,
            &NSColor::secondaryLabelColor(),
        );
        let rate_text = if s.up {
            let rate = app.rates.get(idx).copied().unwrap_or_default();
            format!(
                "↓ {}  ↑ {}",
                format_rate(rate.rx, bits),
                format_rate(rate.tx, bits)
            )
        } else {
            "—".to_string()
        };
        let rate_w = text_width(&rate_text, &font_small);
        let rate_color = if s.up {
            NSColor::labelColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        draw_string(
            &rate_text,
            POPUP_W - PAD - rate_w,
            y + 2.0,
            &font_small,
            &rate_color,
        );
        shown += 1;
    }
    if shown == 0 {
        draw_string(
            "No interfaces up",
            PAD,
            IFC_TOP,
            &font_small,
            &NSColor::secondaryLabelColor(),
        );
    }

    // Separator + three GNOME-parity switches.
    let sep = NSBezierPath::bezierPath();
    sep.moveToPoint(NSPoint::new(PAD, SEP_Y));
    sep.lineToPoint(NSPoint::new(POPUP_W - PAD, SEP_Y));
    sep.setLineWidth(1.0);
    col_sep.setStroke();
    sep.stroke();

    let flags = [
        app.settings.use_bits,
        app.settings.show_panel_rates,
        app.settings.show_inactive,
    ];
    for (i, label) in TOGGLE_LABELS.iter().enumerate() {
        let y = TOGGLE_TOP + i as f64 * TOGGLE_H;
        draw_string(label, PAD, y + 6.0, &font_body, &NSColor::labelColor());
        draw_switch(app, POPUP_W - PAD - 40.0, y + 3.0, flags[i]);
    }
}

// ---- target for actions --------------------------------------------------

pub struct TargetIvars;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NetrTarget"]
    #[ivars = TargetIvars]
    pub struct Target;

    impl Target {
        #[unsafe(method(tick:))]
        fn tick(&self, _timer: Option<&AnyObject>) {
            with_app(|app| {
                app.maybe_start_update_check();
                app.sample();
                app.refresh();
            });
        }

        #[unsafe(method(updatePoll:))]
        fn update_poll(&self, _timer: Option<&AnyObject>) {
            with_app(|app| app.poll_update());
        }

        #[unsafe(method(togglePopover:))]
        fn toggle_popover(&self, _sender: Option<&AnyObject>) {
            let mtm = unsafe { MainThreadMarker::new_unchecked() };
            let ns_app = NSApplication::sharedApplication(mtm);
            // Right-click opens the context menu (Start at Login / Quit).
            if let Some(event) = ns_app.currentEvent() {
                if matches!(
                    event.r#type(),
                    NSEventType::RightMouseUp | NSEventType::RightMouseDown
                ) {
                    let menu = with_app(|app| app.context_menu.clone());
                    let item = with_app(|app| app.status_item.clone());
                    if let (Some(Some(menu)), Some(Some(item))) = (menu, item) {
                        if let Some(button) = item.button(mtm) {
                            NSMenu::popUpContextMenu_withEvent_forView(&menu, &event, &button);
                        }
                    }
                    return;
                }
            }
            // Clone the handles out and release the RefCell borrow first:
            // showing or closing the popover synchronously triggers drawRect,
            // which calls with_app again and would panic on a live borrow.
            let Some((popover, item)) = with_app(|app| {
                (app.popover.clone(), app.status_item.clone())
            }) else {
                return;
            };
            let Some(popover) = popover else { return };
            let Some(item) = item else { return };
            let Some(button) = item.button(mtm) else { return };
            if popover.isShown() {
                unsafe { popover.performClose(None) };
            } else {
                let bounds = button.bounds();
                popover.showRelativeToRect_ofView_preferredEdge(
                    bounds,
                    &button,
                    NSRectEdge::MinY,
                );
            }
        }

        #[unsafe(method(toggleAutostart:))]
        fn toggle_autostart(&self, _sender: Option<&AnyObject>) {
            with_app(|app| {
                let enabled = !app.autostart;
                if crate::startup::set_enabled(enabled) {
                    app.autostart = enabled;
                    if let Some(item) = &app.menu_autostart {
                        item.setState(if enabled {
                            NSControlStateValueOn
                        } else {
                            NSControlStateValueOff
                        });
                    }
                }
            });
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars);
        unsafe { msg_send![super(this), init] }
    }
}

// ---- self-update ---------------------------------------------------------

fn perform_update_check() -> UpdateResult {
    let Some(json) = curl_get(update::RELEASE_API_URL, 1_000_000, "20") else {
        return UpdateResult::Failed;
    };
    let json = String::from_utf8_lossy(&json);
    let Some(tag) = update::release_tag(&json) else {
        return UpdateResult::Failed;
    };
    if !update::is_newer(&tag, VERSION) {
        return UpdateResult::UpToDate;
    }
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    let work = std::env::temp_dir().join(format!(
        "netr-update-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&work);
    if fs::create_dir_all(&work).is_err() {
        return UpdateResult::Failed;
    }
    let binary = work.join("netr-macos-universal");
    let url = update::asset_url(&tag, update::MACOS_ASSET);
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args([
        "-fsSL",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-time",
        "120",
        "--max-filesize",
        "52428800",
        "-H",
    ])
    .arg(format!("User-Agent: Netr/{VERSION}"))
    .arg("-o")
    .arg(&binary)
    .arg(&url);
    let ok = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let size = fs::metadata(&binary).map(|m| m.len()).unwrap_or(0);
    let magic_ok = fs::read(&binary)
        .map(|bytes| bytes.len() >= 4096 && update::looks_like_macho(&bytes))
        .unwrap_or(false);
    if !ok || size < 4096 || !magic_ok {
        let _ = fs::remove_dir_all(&work);
        return UpdateResult::Failed;
    }
    UpdateResult::Updated {
        version,
        staged: binary,
    }
}

fn curl_get(url: &str, max_bytes: usize, timeout_secs: &str) -> Option<Vec<u8>> {
    let out = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            timeout_secs,
            "--max-filesize",
        ])
        .arg(max_bytes.to_string())
        .arg("-H")
        .arg(format!("User-Agent: Netr/{VERSION}"))
        .arg(url)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.len() > max_bytes {
        return None;
    }
    Some(out.stdout)
}

fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Wait for this process to exit, atomically replace the universal binary in
/// place (falling back to `~/Applications` when the current location is not
/// writable), clear quarantine and relaunch the new build.
fn apply_update(staged: &Path, exe: &str) -> bool {
    let pid = std::process::id();
    let work = staged
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| staged.to_path_buf());
    let new = sh_quote(&staged.to_string_lossy());
    let work = sh_quote(&work.to_string_lossy());
    let target = if exe.is_empty() {
        "''".to_string()
    } else {
        sh_quote(exe)
    };
    let script = format!(
        r#"(
i=0
while kill -0 {pid} 2>/dev/null; do
  sleep 0.2
  i=$((i + 1))
  if [ "$i" -ge 150 ]; then exit 1; fi
done
NEW={new}
WORK={work}
TARGET={target}
BASE=${{TARGET##*/}}
if [ -f "$NEW" ] && [ -n "$TARGET" ] && [ -w "$(dirname "$TARGET")" ]; then
  rm -f "$TARGET.new"
  if cp "$NEW" "$TARGET.new" 2>/dev/null && chmod +x "$TARGET.new" 2>/dev/null; then
    if mv -f "$TARGET.new" "$TARGET" 2>/dev/null; then
      chmod +x "$TARGET" 2>/dev/null
      xattr -dr com.apple.quarantine "$TARGET" 2>/dev/null
      rm -rf "$WORK"
      /usr/bin/nohup "$TARGET" >/dev/null 2>&1 &
      exit 0
    fi
  fi
  rm -f "$TARGET.new"
fi
if [ -f "$NEW" ]; then
  DEST="$HOME/Applications/${{BASE:-netr}}"
  mkdir -p "$HOME/Applications"
  rm -f "$DEST.new"
  if cp "$NEW" "$DEST.new" 2>/dev/null && chmod +x "$DEST.new" 2>/dev/null && \
     mv -f "$DEST.new" "$DEST" 2>/dev/null; then
    chmod +x "$DEST" 2>/dev/null
    xattr -dr com.apple.quarantine "$DEST" 2>/dev/null
    rm -rf "$WORK"
    /usr/bin/nohup "$DEST" >/dev/null 2>&1 &
    exit 0
  fi
  rm -f "$DEST.new"
fi
if [ -n "$TARGET" ] && [ -x "$TARGET" ]; then
  /usr/bin/nohup "$TARGET" >/dev/null 2>&1 &
fi
rm -rf "$WORK"
)"#,
        pid = pid,
        new = new,
        work = work,
        target = target,
    );
    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

// ---- run -----------------------------------------------------------------

pub fn run() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let mut state = AppState::new();
    state.sample();

    // A new build dropped over the old one keeps autostart on: claim the
    // LaunchAgent plist so the next login starts this copy.
    if state.autostart {
        if let Ok(exe) = std::env::current_exe() {
            let path = exe.display().to_string();
            if !crate::startup::points_at(&path) {
                crate::startup::set_enabled(true);
            }
        }
    }

    let target = Target::new(mtm);

    let status_bar = NSStatusBar::systemStatusBar();
    let item = status_bar.statusItemWithLength(-1.0);
    if let Some(button) = item.button(mtm) {
        unsafe {
            button.setTarget(Some(&target));
            button.setAction(Some(sel!(togglePopover:)));
            // Deliver both left and right mouse-up to togglePopover: so the
            // right button can open the context menu.
            button.sendActionOn(NSEventMask(
                NSEventMask::LeftMouseUp.0 | NSEventMask::RightMouseUp.0,
            ));
        }
    }

    let popover = NSPopover::new(mtm);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.setAnimates(true);
    let card = CardView::new(mtm);
    let controller = NSViewController::new(mtm);
    controller.setView(&card);
    popover.setContentViewController(Some(&controller));

    // Right-click menu: Start at Login (checked) + Quit Netr.
    let context_menu = NSMenu::new(mtm);
    context_menu.setAutoenablesItems(false);
    let login = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Start at Login"),
            Some(sel!(toggleAutostart:)),
            &NSString::from_str(""),
        )
    };
    unsafe {
        login.setTarget(Some(&target));
    }
    login.setState(if state.autostart {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    context_menu.addItem(&login);
    let exit = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Quit Netr"),
            Some(sel!(terminate:)),
            &NSString::from_str("q"),
        )
    };
    context_menu.addItem(&exit);

    state.status_item = Some(item);
    state.popover = Some(popover);
    state.card = Some(card);
    state.controller = Some(controller);
    state.target = Some(target.clone());
    state.context_menu = Some(context_menu);
    state.menu_autostart = Some(login);
    // Paint the initial title and link-state icon before the app runs.
    state.refresh();

    APP.with(|cell| *cell.borrow_mut() = Some(state));

    // Main menu with Quit, so Cmd+Q works for an accessory app.
    let main_menu = NSMenu::new(mtm);
    let app_item = NSMenuItem::new(mtm);
    let app_menu = NSMenu::new(mtm);
    let quit = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("Quit Netr"),
            Some(sel!(terminate:)),
            &NSString::from_str("q"),
        )
    };
    app_menu.addItem(&quit);
    app_item.setSubmenu(Some(&app_menu));
    main_menu.addItem(&app_item);
    ns_app.setMainMenu(Some(&main_menu));

    // 1-second timer on the main run loop. Common modes keep it ticking while
    // a menu or the popover is tracking events.
    let timer = unsafe {
        let timer = NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
            1.0,
            &target,
            sel!(tick:),
            None,
            true,
        );
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        timer
    };
    with_app(|app| app.timer = Some(timer));

    ns_app.run();
}
