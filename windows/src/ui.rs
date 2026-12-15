//! Windows tray icon and popup, all Win32.
//!
//! The notification-area icon shows the live download and upload rates (two
//! colour-coded lines rendered by `netr::trayicon`), or just the link-state
//! glyph when panel rates are hidden. One hidden message window owns the tray
//! icon and a 1-second timer; a borderless popup window is painted with GDI
//! and mirrors the GNOME extension: hero rates, session line, 60-second graph
//! with legend, interface list and the same three option switches.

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
use netr::trayicon::{LinkIcon, TrayIconRenderer};

use crate::{net, settings, startup};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
    WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, GetDC,
    GetStockObject, GetTextExtentPoint32W, InvalidateRect, ReleaseDC, RoundRect, SelectObject,
    SetBkMode, SetTextColor, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FW_SEMIBOLD, HBITMAP, HBRUSH, HDC, HFONT,
    HGDIOBJ, HPEN, NULL_PEN, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    REG_DWORD,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS,
};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
    IsWindowVisible, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HICON, HWND_TOPMOST, ICONINFO,
    IDC_ARROW, MA_NOACTIVATE, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSCREEN, SM_CXSMICON,
    SM_CYSCREEN, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
    WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_PAINT, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const MUTEX_NAME: &str = "Local\\Netr";
const TASKBAR_CREATED: &str = "TaskbarCreated";
const TRAY_ICON_ID: u32 = 1;
const TRAY_MESSAGE: u32 = WM_APP + 1;
const TIMER_REFRESH: usize = 1;
/// One sample per second, matching the GNOME extension's default interval so
/// the tray readout stays live.
const REFRESH_MS: u32 = 1_000;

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

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Does the taskbar use the light theme? The tray icon picks the matching
/// GNOME light/dark palette so the tiny glyphs keep contrast.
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

// ---- reusable icon surface ------------------------------------------------

/// One DIB + memory DC + mask reused for every tray icon update. Only the
/// HICON changes; GDI bitmap handles are created once for the process.
struct IconSurface {
    size: i32,
    hdc: HDC,
    dib: HBITMAP,
    mask: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl IconSurface {
    fn new(size: i32) -> Option<Self> {
        if size < 8 {
            return None;
        }
        unsafe {
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size, // top-down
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
                return None;
            }
            let hdc = CreateCompatibleDC(null_mut());
            if hdc.is_null() {
                DeleteObject(dib as HGDIOBJ);
                return None;
            }
            let old = SelectObject(hdc, dib as HGDIOBJ);
            // 1bpp mask: 4 bytes per row for 32 px, all zero (alpha drives shape).
            let mask_bits = [0u8; 32 * 4];
            let mask = CreateBitmap(
                size,
                size,
                1,
                1,
                mask_bits.as_ptr() as *const core::ffi::c_void,
            );
            if mask.is_null() {
                SelectObject(hdc, old);
                DeleteDC(hdc);
                DeleteObject(dib as HGDIOBJ);
                return None;
            }
            Some(Self {
                size,
                hdc,
                dib,
                mask,
                old,
                bits: bits as *mut u8,
            })
        }
    }

    /// Copy BGRA pixels into the shared DIB and wrap them in a fresh HICON.
    /// `CreateIconIndirect` copies the bitmap data, so the DIB can be reused
    /// for the next frame while the returned icon stays valid.
    unsafe fn make_icon(&self, pixels: &[u8]) -> HICON {
        let expected = (self.size * self.size * 4) as usize;
        if pixels.len() != expected {
            return null_mut();
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.bits, expected);
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: self.mask,
            hbmColor: self.dib,
        };
        CreateIconIndirect(&info)
    }
}

impl Drop for IconSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old);
            DeleteDC(self.hdc);
            DeleteObject(self.dib as HGDIOBJ);
            DeleteObject(self.mask as HGDIOBJ);
        }
    }
}

// ---- application state ---------------------------------------------------

