//! Windows tray icon and popup, all Win32.
//!
//! One hidden message window owns the tray icon and a 1-second timer. A
//! borderless popup window is painted with GDI; there is no WebView, no
//! Electron, and no third-party UI crate.

#![cfg(windows)]

use std::cell::UnsafeCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

use netr::core::{
    format_rate, primary_interface, rates_between_into, resolve_state, totals, Connectivity,
    History, InterfaceSample, LinkKind, Rate,
};

use crate::{net, startup};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, ReleaseDC,
    SelectObject, SetBkMode,
    SetTextColor, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FW_SEMIBOLD, HDC, HFONT, HGDIOBJ,
    HBRUSH, HPEN, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, IsWindowVisible, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HICON, HWND_TOPMOST, ICONINFO,
    IDC_ARROW, MA_NOACTIVATE, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSCREEN,
    SM_CYSCREEN, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
    WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const MUTEX_NAME: &str = "Local\\Netr";
const TASKBAR_CREATED: &str = "TaskbarCreated";
const TRAY_ICON_ID: u32 = 1;
const TRAY_MESSAGE: u32 = WM_APP + 1;
const TIMER_REFRESH: usize = 1;
const TIMER_POPUP: usize = 2;
/// The tray tooltip does not need per-second accuracy; 5 s keeps the icon
/// honest at a fifth of the wakeups.
const REFRESH_MS: u32 = 5_000;
/// While the popup is open the graph wants a sample every second.
const POPUP_MS: u32 = 1_000;

const POPUP_W: i32 = 320;
const POPUP_H: i32 = 300;

const ID_AUTOSTART: usize = 1001;
const ID_EXIT: usize = 1002;

// Palette (dark).
const BG: COLORREF = 0x00202020; // BGR
const FG: COLORREF = 0x00F0F0F0;
const MUTED: COLORREF = 0x00A0A0A0;
const GREEN: COLORREF = 0x0089E357;
const BLUE: COLORREF = 0x00F99E5C;
const RED: COLORREF = 0x00727BFF;

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

// ---- application state ---------------------------------------------------

struct App {
    hwnd: HWND,
    popup: HWND,
    nid: NOTIFYICONDATAW,
    icon_online: HICON,
    icon_offline: HICON,
    icon_added: bool,
    samples: Vec<InterfaceSample>,
    prev: Vec<InterfaceSample>,
    rates: Vec<Rate>,
    prev_tick: Option<std::time::Instant>,
    state: Connectivity,
    history: History,
    autostart: bool,
    // Last icon and tooltip handed to the shell, so an unchanged tray update
    // is skipped instead of crossing into explorer.exe every second.
    last_icon: HICON,
    last_tip: String,
    // GDI objects created once and reused for every paint. Creating three
    // fonts, two pens and a brush per frame was the bulk of the paint cost.
    font_title: HFONT,
    font_body: HFONT,
    font_small: HFONT,
    pen_rx: HPEN,
    pen_tx: HPEN,
    bg_brush: HBRUSH,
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

        if self.state == Connectivity::Online && elapsed > 0.0 {
            let t = totals(&self.samples, &self.rates);
            self.history.push(t.rx, t.tx);
        }
    }

    fn tooltip(&self) -> String {
        if self.state == Connectivity::Offline {
            return "Netr — Offline".to_string();
        }
        let t = totals(&self.samples, &self.rates);
        format!(
            "Netr — ↓ {}  ↑ {}",
            format_rate(t.rx, false),
            format_rate(t.tx, false)
        )
    }

    fn refresh_tray(&mut self) {
        if self.nid.hWnd.is_null() {
            return;
        }
        let icon = if self.state == Connectivity::Online {
            self.icon_online
        } else {
            self.icon_offline
        };
        let tip = self.tooltip();
        // Only talk to the shell when something actually changed: an
        // unchanged NIM_MODIFY is a cross-process call for no visible effect.
        if self.icon_added && self.last_icon == icon && self.last_tip == tip {
            return;
        }
        self.nid.uFlags = NIF_ICON | NIF_TIP;
        self.nid.hIcon = icon;
        let wide_tip = wide(&tip);
        let n = wide_tip.len().min(self.nid.szTip.len());
        self.nid.szTip[..n].copy_from_slice(&wide_tip[..n]);

        let message = if self.icon_added { NIM_MODIFY } else { NIM_ADD };
        unsafe {
            if Shell_NotifyIconW(message, &self.nid) != 0 {
                self.icon_added = true;
                self.last_icon = icon;
                self.last_tip = tip;
            }
        }
    }

}

