//! macOS menu bar item and popover, all AppKit through objc2.
//!
//! The status item shows the live rate (or "Offline"); clicking it opens a
//! popover with the totals, a traffic graph and one row per interface.

#![cfg(target_os = "macos")]

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSStringDrawing;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBezierPath, NSCellImagePosition, NSColor,
    NSFont, NSImage, NSMenu, NSMenuItem, NSPopover, NSPopoverBehavior, NSStatusBar, NSStatusItem,
    NSView, NSViewController,
};
use objc2_foundation::{
    NSDictionary, NSObject, NSPoint, NSRect, NSRectEdge, NSRunLoop, NSRunLoopCommonModes, NSSize,
    NSString, NSTimer,
};

use netr_macos::core::{
    format_rate, panel_text, primary_interface, rates_between_into, resolve_state, totals,
    Connectivity, History, InterfaceSample, LinkKind, Rate,
};

const POPUP_W: f64 = 320.0;
const POPUP_H: f64 = 300.0;

struct AppState {
    samples: Vec<InterfaceSample>,
    prev: Vec<InterfaceSample>,
    rates: Vec<Rate>,
    prev_tick: Option<std::time::Instant>,
    state: Connectivity,
    total: Rate,
    history: History,
    autostart: bool,
    status_item: Option<Retained<NSStatusItem>>,
    popover: Option<Retained<NSPopover>>,
    card: Option<Retained<CardView>>,
    controller: Option<Retained<NSViewController>>,
    target: Option<Retained<Target>>,
    timer: Option<Retained<NSTimer>>,
    // Fonts and colours built once and reused on every draw. Creating them
    // per string was the bulk of the card's paint cost.
    font_title: Retained<NSFont>,
    font_body: Retained<NSFont>,
    font_small: Retained<NSFont>,
    col_rx: Retained<NSColor>,
    col_tx: Retained<NSColor>,
    // Scratch buffers for the graph, reused across draws.
    graph_rx: Vec<f64>,
    graph_tx: Vec<f64>,
    last_title: String,
    last_icon: String,
}

impl AppState {
    fn new() -> Self {
        Self {
            samples: Vec::new(),
            prev: Vec::new(),
            rates: Vec::new(),
            prev_tick: None,
            state: Connectivity::Online,
            total: Rate::default(),
            history: History::new(60),
            autostart: crate::startup::is_enabled(),
            status_item: None,
            popover: None,
            card: None,
            controller: None,
            target: None,
            timer: None,
            font_title: NSFont::boldSystemFontOfSize(18.0),
            font_body: NSFont::systemFontOfSize(13.0),
            font_small: NSFont::systemFontOfSize(11.0),
            col_rx: rgb(0.34, 0.85, 0.55, 0.95),
            col_tx: rgb(0.36, 0.62, 0.98, 0.95),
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
        panel_text(
            self.state == Connectivity::Online,
            self.total.rx,
            self.total.tx,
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
        if let Some(item) = &self.status_item {
            if let Some(button) = item.button(unsafe { MainThreadMarker::new_unchecked() }) {
                let title = self.panel_text();
                // Only set the title when it changed: assigning the same
                // string still relayouts the status item.
                if self.last_title != title {
                    button.setTitle(&NSString::from_str(&title));
                    self.last_title = title;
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

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            with_app(draw_card);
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

fn draw_card(app: &mut AppState) {
    let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(POPUP_W, POPUP_H));
    NSColor::controlBackgroundColor().setFill();
    NSBezierPath::fillRect(bounds);

    let online = app.state == Connectivity::Online;
    let total = app.total;

    let font_title = app.font_title.clone();
    let font_body = app.font_body.clone();
    let font_small = app.font_small.clone();

    draw_string("Netr", 16.0, 12.0, &font_title, &NSColor::labelColor());
    let state_color = if online {
        NSColor::systemGreenColor()
    } else {
        NSColor::systemRedColor()
    };
    draw_string(
        if online { "Online" } else { "Offline" },
        POPUP_W - 100.0,
        14.0,
        &font_body,
        &state_color,
    );

    if online {
        let text = format!(
            "↓ {}    ↑ {}",
            format_rate(total.rx, false),
            format_rate(total.tx, false)
        );
        draw_string(&text, 16.0, 44.0, &font_title, &NSColor::labelColor());
    } else {
        draw_string(
            "No network connection",
            16.0,
            46.0,
            &font_body,
            &NSColor::secondaryLabelColor(),
        );
    }

    // Graph. The series is copied into the app's scratch buffers, which keep
    // their capacity across draws.
    app.history
        .series_into(&mut app.graph_rx, &mut app.graph_tx);
    let n = app.graph_rx.len();
    let gx = 16.0;
    let gy = 84.0;
    let gw = POPUP_W - 32.0;
    let gh = 70.0;
    if n >= 2 {
        let peak = app.history.peak().max(1.0);
        let step = gw / (n - 1) as f64;
        let col_rx = app.col_rx.clone();
        let col_tx = app.col_tx.clone();
        for (series, col) in [(&app.graph_rx, col_rx), (&app.graph_tx, col_tx)] {
            let path = NSBezierPath::bezierPath();
            path.setLineWidth(1.5);
            for (i, v) in series.iter().enumerate() {
                let x = gx + i as f64 * step;
                let y = gy + gh - (v / peak) * gh;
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

    // Interface rows. `rates` is index-aligned with `samples`.
    let primary = primary_interface(&app.samples).map(|i| i.name.clone());
    let mut y = 170.0;
    let mut shown = 0;
    for (idx, s) in app.samples.iter().enumerate() {
        if !s.up {
            continue;
        }
        if shown >= 5 {
            break;
        }
        let kind = match s.kind {
            LinkKind::Wifi => "Wi-Fi",
            LinkKind::Ethernet => "Ethernet",
            LinkKind::Vpn => "VPN",
            LinkKind::Other => "Other",
        };
        let marker = if Some(&s.name) == primary.as_ref() {
            "● "
        } else {
            "  "
        };
        let label = format!("{}{} · {}", marker, s.name, kind);
        draw_string(&label, 16.0, y, &font_body, &NSColor::labelColor());

        let rate = app.rates.get(idx).copied().unwrap_or_default();
        let text = format!(
            "↓ {}  ↑ {}",
            format_rate(rate.rx, false),
            format_rate(rate.tx, false)
        );
        draw_string(
            &text,
            POPUP_W - 170.0,
            y,
            &font_small,
            &NSColor::secondaryLabelColor(),
        );
        y += 22.0;
        shown += 1;
    }
    if shown == 0 {
        draw_string(
            "No interfaces up",
            16.0,
            y,
            &font_small,
            &NSColor::secondaryLabelColor(),
        );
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
                app.sample();
                app.refresh();
            });
        }

        #[unsafe(method(togglePopover:))]
        fn toggle_popover(&self, _sender: Option<&AnyObject>) {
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
            let mtm = unsafe { MainThreadMarker::new_unchecked() };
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
        }
    }

    let popover = NSPopover::new(mtm);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.setAnimates(true);
    let card = CardView::new(mtm);
    let controller = NSViewController::new(mtm);
    controller.setView(&card);
    popover.setContentViewController(Some(&controller));

    state.status_item = Some(item);
    state.popover = Some(popover);
    state.card = Some(card);
    state.controller = Some(controller);
    state.target = Some(target.clone());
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