struct App {
    hwnd: HWND,
    popup: HWND,
    nid: NOTIFYICONDATAW,
    icon_added: bool,
    samples: Vec<InterfaceSample>,
    prev: Vec<InterfaceSample>,
    rates: Vec<Rate>,
    prev_tick: Option<std::time::Instant>,
    state: Connectivity,
    total: Rate,
    history: History,
    autostart: bool,
    settings: Settings,
    // Tray icon rendering: pure-Rust pixel renderer + reusable Win32 surface.
    renderer: TrayIconRenderer,
    surface: Option<IconSurface>,
    current_icon: HICON,
    // Last tooltip handed to the shell, so an unchanged tray update is
    // skipped instead of crossing into explorer.exe every second.
    last_tip: String,
    // GDI objects created once and reused for every paint.
    font_title: HFONT,
    font_value: HFONT,
    font_body: HFONT,
    font_small: HFONT,
    pen_rx: HPEN,
    pen_tx: HPEN,
    pen_sep: HPEN,
    bg_brush: HBRUSH,
    brush_switch_on: HBRUSH,
    brush_switch_off: HBRUSH,
    brush_knob: HBRUSH,
    brush_green: HBRUSH,
    brush_red: HBRUSH,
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
        // Compute the totals once per sample and let the tray icon, tooltip
        // and popup all reuse them.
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

    fn tooltip(&self) -> String {
        if self.state == Connectivity::Offline {
            return "Netr — Offline".to_string();
        }
        format!(
            "Netr — {}",
            panel_text_with(
                true,
                self.total.rx,
                self.total.tx,
                self.settings.use_bits,
                true
            )
        )
    }

    fn refresh_tray(&mut self) {
        if self.nid.hWnd.is_null() {
            return;
        }
        let online = self.state == Connectivity::Online;
        let changed = self.renderer.render_full(
            online,
            self.total.rx,
            self.total.tx,
            self.settings.show_panel_rates,
            self.link_icon(),
        );
        let need_icon = changed || self.current_icon.is_null();
        let mut new_icon: HICON = null_mut();
        if need_icon {
            if let Some(surface) = &self.surface {
                let icon = unsafe { surface.make_icon(self.renderer.pixels()) };
                if !icon.is_null() {
                    new_icon = icon;
                }
            }
        }
        let icon_changed = !new_icon.is_null();
        let tip = self.tooltip();
        let tip_changed = self.last_tip != tip;
        if self.icon_added && !icon_changed && !tip_changed {
            return;
        }

        let use_icon = if icon_changed {
            new_icon
        } else {
            self.current_icon
        };
        self.nid.uFlags = NIF_ICON | NIF_TIP;
        self.nid.hIcon = use_icon;
        let wide_tip = wide(&tip);
        let n = wide_tip.len().min(self.nid.szTip.len());
        self.nid.szTip[..n].copy_from_slice(&wide_tip[..n]);

        let message = if self.icon_added { NIM_MODIFY } else { NIM_ADD };
        let ok = unsafe { Shell_NotifyIconW(message, &self.nid) != 0 };
        if ok {
            self.icon_added = true;
            self.last_tip = tip;
            if icon_changed {
                let old = self.current_icon;
                self.current_icon = new_icon;
                // Destroy the previous icon only after the shell accepted the
                // replacement.
                if !old.is_null() {
                    unsafe { DestroyIcon(old) };
                }
            }
        } else if icon_changed {
            // Keep the old icon visible and retry the new pixels next tick.
            unsafe { DestroyIcon(new_icon) };
            self.renderer.invalidate();
        }
    }

    /// Flip one of the three GNOME-parity switches, persist it and refresh
    /// the tray icon/tooltip immediately.
    fn toggle_setting(&mut self, index: usize) {
        match index {
            0 => self.settings.use_bits = !self.settings.use_bits,
            1 => self.settings.show_panel_rates = !self.settings.show_panel_rates,
            2 => self.settings.show_inactive = !self.settings.show_inactive,
            _ => return,
        }
        settings::save(&self.settings);
        self.refresh_tray();
    }
}

