//! Windows taskbar indicator and popup, all Win32.
//!
//! Instead of a system-tray icon, Netr draws a GNOME-style indicator on the
//! taskbar: a rounded pill with the link-state icon and live rates (or just
//! the icon when panel rates are hidden). Clicking it toggles the GNOME-like
//! popup card anchored above the indicator. One hidden message window owns
//! the 1-second timer; everything is painted with GDI, with no WebView or
//! third-party UI crate.

#![cfg(windows)]

use std::cell::UnsafeCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

use netr::core::{
    format_rate, panel_text_with, primary_interface, rates_between_into, resolve_state,
    session_label, totals, Connectivity, History, InterfaceSample, LinkKind, Rate, Settings,
};

use crate::{net, settings, startup};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
    WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, GetDC, GetStockObject,
    GetTextExtentPoint32W, InvalidateRect, LineTo, MoveToEx, Polyline, ReleaseDC, RoundRect,
    SelectObject, SetBkMode, SetTextColor, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    CLEARTYPE_QUALITY, DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FW_SEMIBOLD, HBRUSH, HDC,
    HFONT, HGDIOBJ, HPEN, NULL_BRUSH, NULL_PEN, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    REG_DWORD,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowExW, FindWindowW, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindowRect, IsWindowVisible, KillTimer, LoadCursorW, LoadIconW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer, SetWindowPos,
    ShowWindow, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW,
    MA_NOACTIVATE, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSCREEN, SM_CYSCREEN,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
    WA_INACTIVE, WM_ACTIVATE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_DISPLAYCHANGE,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_PAINT, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