/// Toggle the popup window. Takes the window handle by value so no `&mut App`
/// is alive while `ShowWindow`/`SetForegroundWindow` pump messages.
fn toggle_popup(popup: HWND) {
    unsafe {
        if IsWindowVisible(popup) != 0 {
            ShowWindow(popup, SW_HIDE);
            // Stop the fast timer: the tray timer alone is enough when the
            // popup is closed.
            KillTimer(popup, TIMER_POPUP);
            return;
        }
        position_popup(popup);
        ShowWindow(popup, SW_SHOWNOACTIVATE);
        UpdateWindow(popup);
        SetForegroundWindow(popup);
        // Sample every second only while the popup is on screen.
        SetTimer(popup, TIMER_POPUP, POPUP_MS, None);
    }
}

/// Anchor the popup above the tray, near the cursor, clamped to the screen.
unsafe fn position_popup(popup: HWND) {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let screen_h = GetSystemMetrics(SM_CYSCREEN);
    let x = (pt.x - POPUP_W / 2).clamp(8, (screen_w - POPUP_W - 8).max(8));
    let y = (pt.y - POPUP_H - 12).clamp(8, (screen_h - POPUP_H - 8).max(8));
    SetWindowPos(
        popup,
        HWND_TOPMOST,
        x,
        y,
        POPUP_W,
        POPUP_H,
        SWP_SHOWWINDOW,
    );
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

unsafe fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    (*APP.0.get()).as_mut().map(f)
}

// ---- icons ---------------------------------------------------------------

/// A filled circle with a soft edge, drawn into a 32-bit DIB and wrapped in an
/// HICON. Built once per state at startup.
fn make_dot_icon(color: COLORREF) -> HICON {
    const SIZE: i32 = 32;
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE, // top-down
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
            return null_mut();
        }

        let r = (color & 0xFF) as f32;
        let g = ((color >> 8) & 0xFF) as f32;
        let b = ((color >> 16) & 0xFF) as f32;

        let px = bits as *mut u8;
        let cx = 15.5_f32;
        let cy = 15.5_f32;
        let radius = 8.5_f32;
        for y in 0..SIZE {
            for x in 0..SIZE {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let dist = (dx * dx + dy * dy).sqrt();
                let alpha = ((radius + 1.0 - dist).clamp(0.0, 1.0) * 255.0) as u8;
                let idx = ((y * SIZE + x) * 4) as usize;
                *px.add(idx) = b as u8;
                *px.add(idx + 1) = g as u8;
                *px.add(idx + 2) = r as u8;
                *px.add(idx + 3) = alpha;
            }
        }

        let mask = CreateBitmap(SIZE, SIZE, 1, 1, null());
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: dib,
        };
        let icon = CreateIconIndirect(&info);
        DeleteObject(dib as HGDIOBJ);
        DeleteObject(mask as HGDIOBJ);
        icon
    }
}