// ---- window procedures ---------------------------------------------------

/// Toggle the popup window. Takes the handle by value so no `&mut App` is
/// alive while `ShowWindow`/`SetForegroundWindow` pump messages.
fn toggle_popup(popup: HWND) {
    if popup.is_null() {
        return;
    }
    unsafe {
        if IsWindowVisible(popup) != 0 {
            ShowWindow(popup, SW_HIDE);
            return;
        }
        position_popup(popup);
        ShowWindow(popup, SW_SHOWNOACTIVATE);
        UpdateWindow(popup);
        SetForegroundWindow(popup);
    }
}

/// Anchor the popup above the notification area, near the cursor, clamped to
/// the screen.
unsafe fn position_popup(popup: HWND) {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let screen_h = GetSystemMetrics(SM_CYSCREEN);
    let x = (pt.x - POPUP_W / 2).clamp(8, (screen_w - POPUP_W - 8).max(8));
    let y = (pt.y - POPUP_H - 12).clamp(8, (screen_h - POPUP_H - 8).max(8));
    SetWindowPos(popup, HWND_TOPMOST, x, y, POPUP_W, POPUP_H, SWP_SHOWWINDOW);
}

/// Show the tray context menu. Takes `hwnd` and `autostart` by value: the
/// menu runs a modal loop that re-enters the window procedure, so no `&mut App`
/// may be alive across it.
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