macro_rules! outln {
    ($($arg:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

macro_rules! errln {
    ($($arg:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

const MUTEX_NAME: &str = "Local\\Netr";
const TASKBAR_CREATED: &str = "TaskbarCreated";
const TIMER_REFRESH: usize = 1;
/// One sample per second, matching the GNOME extension's default interval.
const REFRESH_MS: u32 = 1_000;

// Taskbar indicator geometry.
const BAR_H: i32 = 32;
const BAR_PAD_X: i32 = 12;
const BAR_ICON: i32 = 16;
const BAR_GAP: i32 = 6;

// Popup layout shared by painting and mouse hit-testing.
const POPUP_W: i32 = 360;
const POPUP_H: i32 = 484;
const PAD: i32 = 16;
const COL2: i32 = 188;
const GRAPH_TOP: i32 = 120;
const GRAPH_H: i32 = 70;
const IFC_TOP: i32 = 236;
const IFC_ROW_H: i32 = 22;
const IFC_MAX: usize = 6;
const SEP_Y: i32 = 378;
const TOGGLE_TOP: i32 = 388;
const TOGGLE_H: i32 = 28;
const TOGGLE_LABELS: [&str; 3] = [
    "Show rates in bits per second",
    "Show rates in the panel",
    "List down interfaces",
];

const ID_AUTOSTART: usize = 1001;
const ID_EXIT: usize = 1002;

// Palette (dark, matching the GNOME extension).
const BG: COLORREF = 0x00202020; // BGR
const FG: COLORREF = 0x00F0F0F0;
const MUTED: COLORREF = 0x00A0A0A0;
const GREEN: COLORREF = 0x0089E357;
const BLUE: COLORREF = 0x00F99E5C;
const RED: COLORREF = 0x00727BFF;
const SEP: COLORREF = 0x003A3A3A;
const SWITCH_ON: COLORREF = 0x00E48435; // #3584E4
const SWITCH_OFF: COLORREF = 0x005A5A5A;
const KNOB: COLORREF = 0x00FFFFFF;

// Light taskbar palette.
const FG_LIGHT: COLORREF = 0x001F1F1F;
const RED_LIGHT: COLORREF = 0x002E22CF; // #CF222E
const BAR_BG_DARK: COLORREF = 0x002B2B2B;
const BAR_BG_LIGHT: COLORREF = 0x00E4E4E4;
const BAR_BORDER_DARK: COLORREF = 0x00484848;
const BAR_BORDER_LIGHT: COLORREF = 0x00C4C4C4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkIcon {
    Wifi,
    Ethernet,
    Vpn,
    Offline,
}

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Does the taskbar use the light theme? The taskbar indicator picks the
/// matching GNOME light/dark palette.
fn taskbar_is_light() -> bool {
    const PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    unsafe {
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(PATH).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != 0
        {
            return false;
        }
        let mut value: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let mut kind: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            wide("SystemUsesLightTheme").as_ptr(),
            null(),
            &mut kind,
            &mut value as *mut u32 as *mut u8,
            &mut size,
        );
        RegCloseKey(hkey);
        status == 0 && kind == REG_DWORD && value != 0
    }
}

// ---- application state ---------------------------------------------------

struct App {
    popup: HWND,
    bar: HWND,
    samples: Vec<InterfaceSample>,
    prev: Vec<InterfaceSample>,
    rates: Vec<Rate>,
    prev_tick: Option<std::time::Instant>,
    state: Connectivity,
    total: Rate,
    history: History,
    autostart: bool,
    settings: Settings,
    // Taskbar indicator state: text and width only change when the label does.
    bar_text: String,
    bar_width: i32,
    bar_key: (bool, u64, u64, bool, bool),
    bar_light: bool,
    bar_shown: bool,
    // GDI objects created once and reused for every paint.
    font_title: HFONT,
    font_value: HFONT,
    font_body: HFONT,
    font_small: HFONT,
    font_panel: HFONT,
    pen_rx: HPEN,
    pen_tx: HPEN,
    pen_sep: HPEN,
    bg_brush: HBRUSH,
    brush_switch_on: HBRUSH,
    brush_switch_off: HBRUSH,
    brush_knob: HBRUSH,
    brush_green: HBRUSH,
    brush_red: HBRUSH,
    brush_bar_dark: HBRUSH,
    brush_bar_light: HBRUSH,
    pen_bar_border_dark: HPEN,
    pen_bar_border_light: HPEN,
    pen_icon_dark_fg: HPEN,
    pen_icon_dark_red: HPEN,
    pen_icon_light_fg: HPEN,
    pen_icon_light_red: HPEN,
    brush_icon_dark_fg: HBRUSH,
    brush_icon_dark_red: HBRUSH,
    brush_icon_light_fg: HBRUSH,
    brush_icon_light_red: HBRUSH,
    // Scratch buffers reused by the graph draw, so painting allocates nothing.
    graph_rx: Vec<f64>,
    graph_tx: Vec<f64>,
}

impl App {
    fn sample(&mut self) {
        let now = std::time::Instant::now();
        let elapsed = self
            .prev_tick
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);

        let cur = net::read_interfaces();
        // Reuse the rates buffer: after the first sample the steady state
        // allocates nothing here.
        rates_between_into(&self.prev, &cur, elapsed, &mut self.rates);
        // Move the previous sample into `prev` instead of cloning the new one:
        // the old `prev` is dropped and `samples` takes `cur` by move.
        self.prev = std::mem::replace(&mut self.samples, cur);
        self.prev_tick = Some(now);

        let online = net::is_online(&self.samples);
        self.state = resolve_state(Some(online), &self.samples);
        // Compute the totals once per sample and let the indicator and popup
        // both reuse them.
        self.total = totals(&self.samples, &self.rates);

        if self.state == Connectivity::Online && elapsed > 0.0 && elapsed.is_finite() {
            self.history.push(self.total.rx, self.total.tx);
        }
    }

    fn link_icon(&self) -> LinkIcon {
        if self.state != Connectivity::Online {
            return LinkIcon::Offline;
        }
        match primary_interface(&self.samples).map(|i| i.kind) {
            Some(LinkKind::Wifi) => LinkIcon::Wifi,
            Some(LinkKind::Vpn) => LinkIcon::Vpn,
            Some(LinkKind::Ethernet) | Some(LinkKind::Other) => LinkIcon::Ethernet,
            None => LinkIcon::Offline,
        }
    }

    fn bar_label(&self) -> String {
        panel_text_with(
            self.state == Connectivity::Online,
            self.total.rx,
            self.total.tx,
            self.settings.use_bits,
            self.settings.show_panel_rates,
        )
    }

    /// Update the taskbar indicator: icon + GNOME-style panel text, or just
    /// the icon when panel rates are hidden. Repaints/resizes only when the
    /// label actually changes (or when forced by a theme/settings change).
    fn refresh_bar(&mut self, force: bool) {
        if self.bar.is_null() {
            return;
        }
        let key = (
            self.state == Connectivity::Online,
            self.total.rx.to_bits(),
            self.total.tx.to_bits(),
            self.settings.use_bits,
            self.settings.show_panel_rates,
        );
        if !force && self.bar_width > 0 && self.bar_key == key {
            return;
        }
        let text = self.bar_label();
        let width = unsafe {
            let hdc = GetDC(null_mut());
            if hdc.is_null() {
                BAR_PAD_X * 2 + BAR_ICON + if text.is_empty() { 0 } else { BAR_GAP + 120 }
            } else {
                let w = measure_bar_width(hdc, self, &text);
                ReleaseDC(null_mut(), hdc);
                w
            }
        };
        self.bar_text = text;
        self.bar_key = key;
        self.bar_width = width;
        unsafe {
            position_bar(self.bar, width);
            InvalidateRect(self.bar, null(), 0);
            UpdateWindow(self.bar);
        }
        self.bar_shown = true;
    }

    /// Hide the indicator when the taskbar itself is hidden or slid off-screen
    /// (fullscreen apps / auto-hide). Called once per timer tick.
    fn sync_bar_visibility(&mut self) {
        if self.bar.is_null() {
            return;
        }
        let visible = unsafe {
            let taskbar = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
            if taskbar.is_null() || IsWindowVisible(taskbar) == 0 {
                true
            } else {
                let mut tb: RECT = std::mem::zeroed();
                if GetWindowRect(taskbar, &mut tb) == 0 {
                    true
                } else {
                    let sw = GetSystemMetrics(SM_CXSCREEN);
                    let sh = GetSystemMetrics(SM_CYSCREEN);
                    tb.bottom > 0 && tb.top < sh && tb.right > 0 && tb.left < sw
                }
            }
        };
        if visible != self.bar_shown {
            self.bar_shown = visible;
            unsafe {
                if visible {
                    ShowWindow(self.bar, SW_SHOWNOACTIVATE);
                } else {
                    ShowWindow(self.bar, SW_HIDE);
                }
            }
        }
    }

    /// Flip one of the three GNOME-parity switches, persist it and refresh
    /// the taskbar indicator immediately.
    fn toggle_setting(&mut self, index: usize) {
        match index {
            0 => self.settings.use_bits = !self.settings.use_bits,
            1 => self.settings.show_panel_rates = !self.settings.show_panel_rates,
            2 => self.settings.show_inactive = !self.settings.show_inactive,
            _ => return,
        }
        settings::save(&self.settings);
        self.refresh_bar(true);
    }
}

// ---- window procedures ---------------------------------------------------

/// Toggle the popup window. Takes handles by value so no `&mut App` is alive
/// while `ShowWindow`/`SetForegroundWindow` pump messages.
fn toggle_popup(popup: HWND, bar: HWND) {
    if popup.is_null() {
        return;
    }
    unsafe {
        if IsWindowVisible(popup) != 0 {
            ShowWindow(popup, SW_HIDE);
            return;
        }
        position_popup(popup, bar);
        ShowWindow(popup, SW_SHOWNOACTIVATE);
        UpdateWindow(popup);
        SetForegroundWindow(popup);
    }
}

/// Anchor the popup above the taskbar indicator (or below it when the taskbar
/// is docked at the top), clamped to the screen.
unsafe fn position_popup(popup: HWND, bar: HWND) {
    let mut anchor: RECT = std::mem::zeroed();
    let have_bar =
        !bar.is_null() && IsWindowVisible(bar) != 0 && GetWindowRect(bar, &mut anchor) != 0;
    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let screen_h = GetSystemMetrics(SM_CYSCREEN);

    let (ax, above, below) = if have_bar {
        (
            (anchor.left + anchor.right) / 2,
            anchor.top - POPUP_H - 8,
            anchor.bottom + 8,
        )
    } else {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        (pt.x, pt.y - POPUP_H - 12, pt.y + 12)
    };
    let x = (ax - POPUP_W / 2).clamp(8, (screen_w - POPUP_W - 8).max(8));
    let preferred = if above < 8 && below + POPUP_H <= screen_h - 8 {
        below
    } else {
        above
    };
    let y = preferred.clamp(8, (screen_h - POPUP_H - 8).max(8));
    SetWindowPos(popup, HWND_TOPMOST, x, y, POPUP_W, POPUP_H, SWP_SHOWWINDOW);
}

unsafe fn taskbar_window() -> (HWND, Option<RECT>) {
    let taskbar = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
    if taskbar.is_null() {
        return (null_mut(), None);
    }
    let mut rect: RECT = std::mem::zeroed();
    if GetWindowRect(taskbar, &mut rect) == 0
        || rect.right - rect.left < 200
        || rect.bottom - rect.top < 20
    {
        (taskbar, None)
    } else {
        (taskbar, Some(rect))
    }
}

/// Dock the pill inside the taskbar just left of the notification area (or
/// above the clock on a vertical taskbar). Falls back to the bottom-right of
/// the screen when no taskbar is found.
unsafe fn position_bar(bar: HWND, width: i32) {
    let (taskbar, rect) = taskbar_window();
    let mut placed = false;
    let mut x = 0;
    let mut y = 0;
    if let Some(tb) = rect {
        let tb_w = tb.right - tb.left;
        let tb_h = tb.bottom - tb.top;
        if tb_w >= tb_h {
            let tray_class = wide("TrayNotifyWnd");
            let tray = FindWindowExW(taskbar, null_mut(), tray_class.as_ptr(), null());
            let mut right = tb.right - 190 - width;
            if !tray.is_null() {
                let mut tr: RECT = std::mem::zeroed();
                if GetWindowRect(tray, &mut tr) != 0 {
                    right = tr.left - width - 6;
                }
            }
            x = right.clamp(tb.left + 4, (tb.right - width - 4).max(tb.left + 4));
            y = tb.top + ((tb_h - BAR_H) / 2).max(0);
            placed = true;
        } else {
            x = tb.left + ((tb_w - width) / 2).max(0);
            y = (tb.bottom - BAR_H - 48).max(tb.top + 4);
            placed = true;
        }
    }
    if !placed {
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        x = (sw - width - 12).max(0);
        y = (sh - BAR_H - 56).max(0);
    }
    SetWindowPos(
        bar,
        HWND_TOPMOST,
        x,
        y,
        width,
        BAR_H,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
}

/// Show the context menu. Takes `hwnd` and `autostart` by value: the menu runs
/// a modal loop that re-enters the window procedure, so no `&mut App` may be
/// alive across it.
fn show_menu(hwnd: HWND, autostart: bool) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let auto_label = wide("Start with Windows");
        AppendMenuW(
            menu,
            MF_STRING | if autostart { MF_CHECKED } else { 0 },
            ID_AUTOSTART,
            auto_label.as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        let exit_label = wide("Exit");
        AppendMenuW(menu, MF_STRING, ID_EXIT, exit_label.as_ptr());

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
    }
}

struct AppCell(UnsafeCell<Option<App>>);
// SAFETY: only touched from the thread that created the window.
unsafe impl Sync for AppCell {}

static APP: AppCell = AppCell(UnsafeCell::new(None));

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    unsafe { (*APP.0.get()).as_mut().map(f) }
}

/// One timer tick: sample, refresh the taskbar indicator and repaint the
/// popup if it is open.
fn tick() {
    let popup = with_app(|app| {
        app.sample();
        app.refresh_bar(false);
        app.sync_bar_visibility();
        app.popup
    });
    if let Some(popup) = popup {
        if !popup.is_null() && unsafe { IsWindowVisible(popup) } != 0 {
            unsafe {
                InvalidateRect(popup, null(), 0);
                UpdateWindow(popup);
            }
        }
    }
}

unsafe extern "system" fn app_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if created != 0 && message == created {
        // Explorer restarted: dock the indicator again on the new taskbar.
        with_app(|app| {
            app.refresh_bar(true);
            app.bar_shown = true;
        });
        return 0;
    }

    match message {
        WM_TIMER if wparam == TIMER_REFRESH => {
            tick();
            0
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
            // Theme, DPI or resolution changed: refresh palette and position.
            with_app(|app| {
                app.bar_light = taskbar_is_light();
                app.refresh_bar(true);
            });
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

unsafe extern "system" fn bar_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            paint_bar(hwnd);
            0
        }
        WM_LBUTTONUP => {
            if let Some((popup, bar)) = with_app(|app| (app.popup, app.bar)) {
                toggle_popup(popup, bar);
            }
            0
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            if let Some((owner, autostart)) = with_app(|app| (app.bar, app.autostart)) {
                show_menu(owner, autostart);
            }
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_DISPLAYCHANGE => {
            let width = with_app(|app| app.bar_width);
            if let Some(width) = width {
                if width > 0 {
                    position_bar(hwnd, width);
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

unsafe extern "system" fn popup_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            paint_popup(hwnd);
            0
        }
        WM_LBUTTONUP => {
            // The popup has no child controls: hit-test the three switch rows.
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if (PAD..=POPUP_W - PAD).contains(&x) {
                let index = (0..TOGGLE_LABELS.len()).find(|&i| {
                    let top = TOGGLE_TOP + i as i32 * TOGGLE_H;
                    (top..top + TOGGLE_H).contains(&y)
                });
                if let Some(index) = index {
                    with_app(|app| app.toggle_setting(index));
                    InvalidateRect(hwnd, null(), 0);
                    UpdateWindow(hwnd);
                }
            }
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

// ---- painting ------------------------------------------------------------

unsafe fn draw_text(
    hdc: HDC,
    text: &str,
    rect: &mut RECT,
    color: COLORREF,
    font: HFONT,
    format: u32,
) {
    let old = SelectObject(hdc, font as HGDIOBJ);
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT as i32);
    let w = wide(text);
    DrawTextW(hdc, w.as_ptr(), -1, rect, format);
    SelectObject(hdc, old);
}

unsafe fn text_width(hdc: HDC, text: &str, font: HFONT) -> i32 {
    let old = SelectObject(hdc, font as HGDIOBJ);
    let w = wide(text);
    let mut size = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(
        hdc,
        w.as_ptr(),
        (w.len().saturating_sub(1)) as i32,
        &mut size,
    );
    SelectObject(hdc, old);
    size.cx
}

unsafe fn measure_bar_width(hdc: HDC, app: &App, text: &str) -> i32 {
    let mut width = BAR_PAD_X * 2 + BAR_ICON;
    if !text.is_empty() {
        width += BAR_GAP + text_width(hdc, text, app.font_panel);
    }
    width.max(BAR_H)
}

unsafe fn draw_line(hdc: HDC, pen: HPEN, x1: i32, y1: i32, x2: i32, y2: i32) {
    let old = SelectObject(hdc, pen as HGDIOBJ);
    MoveToEx(hdc, x1, y1, null_mut());
    LineTo(hdc, x2, y2);
    SelectObject(hdc, old);
}

unsafe fn draw_dot(hdc: HDC, x: i32, y: i32, brush: HBRUSH) {
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);
    let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
    Ellipse(hdc, x, y, x + 8, y + 8);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
}

unsafe fn draw_switch(hdc: HDC, app: &App, x: i32, y: i32, on: bool) {
    let old_brush = SelectObject(
        hdc,
        if on {
            app.brush_switch_on as HGDIOBJ
        } else {
            app.brush_switch_off as HGDIOBJ
        },
    );
    let old_pen = SelectObject(hdc, app.pen_sep as HGDIOBJ);
    RoundRect(hdc, x, y, x + 40, y + 22, 22, 22);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);

    let kx = if on { x + 21 } else { x + 3 };
    let old_brush = SelectObject(hdc, app.brush_knob as HGDIOBJ);
    let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
    Ellipse(hdc, kx, y + 3, kx + 16, y + 25);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
}

unsafe fn draw_arc(hdc: HDC, cx: i32, cy: i32, r: f32, a0: f32, a1: f32, steps: usize) {
    let mut pts = [POINT { x: 0, y: 0 }; 33];
    let steps = steps.min(32);
    for (i, p) in pts.iter_mut().take(steps + 1).enumerate() {
        let t = i as f32 / steps as f32;
        let a = (a0 + (a1 - a0) * t).to_radians();
        *p = POINT {
            x: cx + (r * a.cos()).round() as i32,
            y: cy + (r * a.sin()).round() as i32,
        };
    }
    Polyline(hdc, pts.as_ptr(), steps as i32 + 1);
}

/// Draw a 16x16 link-state glyph using GDI vector primitives.
unsafe fn draw_link_icon(hdc: HDC, icon: LinkIcon, x: i32, y: i32, pen: HPEN, brush: HBRUSH) {
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);
    match icon {
        LinkIcon::Wifi => {
            draw_arc(hdc, x + 8, y + 13, 7.0, -140.0, -40.0, 8);
            draw_arc(hdc, x + 8, y + 13, 4.0, -140.0, -40.0, 8);
            let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
            Ellipse(hdc, x + 7, y + 12, x + 10, y + 15);
            SelectObject(hdc, old_pen);
        }
        LinkIcon::Ethernet => {
            let outline = [
                POINT { x: x + 2, y: y + 3 },
                POINT {
                    x: x + 14,
                    y: y + 3,
                },
                POINT {
                    x: x + 14,
                    y: y + 11,
                },
                POINT {
                    x: x + 2,
                    y: y + 11,
                },
                POINT { x: x + 2, y: y + 3 },
            ];
            Polyline(hdc, outline.as_ptr(), outline.len() as i32);
            MoveToEx(hdc, x + 8, y + 11, null_mut());
            LineTo(hdc, x + 8, y + 13);
            MoveToEx(hdc, x + 5, y + 14, null_mut());
            LineTo(hdc, x + 11, y + 14);
        }
        LinkIcon::Vpn => {
            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            RoundRect(hdc, x + 4, y + 8, x + 12, y + 14, 2, 2);
            draw_arc(hdc, x + 8, y + 8, 2.6, 180.0, 360.0, 8);
            MoveToEx(hdc, x + 5, y + 7, null_mut());
            LineTo(hdc, x + 5, y + 9);
            MoveToEx(hdc, x + 11, y + 7, null_mut());
            LineTo(hdc, x + 11, y + 9);
            SelectObject(hdc, old_brush);
        }
        LinkIcon::Offline => {
            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
            draw_arc(hdc, x + 8, y + 8, 5.0, 0.0, 360.0, 16);
            SelectObject(hdc, old_brush);
            MoveToEx(hdc, x + 5, y + 5, null_mut());
            LineTo(hdc, x + 11, y + 11);
        }
    }
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
}

unsafe fn paint_bar(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    with_app(|app| paint_bar_inner(hdc, app));
    EndPaint(hwnd, &ps);
}

unsafe fn paint_bar_inner(hdc: HDC, app: &App) {
    let width = app.bar_width.max(BAR_H);
    let light = app.bar_light;
    let online = app.state == Connectivity::Online;

    let old_brush = SelectObject(
        hdc,
        if light {
            app.brush_bar_light as HGDIOBJ
        } else {
            app.brush_bar_dark as HGDIOBJ
        },
    );
    let old_pen = SelectObject(
        hdc,
        if light {
            app.pen_bar_border_light as HGDIOBJ
        } else {
            app.pen_bar_border_dark as HGDIOBJ
        },
    );
    RoundRect(hdc, 0, 0, width, BAR_H, BAR_H, BAR_H);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);

    let (icon_pen, icon_brush) = match (light, online) {
        (false, true) => (app.pen_icon_dark_fg, app.brush_icon_dark_fg),
        (false, false) => (app.pen_icon_dark_red, app.brush_icon_dark_red),
        (true, true) => (app.pen_icon_light_fg, app.brush_icon_light_fg),
        (true, false) => (app.pen_icon_light_red, app.brush_icon_light_red),
    };
    let icon_x = BAR_PAD_X;
    let icon_y = (BAR_H - BAR_ICON) / 2;
    draw_link_icon(hdc, app.link_icon(), icon_x, icon_y, icon_pen, icon_brush);

    if !app.bar_text.is_empty() {
        let mut r = RECT {
            left: icon_x + BAR_ICON + BAR_GAP,
            top: 0,
            right: width - BAR_PAD_X,
            bottom: BAR_H,
        };
        let color = if online {
            if light {
                FG_LIGHT
            } else {
                FG
            }
        } else if light {
            RED_LIGHT
        } else {
            RED
        };
        draw_text(
            hdc,
            app.bar_text.as_str(),
            &mut r,
            color,
            app.font_panel,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
    }
}

unsafe fn paint_popup(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    // Paint straight from the app state: no sample, rate or history clones.
    with_app(|app| paint_popup_inner(hdc, app));
    EndPaint(hwnd, &ps);
}

unsafe fn paint_popup_inner(hdc: HDC, app: &mut App) {
    let client = RECT {
        left: 0,
        top: 0,
        right: POPUP_W,
        bottom: POPUP_H,
    };
    FillRect(hdc, &client, app.bg_brush);

    let online = app.state == Connectivity::Online;
    let bits = app.settings.use_bits;
    let total = app.total;
    let font_title = app.font_title;
    let font_value = app.font_value;
    let font_body = app.font_body;
    let font_small = app.font_small;

    // Header: title + state badge (dot + label), like the GNOME popup.
    let mut r = RECT {
        left: PAD,
        top: 12,
        right: POPUP_W - PAD,
        bottom: 38,
    };
    draw_text(
        hdc,
        "Netr",
        &mut r,
        FG,
        font_title,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );
    let state_text = if online { "Online" } else { "Offline" };
    let sw = text_width(hdc, state_text, font_body);
    let mut r = RECT {
        left: PAD,
        top: 12,
        right: POPUP_W - PAD,
        bottom: 38,
    };
    draw_text(
        hdc,
        state_text,
        &mut r,
        if online { GREEN } else { RED },
        font_body,
        DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
    );
    draw_dot(
        hdc,
        POPUP_W - PAD - sw - 14,
        21,
        if online {
            app.brush_green
        } else {
            app.brush_red
        },
    );

    // Hero: Download / Upload columns + session line.
    let mut r = RECT {
        left: PAD,
        top: 46,
        right: COL2 - 8,
        bottom: 62,
    };
    draw_text(
        hdc,
        "Download",
        &mut r,
        MUTED,
        font_small,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );
    let mut r = RECT {
        left: COL2,
        top: 46,
        right: POPUP_W - PAD,
        bottom: 62,
    };
    draw_text(
        hdc,
        "Upload",
        &mut r,
        MUTED,
        font_small,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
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
    let mut r = RECT {
        left: PAD,
        top: 62,
        right: COL2 - 8,
        bottom: 92,
    };
    draw_text(
        hdc,
        &rx_text,
        &mut r,
        FG,
        font_value,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );
    let mut r = RECT {
        left: COL2,
        top: 62,
        right: POPUP_W - PAD,
        bottom: 92,
    };
    draw_text(
        hdc,
        &tx_text,
        &mut r,
        FG,
        font_value,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );
    let primary = primary_interface(&app.samples);
    let session = session_label(online, primary);
    let mut r = RECT {
        left: PAD,
        top: 96,
        right: POPUP_W - PAD,
        bottom: 112,
    };
    draw_text(
        hdc,
        &session,
        &mut r,
        MUTED,
        font_small,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );

    // Graph + legend.
    let graph_rect = RECT {
        left: PAD,
        top: GRAPH_TOP,
        right: POPUP_W - PAD,
        bottom: GRAPH_TOP + GRAPH_H,
    };
    draw_line(
        hdc,
        app.pen_sep,
        graph_rect.left,
        graph_rect.bottom - 1,
        graph_rect.right,
        graph_rect.bottom - 1,
    );
    app.history
        .series_into(&mut app.graph_rx, &mut app.graph_tx);
    let n = app.graph_rx.len();
    let peak = app.history.peak().max(1.0);
    let gw = (graph_rect.right - graph_rect.left) as f32;
    let gh = GRAPH_H as f32;
    if n >= 2 {
        let step = gw / (n - 1) as f32;
        for (series, pen) in [(&app.graph_rx, app.pen_rx), (&app.graph_tx, app.pen_tx)] {
            let old = SelectObject(hdc, pen as HGDIOBJ);
            for (i, v) in series.iter().enumerate() {
                let x = graph_rect.left + (i as f32 * step) as i32;
                let yy = graph_rect.bottom - ((v / peak) as f32 * (gh - 2.0)) as i32;
                if i == 0 {
                    MoveToEx(hdc, x, yy, null_mut());
                } else {
                    LineTo(hdc, x, yy);
                }
            }
            SelectObject(hdc, old);
        }
    }
    let peak_text = format!("↓ peak {}", format_rate(app.history.peak(), bits));
    let tx_legend = format!("↑ {}", format_rate(total.tx, bits));
    let mut r = RECT {
        left: PAD,
        top: 194,
        right: COL2 - 8,
        bottom: 208,
    };
    draw_text(
        hdc,
        &peak_text,
        &mut r,
        GREEN,
        font_small,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );
    let mut r = RECT {
        left: COL2,
        top: 194,
        right: POPUP_W - PAD,
        bottom: 208,
    };
    draw_text(
        hdc,
        &tx_legend,
        &mut r,
        BLUE,
        font_small,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );

    // Interfaces: caption + up to six rows, optionally including down links.
    let show_inactive = app.settings.show_inactive;
    let listed = app.samples.iter().filter(|s| show_inactive || s.up).count();
    let caption = format!("Interfaces · {}", listed);
    let mut r = RECT {
        left: PAD,
        top: 216,
        right: POPUP_W - PAD,
        bottom: 232,
    };
    draw_text(
        hdc,
        &caption,
        &mut r,
        MUTED,
        font_small,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
    );
    let mut shown = 0usize;
    for (idx, s) in app.samples.iter().enumerate() {
        if !s.up && !show_inactive {
            continue;
        }
        if shown >= IFC_MAX {
            break;
        }
        let y = IFC_TOP + shown as i32 * IFC_ROW_H;
        let row_color = if s.up { FG } else { MUTED };
        let mut r = RECT {
            left: PAD,
            top: y,
            right: 124,
            bottom: y + 20,
        };
        draw_text(
            hdc,
            &s.name,
            &mut r,
            row_color,
            font_body,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
        let kind = if s.up { s.kind.label() } else { "down" };
        let mut r = RECT {
            left: 130,
            top: y,
            right: 190,
            bottom: y + 20,
        };
        draw_text(
            hdc,
            kind,
            &mut r,
            MUTED,
            font_small,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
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
        let mut r = RECT {
            left: 194,
            top: y,
            right: POPUP_W - PAD,
            bottom: y + 20,
        };
        draw_text(
            hdc,
            &rate_text,
            &mut r,
            if s.up { FG } else { MUTED },
            font_small,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
        );
        shown += 1;
    }
    if shown == 0 {
        let mut r = RECT {
            left: PAD,
            top: IFC_TOP,
            right: POPUP_W - PAD,
            bottom: IFC_TOP + 20,
        };
        draw_text(
            hdc,
            "No interfaces up",
            &mut r,
            MUTED,
            font_small,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
    }

    // Separator + three GNOME-parity switches.
    draw_line(hdc, app.pen_sep, PAD, SEP_Y, POPUP_W - PAD, SEP_Y);
    let flags = [
        app.settings.use_bits,
        app.settings.show_panel_rates,
        app.settings.show_inactive,
    ];
    for (i, label) in TOGGLE_LABELS.iter().enumerate() {
        let y = TOGGLE_TOP + i as i32 * TOGGLE_H;
        let mut r = RECT {
            left: PAD,
            top: y,
            right: POPUP_W - PAD - 52,
            bottom: y + TOGGLE_H,
        };
        draw_text(
            hdc,
            label,
            &mut r,
            FG,
            font_body,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
        draw_switch(hdc, app, POPUP_W - PAD - 40, y + 3, flags[i]);
    }
}

// ---- headless preview and benchmark --------------------------------------

/// Write a 32-bit top-down BMP from a pixel buffer.
unsafe fn save_bmp(path: &str, bits: *const u8, width: i32, height: i32) -> bool {
    use std::io::Write;
    let stride = (width * 4) as usize;
    let image = stride * height as usize;
    let mut header = Vec::with_capacity(54);
    let file_size = 54 + image;
    header.extend_from_slice(b"BM");
    header.extend_from_slice(&(file_size as u32).to_le_bytes());
    header.extend_from_slice(&[0, 0, 0, 0]);
    header.extend_from_slice(&54u32.to_le_bytes());
    header.extend_from_slice(&40u32.to_le_bytes());
    header.extend_from_slice(&width.to_le_bytes());
    header.extend_from_slice(&(-height).to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&32u16.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&(image as u32).to_le_bytes());
    header.extend_from_slice(&[0u8; 16]);
    let Ok(mut file) = std::fs::File::create(path) else {
        return false;
    };
    let pixels = std::slice::from_raw_parts(bits, image);
    file.write_all(&header).is_ok() && file.write_all(pixels).is_ok()
}

struct Gdi {
    font_title: HFONT,
    font_value: HFONT,
    font_body: HFONT,
    font_small: HFONT,
    font_panel: HFONT,
    pen_rx: HPEN,
    pen_tx: HPEN,
    pen_sep: HPEN,
    bg_brush: HBRUSH,
    brush_switch_on: HBRUSH,
    brush_switch_off: HBRUSH,
    brush_knob: HBRUSH,
    brush_green: HBRUSH,
    brush_red: HBRUSH,
    brush_bar_dark: HBRUSH,
    brush_bar_light: HBRUSH,
    pen_bar_border_dark: HPEN,
    pen_bar_border_light: HPEN,
    pen_icon_dark_fg: HPEN,
    pen_icon_dark_red: HPEN,
    pen_icon_light_fg: HPEN,
    pen_icon_light_red: HPEN,
    brush_icon_dark_fg: HBRUSH,
    brush_icon_dark_red: HBRUSH,
    brush_icon_light_fg: HBRUSH,
    brush_icon_light_red: HBRUSH,
}

impl Gdi {
    unsafe fn new() -> Self {
        let seg = wide("Segoe UI");
        Self {
            font_title: CreateFontW(
                20,
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                seg.as_ptr(),
            ),
            font_value: CreateFontW(
                22,
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                seg.as_ptr(),
            ),
            font_body: CreateFontW(
                14,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                seg.as_ptr(),
            ),
            font_small: CreateFontW(
                12,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                seg.as_ptr(),
            ),
            font_panel: CreateFontW(
                14,
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                seg.as_ptr(),
            ),
            pen_rx: CreatePen(PS_SOLID, 2, GREEN),
            pen_tx: CreatePen(PS_SOLID, 2, BLUE),
            pen_sep: CreatePen(PS_SOLID, 1, SEP),
            bg_brush: CreateSolidBrush(BG),
            brush_switch_on: CreateSolidBrush(SWITCH_ON),
            brush_switch_off: CreateSolidBrush(SWITCH_OFF),
            brush_knob: CreateSolidBrush(KNOB),
            brush_green: CreateSolidBrush(GREEN),
            brush_red: CreateSolidBrush(RED),
            brush_bar_dark: CreateSolidBrush(BAR_BG_DARK),
            brush_bar_light: CreateSolidBrush(BAR_BG_LIGHT),
            pen_bar_border_dark: CreatePen(PS_SOLID, 1, BAR_BORDER_DARK),
            pen_bar_border_light: CreatePen(PS_SOLID, 1, BAR_BORDER_LIGHT),
            pen_icon_dark_fg: CreatePen(PS_SOLID, 2, FG),
            pen_icon_dark_red: CreatePen(PS_SOLID, 2, RED),
            pen_icon_light_fg: CreatePen(PS_SOLID, 2, FG_LIGHT),
            pen_icon_light_red: CreatePen(PS_SOLID, 2, RED_LIGHT),
            brush_icon_dark_fg: CreateSolidBrush(FG),
            brush_icon_dark_red: CreateSolidBrush(RED),
            brush_icon_light_fg: CreateSolidBrush(FG_LIGHT),
            brush_icon_light_red: CreateSolidBrush(RED_LIGHT),
        }
    }

    unsafe fn destroy(&self) {
        for h in [
            self.font_title as HGDIOBJ,
            self.font_value as HGDIOBJ,
            self.font_body as HGDIOBJ,
            self.font_small as HGDIOBJ,
            self.font_panel as HGDIOBJ,
            self.pen_rx as HGDIOBJ,
            self.pen_tx as HGDIOBJ,
            self.pen_sep as HGDIOBJ,
            self.bg_brush as HGDIOBJ,
            self.brush_switch_on as HGDIOBJ,
            self.brush_switch_off as HGDIOBJ,
            self.brush_knob as HGDIOBJ,
            self.brush_green as HGDIOBJ,
            self.brush_red as HGDIOBJ,
            self.brush_bar_dark as HGDIOBJ,
            self.brush_bar_light as HGDIOBJ,
            self.pen_bar_border_dark as HGDIOBJ,
            self.pen_bar_border_light as HGDIOBJ,
            self.pen_icon_dark_fg as HGDIOBJ,
            self.pen_icon_dark_red as HGDIOBJ,
            self.pen_icon_light_fg as HGDIOBJ,
            self.pen_icon_light_red as HGDIOBJ,
            self.brush_icon_dark_fg as HGDIOBJ,
            self.brush_icon_dark_red as HGDIOBJ,
            self.brush_icon_light_fg as HGDIOBJ,
            self.brush_icon_light_red as HGDIOBJ,
        ] {
            if !h.is_null() {
                DeleteObject(h);
            }
        }
    }
}

/// Build a synthetic app state for previews and benchmarks: one Wi-Fi link
/// and one VPN, a 60-sample history, and rates derived from a fake step.
fn synthetic_app(online: bool, gdi: &Gdi) -> App {
    let mut samples = Vec::new();
    let mut prev = Vec::new();
    let mut history = History::new(60);
    if online {
        samples.push(InterfaceSample {
            name: "wlan0".into(),
            kind: LinkKind::Wifi,
            up: true,
            rx_bytes: 0,
            tx_bytes: 0,
            speed_bps: None,
        });
        samples.push(InterfaceSample {
            name: "wg0".into(),
            kind: LinkKind::Vpn,
            up: true,
            rx_bytes: 0,
            tx_bytes: 0,
            speed_bps: None,
        });
        for i in 0..60u64 {
            let rx = 40_000.0 + (i as f64 * 1_500.0).sin().abs() * 900_000.0;
            let tx = 8_000.0 + (i as f64 * 0.9).cos().abs() * 120_000.0;
            history.push(rx, tx);
        }
        prev = samples.clone();
    }
    let rates = if online {
        vec![
            Rate {
                rx: 820_000.0,
                tx: 96_000.0,
            },
            Rate {
                rx: 120_000.0,
                tx: 14_000.0,
            },
        ]
    } else {
        vec![Rate::default(); samples.len()]
    };
    let state = if online {
        Connectivity::Online
    } else {
        Connectivity::Offline
    };
    let total = totals(&samples, &rates);
    App {
        popup: null_mut(),
        bar: null_mut(),
        samples,
        prev,
        rates,
        prev_tick: None,
        state,
        total,
        history,
        autostart: false,
        settings: Settings::default(),
        bar_text: String::new(),
        bar_width: 0,
        bar_key: (false, 0, 0, false, false),
        bar_light: false,
        bar_shown: false,
        font_title: gdi.font_title,
        font_value: gdi.font_value,
        font_body: gdi.font_body,
        font_small: gdi.font_small,
        font_panel: gdi.font_panel,
        pen_rx: gdi.pen_rx,
        pen_tx: gdi.pen_tx,
        pen_sep: gdi.pen_sep,
        bg_brush: gdi.bg_brush,
        brush_switch_on: gdi.brush_switch_on,
        brush_switch_off: gdi.brush_switch_off,
        brush_knob: gdi.brush_knob,
        brush_green: gdi.brush_green,
        brush_red: gdi.brush_red,
        brush_bar_dark: gdi.brush_bar_dark,
        brush_bar_light: gdi.brush_bar_light,
        pen_bar_border_dark: gdi.pen_bar_border_dark,
        pen_bar_border_light: gdi.pen_bar_border_light,
        pen_icon_dark_fg: gdi.pen_icon_dark_fg,
        pen_icon_dark_red: gdi.pen_icon_dark_red,
        pen_icon_light_fg: gdi.pen_icon_light_fg,
        pen_icon_light_red: gdi.pen_icon_light_red,
        brush_icon_dark_fg: gdi.brush_icon_dark_fg,
        brush_icon_dark_red: gdi.brush_icon_dark_red,
        brush_icon_light_fg: gdi.brush_icon_light_fg,
        brush_icon_light_red: gdi.brush_icon_light_red,
        graph_rx: Vec::with_capacity(64),
        graph_tx: Vec::with_capacity(64),
    }
}

/// Render the popup and taskbar indicator to BMPs without a window. Used to
/// check the layout on a machine that is not running Windows (wine / CI).
pub fn preview(path: &str) {
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: POPUP_W,
            biHeight: -POPUP_H,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut core::ffi::c_void = null_mut();
        let screen = GetDC(null_mut());
        let dib = CreateDIBSection(screen, &bmi, 0, &mut bits, null_mut(), 0);
        ReleaseDC(null_mut(), screen);
        if dib.is_null() || bits.is_null() {
            errln!("could not create the preview surface");
            return;
        }
        let hdc = CreateCompatibleDC(null_mut());
        if hdc.is_null() {
            DeleteObject(dib as HGDIOBJ);
            errln!("could not create the preview DC");
            return;
        }
        let old = SelectObject(hdc, dib as HGDIOBJ);
        let gdi = Gdi::new();
        let stem = path.strip_suffix(".bmp").unwrap_or(path);

        for (online, suffix) in [(true, ""), (false, "-offline")] {
            let mut app = synthetic_app(online, &gdi);
            paint_popup_inner(hdc, &mut app);
            let file = if suffix.is_empty() {
                path.to_string()
            } else {
                format!("{stem}{suffix}.bmp")
            };
            if save_bmp(&file, bits as *const u8, POPUP_W, POPUP_H) {
                outln!("wrote {file}");
            } else {
                errln!("could not write {file}");
            }

            // Taskbar indicator strip at its natural width.
            app.bar_text = app.bar_label();
            let width = measure_bar_width(hdc, &app, &app.bar_text).max(BAR_H);
            app.bar_width = width;
            let mut pbmi: BITMAPINFO = std::mem::zeroed();
            pbmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -BAR_H,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut pbits: *mut core::ffi::c_void = null_mut();
            let pscreen = GetDC(null_mut());
            let pdib = CreateDIBSection(pscreen, &pbmi, 0, &mut pbits, null_mut(), 0);
            ReleaseDC(null_mut(), pscreen);
            if !pdib.is_null() && !pbits.is_null() {
                let phdc = CreateCompatibleDC(null_mut());
                if !phdc.is_null() {
                    let pold = SelectObject(phdc, pdib as HGDIOBJ);
                    paint_bar_inner(phdc, &app);
                    SelectObject(phdc, pold);
                    DeleteDC(phdc);
                    let bar_file = format!("{stem}-bar{suffix}.bmp");
                    if save_bmp(&bar_file, pbits as *const u8, width, BAR_H) {
                        outln!("wrote {bar_file}");
                    }
                }
                DeleteObject(pdib as HGDIOBJ);
            }
        }

        SelectObject(hdc, old);
        DeleteObject(dib as HGDIOBJ);
        DeleteDC(hdc);
        gdi.destroy();
    }
}

/// Time the per-second sample and paint paths without a window.
pub fn bench(iterations: usize) {
    let gdi = unsafe { Gdi::new() };
    let mut app = synthetic_app(true, &gdi);
    let start = std::time::Instant::now();
    for _ in 0..iterations {
        app.sample();
    }
    let sample_ns = start.elapsed().as_nanos() as f64 / iterations as f64;

    // How much of `sample` is the OS call itself?
    let start = std::time::Instant::now();
    for _ in 0..iterations {
        let _ = net::read_interfaces();
    }
    let read_ns = start.elapsed().as_nanos() as f64 / iterations as f64;

    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: POPUP_W,
            biHeight: -POPUP_H,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut core::ffi::c_void = null_mut();
        let screen = GetDC(null_mut());
        let dib = CreateDIBSection(screen, &bmi, 0, &mut bits, null_mut(), 0);
        ReleaseDC(null_mut(), screen);
        if dib.is_null() || bits.is_null() {
            errln!("could not create the bench surface");
            gdi.destroy();
            return;
        }
        let hdc = CreateCompatibleDC(null_mut());
        let old = SelectObject(hdc, dib as HGDIOBJ);

        let start = std::time::Instant::now();
        for _ in 0..iterations {
            paint_popup_inner(hdc, &mut app);
        }
        let paint_ns = start.elapsed().as_nanos() as f64 / iterations as f64;

        // Taskbar indicator paint cost.
        app.bar_text = app.bar_label();
        let bar_w = measure_bar_width(hdc, &app, &app.bar_text).max(BAR_H);
        app.bar_width = bar_w;
        let mut bbmi: BITMAPINFO = std::mem::zeroed();
        bbmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bar_w,
            biHeight: -BAR_H,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bbits: *mut core::ffi::c_void = null_mut();
        let bs = GetDC(null_mut());
        let bdib = CreateDIBSection(bs, &bbmi, 0, &mut bbits, null_mut(), 0);
        ReleaseDC(null_mut(), bs);
        let mut bar_ns = 0.0;
        if !bdib.is_null() && !bbits.is_null() {
            let bhdc = CreateCompatibleDC(null_mut());
            if !bhdc.is_null() {
                let bold = SelectObject(bhdc, bdib as HGDIOBJ);
                let start = std::time::Instant::now();
                for _ in 0..iterations {
                    paint_bar_inner(bhdc, &app);
                }
                bar_ns = start.elapsed().as_nanos() as f64 / iterations as f64;
                SelectObject(bhdc, bold);
                DeleteDC(bhdc);
            }
            DeleteObject(bdib as HGDIOBJ);
        }

        SelectObject(hdc, old);
        DeleteObject(dib as HGDIOBJ);
        DeleteDC(hdc);
        gdi.destroy();

        outln!("sample: {:.0} ns/call", sample_ns);
        outln!("  of which read_interfaces: {:.0} ns/call", read_ns);
        outln!("bar:    {:.0} ns/call", bar_ns);
        outln!("paint:  {:.0} ns/call", paint_ns);
    }
}

// ---- startup -------------------------------------------------------------

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--preview") {
        let Some(path) = args.get(i + 1) else {
            errln!("usage: netr.exe --preview <file.bmp>");
            return;
        };
        preview(path);
        return;
    }
    if args.iter().any(|a| a == "--dump") {
        // Print what the Windows API actually reports, for checking the
        // sampling path on a machine that is not running Windows.
        let samples = net::read_interfaces();
        outln!("interfaces: {}", samples.len());
        for s in &samples {
            outln!(
                "  {:<24} {:?} up={} rx={} tx={}",
                s.name,
                s.kind,
                s.up,
                s.rx_bytes,
                s.tx_bytes
            );
        }
        outln!("online: {}", net::is_online(&samples));
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--bench") {
        let n = args
            .get(i + 1)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(2000);
        bench(n);
        return;
    }

    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // One instance per session, or two timers fight over the indicator.
        let mutex = CreateMutexW(null(), 0, wide(MUTEX_NAME).as_ptr());
        if mutex.is_null() {
            return;
        }
        if GetLastError() == windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS {
            CloseHandle(mutex);
            return;
        }

        let hinstance: HINSTANCE = GetModuleHandleW(null());
        // The logo is embedded as resource ID 1 by build.rs/netr.rc; use it
        // for the application windows as well as Explorer's file icon.
        #[allow(clippy::manual_dangling_ptr)]
        let app_icon = LoadIconW(hinstance, 1 as *const u16);

        // Hidden message window owning the timer.
        let app_class = wide("NetrAppWindow");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(app_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: app_icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: app_class.as_ptr(),
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            app_class.as_ptr(),
            wide("Netr").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );
        if hwnd.is_null() {
            CloseHandle(mutex);
            return;
        }

        // Taskbar indicator window.
        let bar_class = wide("NetrBarWindow");
        let wc_bar = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(bar_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: app_icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: bar_class.as_ptr(),
        };
        RegisterClassW(&wc_bar);

        let bar = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            bar_class.as_ptr(),
            wide("Netr").as_ptr(),
            WS_POPUP,
            0,
            0,
            200,
            BAR_H,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );

        // Popup window.
        let popup_class = wide("NetrPopup");
        let wc_popup = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: app_icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: popup_class.as_ptr(),
        };
        RegisterClassW(&wc_popup);

        let popup = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            popup_class.as_ptr(),
            wide("Netr").as_ptr(),
            WS_POPUP,
            0,
            0,
            POPUP_W,
            POPUP_H,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );

        let taskbar_created = RegisterWindowMessageW(wide(TASKBAR_CREATED).as_ptr());
        TASKBAR_CREATED_MSG.store(taskbar_created, Ordering::Relaxed);

        // GDI objects for the popup and indicator, created once for the life
        // of the process.
        let gdi = Gdi::new();

        let autostart = startup::is_enabled();
        let mut app = App {
            popup,
            bar,
            samples: Vec::new(),
            prev: Vec::new(),
            rates: Vec::new(),
            prev_tick: None,
            state: Connectivity::Online,
            total: Rate::default(),
            history: History::new(60),
            autostart,
            settings: settings::load(),
            bar_text: String::new(),
            bar_width: 0,
            bar_key: (false, 0, 0, false, false),
            bar_light: taskbar_is_light(),
            bar_shown: false,
            font_title: gdi.font_title,
            font_value: gdi.font_value,
            font_body: gdi.font_body,
            font_small: gdi.font_small,
            font_panel: gdi.font_panel,
            pen_rx: gdi.pen_rx,
            pen_tx: gdi.pen_tx,
            pen_sep: gdi.pen_sep,
            bg_brush: gdi.bg_brush,
            brush_switch_on: gdi.brush_switch_on,
            brush_switch_off: gdi.brush_switch_off,
            brush_knob: gdi.brush_knob,
            brush_green: gdi.brush_green,
            brush_red: gdi.brush_red,
            brush_bar_dark: gdi.brush_bar_dark,
            brush_bar_light: gdi.brush_bar_light,
            pen_bar_border_dark: gdi.pen_bar_border_dark,
            pen_bar_border_light: gdi.pen_bar_border_light,
            pen_icon_dark_fg: gdi.pen_icon_dark_fg,
            pen_icon_dark_red: gdi.pen_icon_dark_red,
            pen_icon_light_fg: gdi.pen_icon_light_fg,
            pen_icon_light_red: gdi.pen_icon_light_red,
            brush_icon_dark_fg: gdi.brush_icon_dark_fg,
            brush_icon_dark_red: gdi.brush_icon_dark_red,
            brush_icon_light_fg: gdi.brush_icon_light_fg,
            brush_icon_light_red: gdi.brush_icon_light_red,
            graph_rx: Vec::with_capacity(64),
            graph_tx: Vec::with_capacity(64),
        };
        app.sample();
        app.refresh_bar(true);
        (*APP.0.get()) = Some(app);

        // Adopt the autostart entry if it points at an older copy of the exe.
        if let Ok(exe) = std::env::current_exe() {
            let path = exe.display().to_string();
            if startup::is_enabled() && !startup::points_at(&path) {
                startup::set_enabled(true);
            }
        }

        SetTimer(hwnd, TIMER_REFRESH, REFRESH_MS, None);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_COMMAND {
                match msg.wParam & 0xFFFF {
                    ID_AUTOSTART => {
                        with_app(|app| {
                            let enabled = !app.autostart;
                            if startup::set_enabled(enabled) {
                                app.autostart = enabled;
                            }
                        });
                        continue;
                    }
                    ID_EXIT => {
                        DestroyWindow(hwnd);
                        continue;
                    }
                    _ => {}
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Tear down: kill the timer and destroy the windows.
        KillTimer(hwnd, TIMER_REFRESH);
        if !bar.is_null() {
            DestroyWindow(bar);
        }
        if !popup.is_null() {
            DestroyWindow(popup);
        }
        (*APP.0.get()) = None;
        gdi.destroy();
        CloseHandle(mutex);
    }
}