// ---- window procedures ---------------------------------------------------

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
            app.refresh_tray();
        });
        return 0;
    }

    match message {
        WM_TIMER if wparam == TIMER_REFRESH => {
            with_app(|app| {
                app.sample();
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
                    if let Some((hwnd, autostart)) =
                        with_app(|app| (app.hwnd, app.autostart))
                    {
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
        WM_TIMER if wparam == TIMER_POPUP => {
            with_app(|app| {
                app.sample();
                app.refresh_tray();
            });
            UpdateWindow(hwnd);
            0
        }
        WM_PAINT => {
            paint_popup(hwnd);
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                ShowWindow(hwnd, SW_HIDE);
                KillTimer(hwnd, TIMER_POPUP);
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
    let client = RECT { left: 0, top: 0, right: POPUP_W, bottom: POPUP_H };
    FillRect(hdc, &client, app.bg_brush);

    let online = app.state == Connectivity::Online;
    let total = totals(&app.samples, &app.rates);

    let font_title = app.font_title;
    let font_body = app.font_body;
    let font_small = app.font_small;

    let mut y = 14;
    // Header: title + state.
    let mut r = RECT { left: 16, top: y, right: POPUP_W - 16, bottom: y + 26 };
    draw_text(hdc, "Netr", &mut r, FG, font_title, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
    let state_text = if online { "Online" } else { "Offline" };
    let mut r = RECT { left: 16, top: y, right: POPUP_W - 16, bottom: y + 26 };
    draw_text(
        hdc,
        state_text,
        &mut r,
        if online { GREEN } else { RED },
        font_body,
        DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
    );
    y += 34;

    // Rates.
    let mut r = RECT { left: 16, top: y, right: POPUP_W - 16, bottom: y + 22 };
    if online {
        let text = format!(
            "↓ {}    ↑ {}",
            format_rate(total.rx, false),
            format_rate(total.tx, false)
        );
        draw_text(hdc, &text, &mut r, FG, font_title, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
    } else {
        draw_text(hdc, "No network connection", &mut r, MUTED, font_body, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
    }
    y += 30;

    // Graph. The series is copied into the app's scratch buffers, which keep
    // their capacity across paints.
    let graph_h = 70;
    let graph_rect = RECT { left: 16, top: y, right: POPUP_W - 16, bottom: y + graph_h };
    app.history.series_into(&mut app.graph_rx, &mut app.graph_tx);
    let n = app.graph_rx.len();
    let peak = app.history.peak().max(1.0);
    let gw = (graph_rect.right - graph_rect.left) as f32;
    let gh = graph_h as f32;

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
    y += graph_h + 10;

    // Interface rows. `rates` is index-aligned with `samples`.
    let primary = primary_interface(&app.samples).map(|i| i.name.clone());
    let mut shown = 0;
    for (idx, s) in app.samples.iter().enumerate() {
        if !s.up {
            continue;
        }
        if shown >= 5 {
            break;
        }
        let mut r = RECT { left: 16, top: y, right: POPUP_W - 16, bottom: y + 20 };
        let kind = match s.kind {
            LinkKind::Wifi => "Wi-Fi",
            LinkKind::Ethernet => "Ethernet",
            LinkKind::Vpn => "VPN",
            LinkKind::Other => "Other",
        };
        let marker = if Some(&s.name) == primary.as_ref() { "● " } else { "  " };
        let label = format!("{}{} · {}", marker, s.name, kind);
        draw_text(hdc, &label, &mut r, FG, font_body, DT_LEFT | DT_SINGLELINE | DT_VCENTER);

        let rate = app.rates.get(idx).copied().unwrap_or_default();
        let text = format!("↓ {}  ↑ {}", format_rate(rate.rx, false), format_rate(rate.tx, false));
        let mut r = RECT { left: 16, top: y, right: POPUP_W - 16, bottom: y + 20 };
        draw_text(hdc, &text, &mut r, MUTED, font_small, DT_RIGHT | DT_SINGLELINE | DT_VCENTER);
        y += 22;
        shown += 1;
    }
    if shown == 0 {
        let mut r = RECT { left: 16, top: y, right: POPUP_W - 16, bottom: y + 20 };
        draw_text(hdc, "No interfaces up", &mut r, MUTED, font_small, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
    }
}


// ---- headless preview and benchmark --------------------------------------

/// Write a 32-bit top-down BMP from a DIB's pixel buffer.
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

/// Build a synthetic app state for previews and benchmarks: one Wi-Fi link
/// and one VPN, a 60-sample history, and rates derived from a fake step.
fn synthetic_app(online: bool) -> App {
    let mut samples = Vec::new();
    let mut prev = Vec::new();
    let mut history = History::new(60);
    if online {
        samples.push(InterfaceSample {
            name: "Wi-Fi".into(),
            kind: LinkKind::Wifi,
            up: true,
            rx_bytes: 0,
            tx_bytes: 0,
            speed_bps: None,
        });
        samples.push(InterfaceSample {
            name: "VPN".into(),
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
            Rate { rx: 820_000.0, tx: 96_000.0 },
            Rate { rx: 120_000.0, tx: 14_000.0 },
        ]
    } else {
        vec![Rate::default(); samples.len()]
    };
    App {
        hwnd: null_mut(),
        popup: null_mut(),
        nid: unsafe { std::mem::zeroed() },
        icon_online: null_mut(),
        icon_offline: null_mut(),
        icon_added: false,
        samples,
        prev,
        rates,
        prev_tick: None,
        state: if online { Connectivity::Online } else { Connectivity::Offline },
        history,
        autostart: false,
        last_icon: null_mut(),
        last_tip: String::new(),
        font_title: null_mut(),
        font_body: null_mut(),
        font_small: null_mut(),
        pen_rx: null_mut(),
        pen_tx: null_mut(),
        bg_brush: null_mut(),
        graph_rx: Vec::with_capacity(64),
        graph_tx: Vec::with_capacity(64),
    }
}

/// Render the popup to a BMP without a window. Used to check the layout on a
/// machine that is not running Windows (under wine, or in CI).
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

        let seg = wide("Segoe UI");
        let font_title = CreateFontW(20, 0, 0, 0, FW_SEMIBOLD as i32, 0, 0, 0, 0, 0, 0,
            CLEARTYPE_QUALITY as u32, 0, seg.as_ptr());
        let font_body = CreateFontW(14, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0,
            CLEARTYPE_QUALITY as u32, 0, seg.as_ptr());
        let font_small = CreateFontW(12, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0,
            CLEARTYPE_QUALITY as u32, 0, seg.as_ptr());
        let pen_rx = CreatePen(PS_SOLID, 2, GREEN);
        let pen_tx = CreatePen(PS_SOLID, 2, BLUE);
        let bg_brush = CreateSolidBrush(BG);

        for (online, suffix) in [(true, ""), (false, "-offline")] {
            let mut app = synthetic_app(online);
            app.font_title = font_title;
            app.font_body = font_body;
            app.font_small = font_small;
            app.pen_rx = pen_rx;
            app.pen_tx = pen_tx;
            app.bg_brush = bg_brush;
            paint_popup_inner(hdc, &mut app);
            // `path` may already end in .bmp: the offline variant goes beside
            // it as <stem>-offline.bmp rather than doubling the extension.
            let file = if suffix.is_empty() {
                path.to_string()
            } else if let Some(stem) = path.strip_suffix(".bmp") {
                format!("{stem}{suffix}.bmp")
            } else {
                format!("{path}{suffix}.bmp")
            };
            if save_bmp(&file, bits as *const u8, POPUP_W, POPUP_H) {
                println!("wrote {file}");
            } else {
                eprintln!("could not write {file}");
            }
        }

        SelectObject(hdc, old);
        DeleteObject(dib as HGDIOBJ);
        DeleteDC(hdc);
        DeleteObject(font_title as HGDIOBJ);
        DeleteObject(font_body as HGDIOBJ);
        DeleteObject(font_small as HGDIOBJ);
        DeleteObject(pen_rx as HGDIOBJ);
        DeleteObject(pen_tx as HGDIOBJ);
        DeleteObject(bg_brush as HGDIOBJ);
    }
}

/// Time the per-second sample + paint path without a window.
pub fn bench(iterations: usize) {
    let mut app = synthetic_app(true);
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
            return;
        }
        let hdc = CreateCompatibleDC(null_mut());
        let old = SelectObject(hdc, dib as HGDIOBJ);
        let seg = wide("Segoe UI");
        app.font_title = CreateFontW(20, 0, 0, 0, FW_SEMIBOLD as i32, 0, 0, 0, 0, 0, 0,
            CLEARTYPE_QUALITY as u32, 0, seg.as_ptr());
        app.font_body = CreateFontW(14, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0,
            CLEARTYPE_QUALITY as u32, 0, seg.as_ptr());
        app.font_small = CreateFontW(12, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0,
            CLEARTYPE_QUALITY as u32, 0, seg.as_ptr());
        app.pen_rx = CreatePen(PS_SOLID, 2, GREEN);
        app.pen_tx = CreatePen(PS_SOLID, 2, BLUE);
        app.bg_brush = CreateSolidBrush(BG);

        let start = std::time::Instant::now();
        for _ in 0..iterations {
            paint_popup_inner(hdc, &mut app);
        }
        let paint_ns = start.elapsed().as_nanos() as f64 / iterations as f64;

        SelectObject(hdc, old);
        DeleteObject(dib as HGDIOBJ);
        DeleteDC(hdc);
        DeleteObject(app.font_title as HGDIOBJ);
        DeleteObject(app.font_body as HGDIOBJ);
        DeleteObject(app.font_small as HGDIOBJ);
        DeleteObject(app.pen_rx as HGDIOBJ);
        DeleteObject(app.pen_tx as HGDIOBJ);
        DeleteObject(app.bg_brush as HGDIOBJ);

        println!("sample: {:.0} ns/call", sample_ns);
        println!("  of which read_interfaces: {:.0} ns/call", read_ns);
        println!("paint:  {:.0} ns/call", paint_ns);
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

        let icon_online = make_dot_icon(rgb(0x57, 0xE3, 0x89));
        let icon_offline = make_dot_icon(rgb(0xFF, 0x7B, 0x72));

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = TRAY_MESSAGE;
        nid.hIcon = icon_online;

        // GDI objects for the popup, created once for the life of the process.
        let seg = wide("Segoe UI");
        let font_title = CreateFontW(
            20, 0, 0, 0, FW_SEMIBOLD as i32, 0, 0, 0, 0, 0, 0, CLEARTYPE_QUALITY as u32, 0,
            seg.as_ptr(),
        );
        let font_body = CreateFontW(
            14, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, CLEARTYPE_QUALITY as u32, 0,
            seg.as_ptr(),
        );
        let font_small = CreateFontW(
            12, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, CLEARTYPE_QUALITY as u32, 0,
            seg.as_ptr(),
        );
        let pen_rx = CreatePen(PS_SOLID, 2, GREEN);
        let pen_tx = CreatePen(PS_SOLID, 2, BLUE);
        let bg_brush = CreateSolidBrush(BG);

        let autostart = startup::is_enabled();
        let mut app = App {
            hwnd,
            popup,
            nid,
            icon_online,
            icon_offline,
            icon_added: false,
            samples: Vec::new(),
            prev: Vec::new(),
            rates: Vec::new(),
            prev_tick: None,
            state: Connectivity::Online,
            history: History::new(60),
            autostart,
            last_icon: null_mut(),
            last_tip: String::new(),
            font_title,
            font_body,
            font_small,
            pen_rx,
            pen_tx,
            bg_brush,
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
        });
        KillTimer(hwnd, TIMER_REFRESH);
        if !popup.is_null() {
            KillTimer(popup, TIMER_POPUP);
        }
        if !icon_online.is_null() {
            DestroyIcon(icon_online);
        }
        if !icon_offline.is_null() {
            DestroyIcon(icon_offline);
        }
        with_app(|app| {
            for h in [
                app.font_title as HGDIOBJ,
                app.font_body as HGDIOBJ,
                app.font_small as HGDIOBJ,
                app.pen_rx as HGDIOBJ,
                app.pen_tx as HGDIOBJ,
                app.bg_brush as HGDIOBJ,
            ] {
                if !h.is_null() {
                    DeleteObject(h);
                }
            }
        });
        (*APP.0.get()) = None;
        CloseHandle(mutex);
    }
}