/// One timer tick: sample, refresh the tray icon/tooltip, and repaint the
/// popup if it is open.
fn tick() {
    let popup = with_app(|app| {
        app.sample();
        app.refresh_tray();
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

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if created != 0 && message == created {
        // Explorer restarted and dropped every tray icon; put ours back.
        with_app(|app| {
            app.icon_added = false;
            app.renderer.invalidate();
            app.refresh_tray();
        });
        return 0;
    }

    match message {
        WM_TIMER if wparam == TIMER_REFRESH => {
            tick();
            0
        }
        WM_SETTINGCHANGE => {
            // Theme or DPI settings changed: refresh the icon palette.
            with_app(|app| {
                app.renderer.set_light(taskbar_is_light());
                app.refresh_tray();
            });
            0
        }
        TRAY_MESSAGE => {
            // NOTIFYICON_VERSION_4 packs the event in the low word of lParam.
            let event = (lparam & 0xFFFF) as u32;
            match event {
                WM_LBUTTONUP => {
                    // Copy the handle out and release the borrow before
                    // ShowWindow/SetForegroundWindow pump messages.
                    if let Some(popup) = with_app(|app| app.popup) {
                        toggle_popup(popup);
                    }
                    0
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    if let Some((hwnd, autostart)) = with_app(|app| (app.hwnd, app.autostart)) {
                        show_menu(hwnd, autostart);
                    }
                    0
                }
                _ => DefWindowProcW(hwnd, message, wparam, lparam),
            }
        }
        WM_DESTROY => {
            PostQuitMessage(0);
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

unsafe fn draw_line(hdc: HDC, pen: HPEN, x1: i32, y1: i32, x2: i32, y2: i32) {
    let old = SelectObject(hdc, pen as HGDIOBJ);
    windows_sys::Win32::Graphics::Gdi::MoveToEx(hdc, x1, y1, null_mut());
    windows_sys::Win32::Graphics::Gdi::LineTo(hdc, x2, y2);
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
                    windows_sys::Win32::Graphics::Gdi::MoveToEx(hdc, x, yy, null_mut());
                } else {
                    windows_sys::Win32::Graphics::Gdi::LineTo(hdc, x, yy);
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

/// Write a raw BGRA icon buffer (from the tray renderer) as a BMP.
fn save_icon_bmp(path: &str, size: u32, pixels: &[u8]) -> bool {
    let expected = (size * size * 4) as usize;
    if pixels.len() != expected {
        return false;
    }
    unsafe { save_bmp(path, pixels.as_ptr(), size as i32, size as i32) }
}

struct Gdi {
    font_title: HFONT,
    font_value: HFONT,
    font_body: HFONT,
    font_small: HFONT,
    pen_rx: HPEN,
    pen_tx: HPEN,
    pen_sep: HPEN,
    bg_brush: HBRUSH,
    brush_switch_on: HBRUSH,
    brush_switch_off: HBRUSH,
    brush_knob: HBRUSH,
    brush_green: HBRUSH,
    brush_red: HBRUSH,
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
            pen_rx: CreatePen(PS_SOLID, 2, GREEN),
            pen_tx: CreatePen(PS_SOLID, 2, BLUE),
            pen_sep: CreatePen(PS_SOLID, 1, SEP),
            bg_brush: CreateSolidBrush(BG),
            brush_switch_on: CreateSolidBrush(SWITCH_ON),
            brush_switch_off: CreateSolidBrush(SWITCH_OFF),
            brush_knob: CreateSolidBrush(KNOB),
            brush_green: CreateSolidBrush(GREEN),
            brush_red: CreateSolidBrush(RED),
        }
    }

    unsafe fn destroy(&self) {
        for h in [
            self.font_title as HGDIOBJ,
            self.font_value as HGDIOBJ,
            self.font_body as HGDIOBJ,
            self.font_small as HGDIOBJ,
            self.pen_rx as HGDIOBJ,
            self.pen_tx as HGDIOBJ,
            self.pen_sep as HGDIOBJ,
            self.bg_brush as HGDIOBJ,
            self.brush_switch_on as HGDIOBJ,
            self.brush_switch_off as HGDIOBJ,
            self.brush_knob as HGDIOBJ,
            self.brush_green as HGDIOBJ,
            self.brush_red as HGDIOBJ,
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
        hwnd: null_mut(),
        popup: null_mut(),
        nid: unsafe { std::mem::zeroed() },
        icon_added: false,
        samples,
        prev,
        rates,
        prev_tick: None,
        state,
        total,
        history,
        autostart: false,
        settings: Settings::default(),
        renderer: TrayIconRenderer::new(16, false),
        surface: None,
        current_icon: null_mut(),
        last_tip: String::new(),
        font_title: gdi.font_title,
        font_value: gdi.font_value,
        font_body: gdi.font_body,
        font_small: gdi.font_small,
        pen_rx: gdi.pen_rx,
        pen_tx: gdi.pen_tx,
        pen_sep: gdi.pen_sep,
        bg_brush: gdi.bg_brush,
        brush_switch_on: gdi.brush_switch_on,
        brush_switch_off: gdi.brush_switch_off,
        brush_knob: gdi.brush_knob,
        brush_green: gdi.brush_green,
        brush_red: gdi.brush_red,
        graph_rx: Vec::with_capacity(64),
        graph_tx: Vec::with_capacity(64),
    }
}

/// Render the popup and tray icon to BMPs without a window. Used to check the
/// layout on a machine that is not running Windows (under wine, or in CI).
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
            eprintln!("could not create the preview surface");
            return;
        }
        let hdc = CreateCompatibleDC(null_mut());
        if hdc.is_null() {
            DeleteObject(dib as HGDIOBJ);
            eprintln!("could not create the preview DC");
            return;
        }
        let old = SelectObject(hdc, dib as HGDIOBJ);
        let gdi = Gdi::new();

        let icon_size = {
            let s = GetSystemMetrics(SM_CXSMICON);
            if s >= 8 {
                s as u32
            } else {
                16
            }
        };

        for (online, suffix) in [(true, ""), (false, "-offline")] {
            let mut app = synthetic_app(online, &gdi);
            paint_popup_inner(hdc, &mut app);
            // `path` may already end in .bmp: the offline variant goes beside
            // it as <stem>-offline.bmp rather than doubling the extension.
            let stem = path.strip_suffix(".bmp").unwrap_or(path);
            let file = if suffix.is_empty() {
                path.to_string()
            } else {
                format!("{stem}{suffix}.bmp")
            };
            if save_bmp(&file, bits as *const u8, POPUP_W, POPUP_H) {
                println!("wrote {file}");
            } else {
                eprintln!("could not write {file}");
            }

            app.renderer = TrayIconRenderer::new(icon_size, false);
            app.renderer.render(online, app.total.rx, app.total.tx);
            let icon_file = format!("{stem}-icon{suffix}.bmp");
            if save_icon_bmp(&icon_file, icon_size, app.renderer.pixels()) {
                println!("wrote {icon_file}");
            }
        }

        SelectObject(hdc, old);
        DeleteObject(dib as HGDIOBJ);
        DeleteDC(hdc);
        gdi.destroy();
    }
}

/// Time the per-second sample, icon render and paint paths without a window.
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

    // Icon render: change the value every call so every call rasterises.
    let mut renderer = TrayIconRenderer::new(16, false);
    let start = std::time::Instant::now();
    for i in 0..iterations {
        let rx = 500_000.0 + (i % 4096) as f64 * 1024.0;
        renderer.render_full(true, rx, 120_000.0, true, LinkIcon::Wifi);
    }
    let icon_ns = start.elapsed().as_nanos() as f64 / iterations as f64;

    // Paint cost: reuse one DIB and time paint_popup_inner.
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
            eprintln!("could not create the bench surface");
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

        SelectObject(hdc, old);
        DeleteObject(dib as HGDIOBJ);
        DeleteDC(hdc);
        gdi.destroy();

        println!("sample: {:.0} ns/call", sample_ns);
        println!("  of which read_interfaces: {:.0} ns/call", read_ns);
        println!("icon:   {:.0} ns/call", icon_ns);
        println!("paint:  {:.0} ns/call", paint_ns);
    }
}

/// Exercise the complete icon update path (renderer -> DIB -> HICON swap) and
/// report GDI/USER handle counts before, during and after cleanup.
pub fn icon_bench(iterations: usize) {
    unsafe {
        let process = GetCurrentProcess();
        let gdi_before = GetGuiResources(process, GR_GDIOBJECTS);
        let user_before = GetGuiResources(process, GR_USEROBJECTS);

        let surface = IconSurface::new(16);
        let mut renderer = TrayIconRenderer::new(16, false);
        let mut current: HICON = null_mut();
        let mut created = 0usize;
        let start = std::time::Instant::now();
        for i in 0..iterations {
            let online = i % 17 != 0;
            let rx = 500_000.0 + (i % 4096) as f64 * 1024.0;
            let tx = 120_000.0 + (i % 512) as f64 * 256.0;
            let show_rates = i % 23 != 0;
            let icon = match i % 4 {
                0 => LinkIcon::Wifi,
                1 => LinkIcon::Ethernet,
                2 => LinkIcon::Vpn,
                _ => LinkIcon::Offline,
            };
            if renderer.render_full(online, rx, tx, show_rates, icon) {
                if let Some(surface) = &surface {
                    let icon = surface.make_icon(renderer.pixels());
                    if !icon.is_null() {
                        if !current.is_null() {
                            DestroyIcon(current);
                        }
                        current = icon;
                        created += 1;
                    }
                }
            }
        }
        let ns = start.elapsed().as_nanos() as f64 / iterations.max(1) as f64;
        let gdi_during = GetGuiResources(process, GR_GDIOBJECTS);
        let user_during = GetGuiResources(process, GR_USEROBJECTS);
        if !current.is_null() {
            DestroyIcon(current);
        }
        drop(surface);
        let gdi_after = GetGuiResources(process, GR_GDIOBJECTS);
        let user_after = GetGuiResources(process, GR_USEROBJECTS);

        println!("icon updates: {created} icons over {iterations} ticks, {ns:.0} ns/tick");
        println!("GDI objects:  before={gdi_before} during={gdi_during} after={gdi_after}");
        println!("USER objects: before={user_before} during={user_during} after={user_after}");
    }
}

// ---- startup -------------------------------------------------------------

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--preview") {
        let Some(path) = args.get(i + 1) else {
            eprintln!("usage: netr.exe --preview <file.bmp>");
            return;
        };
        preview(path);
        return;
    }
    if args.iter().any(|a| a == "--dump") {
        // Print what the Windows API actually reports, for checking the
        // sampling path on a machine that is not running Windows.
        let samples = net::read_interfaces();
        println!("interfaces: {}", samples.len());
        for s in &samples {
            println!(
                "  {:<24} {:?} up={} rx={} tx={}",
                s.name, s.kind, s.up, s.rx_bytes, s.tx_bytes
            );
        }
        println!("online: {}", net::is_online(&samples));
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
    if let Some(i) = args.iter().position(|a| a == "--icon-bench") {
        let n = args
            .get(i + 1)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1000);
        icon_bench(n);
        return;
    }

    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // One instance per session, or two timers fight over the tray.
        let mutex = CreateMutexW(null(), 0, wide(MUTEX_NAME).as_ptr());
        if mutex.is_null() {
            return;
        }
        if GetLastError() == windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS {
            CloseHandle(mutex);
            return;
        }

        let hinstance: HINSTANCE = GetModuleHandleW(null());

        // Hidden tray window.
        let tray_class = wide("NetrTrayWindow");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tray_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: tray_class.as_ptr(),
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            tray_class.as_ptr(),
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

        // Popup window.
        let popup_class = wide("NetrPopup");
        let wc2 = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: popup_class.as_ptr(),
        };
        RegisterClassW(&wc2);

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

        // Render the icon at the size the notification area actually asks
        // for (16 px at 100%, 20/24/32 px at 125/150/200% DPI).
        let icon_size = {
            let s = GetSystemMetrics(SM_CXSMICON);
            if s >= 8 {
                s as u32
            } else {
                16
            }
        };
        let light_taskbar = taskbar_is_light();
        let renderer = TrayIconRenderer::new(icon_size, light_taskbar);
        let surface = IconSurface::new(icon_size as i32);

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = TRAY_MESSAGE;

        // GDI objects for the popup, created once for the life of the process.
        let gdi = Gdi::new();

        let autostart = startup::is_enabled();
        let mut app = App {
            hwnd,
            popup,
            nid,
            icon_added: false,
            samples: Vec::new(),
            prev: Vec::new(),
            rates: Vec::new(),
            prev_tick: None,
            state: Connectivity::Online,
            total: Rate::default(),
            history: History::new(60),
            autostart,
            settings: settings::load(),
            renderer,
            surface,
            current_icon: null_mut(),
            last_tip: String::new(),
            font_title: gdi.font_title,
            font_value: gdi.font_value,
            font_body: gdi.font_body,
            font_small: gdi.font_small,
            pen_rx: gdi.pen_rx,
            pen_tx: gdi.pen_tx,
            pen_sep: gdi.pen_sep,
            bg_brush: gdi.bg_brush,
            brush_switch_on: gdi.brush_switch_on,
            brush_switch_off: gdi.brush_switch_off,
            brush_knob: gdi.brush_knob,
            brush_green: gdi.brush_green,
            brush_red: gdi.brush_red,
            graph_rx: Vec::with_capacity(64),
            graph_tx: Vec::with_capacity(64),
        };
        app.sample();
        app.refresh_tray();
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

        // Tear down: remove the icon, kill the timer, free the icons.
        with_app(|app| {
            if app.icon_added {
                Shell_NotifyIconW(NIM_DELETE, &app.nid);
            }
            if !app.current_icon.is_null() {
                DestroyIcon(app.current_icon);
                app.current_icon = null_mut();
            }
        });
        KillTimer(hwnd, TIMER_REFRESH);
        if !popup.is_null() {
            DestroyWindow(popup);
        }
        // Dropping App releases the reusable icon surface (DC, DIB, mask).
        (*APP.0.get()) = None;
        gdi.destroy();
        CloseHandle(mutex);
    }
}
