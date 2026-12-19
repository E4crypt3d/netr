//! Windows taskbar indicator and popup, all Win32.
//!
//! Instead of a system-tray icon, Netr draws a GNOME-style indicator on the
//! taskbar: a rounded pill with the link-state icon and live rates (or just
//! the icon when panel rates are hidden). Clicking it toggles the GNOME-like
//! popup card anchored above the indicator. One hidden message window owns
//! the 1-second timer.
//!
//! Both surfaces are per-pixel-alpha layered windows rendered into a reusable
//! 32-bit DIB: shapes are rasterised with 4x4 supersampling (see
//! `netr::canvas`) and text uses GDI ClearType, so corners, the graph, the
//! switches and glyphs stay smooth at every DPI scale. A full card repaint
//! allocates nothing once the scale is known, and the card only repaints while
//! it is visible.

#![cfg(windows)]

use std::cell::{RefCell, UnsafeCell};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use netr::canvas::{ink, rounded_coverage, seal, Canvas, Ink, RectF};
use netr::core::{
    format_rate, primary_interface, rates_between_into, resolve_state, session_label, totals,
    Connectivity, History, InterfaceSample, LinkKind, Rate, Settings,
};
use netr::update;

use crate::{identity, net, settings, startup};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE,
    WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GetDC,
    GetMonitorInfoW, GetStockObject, GetTextExtentPoint32W, MonitorFromWindow, ReleaseDC,
    SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_GUI_FONT, DEFAULT_PITCH, DT_CENTER, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HBITMAP,
    HDC, HFONT,
    HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_TT_PRECIS, TRANSPARENT,
};
use windows_sys::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, INTERNET_DEFAULT_HTTPS_PORT,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
    REG_DWORD,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, FindWindowExW, FindWindowW, GetClassNameW, GetCursorPos, GetDesktopWindow,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindow, GetWindowLongW, GetWindowRect,
    IsWindowVisible, IsZoomed, KillTimer, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer, SetWindowPos,
    ShowWindow, SystemParametersInfoW, TrackPopupMenu, TranslateMessage, UpdateLayeredWindow,
    CS_HREDRAW, CS_VREDRAW, EVENT_OBJECT_REORDER, GWL_STYLE, HWND_TOPMOST, IDC_ARROW,
    MA_NOACTIVATE, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG, NONCLIENTMETRICSW, SM_CXSCREEN,
    SM_CYSCREEN, SPI_GETNONCLIENTMETRICS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, ULW_ALPHA,
    WA_INACTIVE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_ACTIVATE, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_NULL, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW, WS_CAPTION,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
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
const BAR_CLASS: &str = "NetrBarWindow";
/// Posted to the running instance when a second copy is launched, so the
/// pinned shortcut / Start menu entry visibly opens the popup instead of
/// silently hitting the single-instance mutex.
const SHOW_POPUP_NAME: &str = "NetrShowPopup";
const TIMER_REFRESH: usize = 1;
/// One sample per second, matching the GNOME extension's default interval.
const REFRESH_MS: u32 = 1_000;

// Taskbar indicator geometry, in logical pixels at 96 DPI.
const BAR_H: i32 = 32;
const BAR_PAD_X: i32 = 8;
const BAR_ICON: i32 = 16;
const BAR_GAP: i32 = 5;
/// Widest pill surface kept allocated; actual pills are narrower and share it.
const BAR_MAX_W: i32 = 360;
/// A fixed-width text slot: reserving room for the widest common label keeps
/// the indicator one steady width, so the digits changing every second cannot
/// make it twitch or shove its neighbours around.
const BAR_LINE_SLOT: &str = "↓ 999 KB/s";

// Popup layout shared by painting and hit-testing, in logical pixels.
const POPUP_W: i32 = 360;
const POPUP_H: i32 = 512;
const POPUP_RADIUS: i32 = 14;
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
// Room for the soft drop shadow around the card, like the GNOME popup.
const SHADOW_MARGIN_X: i32 = 22;
const SHADOW_MARGIN_TOP: i32 = 16;
const SHADOW_MARGIN_BOTTOM: i32 = 28;
const SHADOW_BLUR: i32 = 18;
const SHADOW_ALPHA: f32 = 0.46;
const TOGGLE_LABELS: [&str; 4] = [
    "Show rates in bits per second",
    "Show rates in the panel",
    "List down interfaces",
    "Start with Windows",
];
const WM_APP_HIDE: u32 = WM_APP + 1;
const WM_APP_UPDATE: u32 = WM_APP + 2;
const VERSION: &str = env!("CARGO_PKG_VERSION");

const ID_AUTOSTART: usize = 1001;
const ID_EXIT: usize = 1002;

// Dark popup palette (matches the GNOME extension).
const C_CARD: Ink = ink(32, 32, 32);
const C_TITLE: Ink = ink(240, 240, 240);
const C_MUTED: Ink = ink(160, 160, 160);
const C_GREEN: Ink = ink(87, 227, 137);
const C_BLUE: Ink = ink(92, 158, 249);
const C_RED: Ink = ink(255, 123, 114);
const C_BORDER: Ink = ink(255, 255, 255).alpha(0.10);
const C_BADGE: Ink = ink(255, 255, 255).alpha(0.08);
const C_SWITCH_ON: Ink = ink(53, 132, 228);
const C_SWITCH_OFF: Ink = ink(255, 255, 255).alpha(0.16);
const C_KNOB: Ink = ink(246, 245, 244);
const C_SHADE: Ink = ink(0, 0, 0);

// Taskbar indicator palettes, taken from the taskbar's own light/dark theme.
const C_FG_LIGHT: Ink = ink(31, 31, 31);
const C_RED_LIGHT: Ink = ink(207, 34, 46);

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkIcon {
    Wifi,
    Ethernet,
    Vpn,
    Offline,
}

impl LinkIcon {
    fn id(self) -> u8 {
        match self {
            LinkIcon::Wifi => 0,
            LinkIcon::Ethernet => 1,
            LinkIcon::Vpn => 2,
            LinkIcon::Offline => 3,
        }
    }
}

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static SHOW_POPUP_MSG: AtomicU32 = AtomicU32::new(0);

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

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

thread_local! {
    /// Reused UTF-16 scratch buffer for text drawn/measured every frame, so
    /// the popup and taskbar paint paths do not allocate per label.
    static WIDE_SCRATCH: RefCell<Vec<u16>> = RefCell::new(Vec::new());
}

fn with_wide<R>(text: &str, f: impl FnOnce(&[u16]) -> R) -> R {
    WIDE_SCRATCH.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend(text.encode_utf16());
        buf.push(0);
        f(&buf)
    })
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

// ---- reusable drawing surfaces -------------------------------------------

/// One memory DC plus a 32-bit top-down DIB, reused across repaints.
struct Surface {
    hdc: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    width: i32,
    height: i32,
    previous: HGDIOBJ,
    mask: Vec<u8>,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            hdc: null_mut(),
            bitmap: null_mut(),
            bits: null_mut(),
            width: 0,
            height: 0,
            previous: null_mut(),
            mask: Vec::new(),
        }
    }
}

impl Surface {
    unsafe fn fit(&mut self, width: i32, height: i32) -> bool {
        if !self.hdc.is_null() && self.width == width && self.height == height {
            return true;
        }
        self.release();
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return false;
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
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
        let bitmap = CreateDIBSection(screen, &info, 0, &mut bits, null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() {
                DeleteObject(bitmap as HGDIOBJ);
            }
            ReleaseDC(null_mut(), screen);
            return false;
        }
        let hdc = CreateCompatibleDC(screen);
        ReleaseDC(null_mut(), screen);
        if hdc.is_null() {
            DeleteObject(bitmap as HGDIOBJ);
            return false;
        }
        self.previous = SelectObject(hdc, bitmap as HGDIOBJ);
        SetBkMode(hdc, TRANSPARENT as i32);
        self.hdc = hdc;
        self.bitmap = bitmap;
        self.bits = bits as *mut u8;
        self.width = width;
        self.height = height;
        self.mask = vec![0u8; (width * height) as usize];
        true
    }

    unsafe fn release(&mut self) {
        if !self.hdc.is_null() {
            // Deselect our bitmap/fonts before deleting them: DeleteObject
            // silently fails on a handle still selected into a DC.
            SelectObject(self.hdc, GetStockObject(DEFAULT_GUI_FONT) as HGDIOBJ);
            if !self.previous.is_null() {
                SelectObject(self.hdc, self.previous);
            }
            DeleteDC(self.hdc);
            self.hdc = null_mut();
        }
        if !self.bitmap.is_null() {
            DeleteObject(self.bitmap as HGDIOBJ);
            self.bitmap = null_mut();
        }
        self.bits = null_mut();
        self.width = 0;
        self.height = 0;
        self.previous = null_mut();
        self.mask.clear();
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { self.release() };
    }
}

struct Fonts {
    title: HFONT,
    value: HFONT,
    body: HFONT,
    small: HFONT,
    panel: HFONT,
}

/// Face name of the Windows system UI font, read from the current theme.
/// The taskbar clock and the menus use this face, so taking it from the
/// system instead of hard-coding one keeps the indicator's text native.
unsafe fn system_ui_face() -> Vec<u16> {
    let mut ncm: NONCLIENTMETRICSW = std::mem::zeroed();
    ncm.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
    if SystemParametersInfoW(
        SPI_GETNONCLIENTMETRICS,
        ncm.cbSize,
        &mut ncm as *mut NONCLIENTMETRICSW as *mut core::ffi::c_void,
        0,
    ) == 0
    {
        return "Segoe UI".encode_utf16().collect();
    }
    let lf = &ncm.lfMessageFont;
    let len = lf
        .lfFaceName
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(lf.lfFaceName.len());
    if len == 0 {
        return "Segoe UI".encode_utf16().collect();
    }
    lf.lfFaceName[..len].to_vec()
}

/// A face at a logical size, in device pixels once `scale` is applied.
/// Negative height means character height (not cell height), which keeps the
/// layout stable across fractional DPI scales.
fn make_font(face: &[u16], size: f32, weight: u32, quality: u32) -> HFONT {
    let mut name: Vec<u16> = face.to_vec();
    name.push(0);
    unsafe {
        CreateFontW(
            -(size.max(1.0).round() as i32),
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_TT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            quality,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            name.as_ptr(),
        )
    }
}

impl Fonts {
    unsafe fn new(scale: f32) -> Self {
        let face = system_ui_face();
        // The popup card is opaque, so ClearType is correct there: it is what
        // Windows itself uses and it keeps small text crisp.
        //
        // The taskbar label is different. It sits on a transparent layered
        // surface, so its subpixel fringes cannot be composited away. It is
        // still drawn with ClearType, because GDI's grayscale antialiaser
        // produces chunky, broken-looking glyphs at 10-11px; the subpixel
        // channels are averaged back to plain coverage in `render_bar`
        // instead, which keeps the smooth outlines without the colour fringe.
        Self {
            title: make_font(&face, 16.0 * scale, FW_SEMIBOLD, CLEARTYPE_QUALITY as u32),
            value: make_font(&face, 21.0 * scale, FW_SEMIBOLD, CLEARTYPE_QUALITY as u32),
            body: make_font(&face, 13.0 * scale, FW_NORMAL, CLEARTYPE_QUALITY as u32),
            small: make_font(&face, 11.5 * scale, FW_NORMAL, CLEARTYPE_QUALITY as u32),
            // The taskbar label matches the clock: the system face at the
            // clock's size and weight.
            panel: make_font(&face, 11.0 * scale, FW_NORMAL, CLEARTYPE_QUALITY as u32),
        }
    }

    unsafe fn destroy(&self) {
        for font in [self.title, self.value, self.body, self.small, self.panel] {
            if !font.is_null() {
                DeleteObject(font as HGDIOBJ);
            }
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe { self.destroy() };
    }
}

fn colorref(color: Ink) -> COLORREF {
    let [r, g, b] = color.rgb;
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

unsafe fn measure_text(dc: HDC, font: HFONT, text: &str) -> i32 {
    let old = SelectObject(dc, font as HGDIOBJ);
    let mut size = SIZE { cx: 0, cy: 0 };
    with_wide(text, |w| {
        GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32 - 1, &mut size);
    });
    SelectObject(dc, old);
    size.cx
}

unsafe fn draw_text(dc: HDC, font: HFONT, color: Ink, text: &str, mut rect: RECT, align: u32) {
    let old = SelectObject(dc, font as HGDIOBJ);
    SetTextColor(dc, colorref(color));
    with_wide(text, |w| {
        DrawTextW(
            dc,
            w.as_ptr(),
            -1,
            &mut rect,
            align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
        );
    });
    SelectObject(dc, old);
}

/// A rectangle given in logical popup coordinates, converted to bitmap pixels.
fn lrect(ox: i32, oy: i32, scale: f32, x: f32, y: f32, w: f32, h: f32) -> RECT {
    RECT {
        left: ox + (x * scale).round() as i32,
        top: oy + (y * scale).round() as i32,
        right: ox + ((x + w) * scale).round() as i32,
        bottom: oy + ((y + h) * scale).round() as i32,
    }
}

/// Draw the 16x16 link-state glyph with anti-aliased vector primitives.
fn draw_link_icon(canvas: &mut Canvas, icon: LinkIcon, x: f32, y: f32, scale: f32, color: Ink) {
    let stroke = (1.7 * scale).max(1.2);
    let p = |lx: f32, ly: f32| (x + lx * scale, y + ly * scale);
    match icon {
        LinkIcon::Wifi => {
            for radius in [7.0f32, 4.0] {
                let mut pts = [(0.0f32, 0.0f32); 11];
                for (i, pt) in pts.iter_mut().enumerate() {
                    let angle = (-140.0 + 100.0 * (i as f32 / 10.0)).to_radians();
                    *pt = p(8.0 + radius * angle.cos(), 13.0 + radius * angle.sin());
                }
                canvas.polyline(&pts, stroke, color);
            }
            let (cx, cy) = p(8.0, 13.4);
            canvas.fill_circle(cx, cy, 1.5 * scale, color);
        }
        LinkIcon::Ethernet => {
            let (rx, ry) = p(2.0, 3.0);
            canvas.stroke_round_rect(
                RectF::new(rx, ry, 12.0 * scale, 8.0 * scale),
                1.5 * scale,
                stroke,
                color,
            );
            let (x0, y0) = p(8.0, 11.0);
            let (x1, y1) = p(8.0, 13.6);
            canvas.line(x0, y0, x1, y1, stroke, color);
            let (x0, y0) = p(5.0, 14.2);
            let (x1, y1) = p(11.0, 14.2);
            canvas.line(x0, y0, x1, y1, stroke, color);
        }
        LinkIcon::Vpn => {
            let (rx, ry) = p(4.0, 8.0);
            canvas.stroke_round_rect(
                RectF::new(rx, ry, 8.0 * scale, 6.0 * scale),
                1.5 * scale,
                stroke,
                color,
            );
            let mut pts = [(0.0f32, 0.0f32); 9];
            for (i, pt) in pts.iter_mut().enumerate() {
                let angle = (180.0 + 180.0 * (i as f32 / 8.0)).to_radians();
                *pt = p(8.0 + 2.6 * angle.cos(), 8.0 + 2.6 * angle.sin());
            }
            canvas.polyline(&pts, stroke, color);
        }
        LinkIcon::Offline => {
            let (cx, cy) = p(8.0, 8.0);
            canvas.stroke_circle(cx, cy, 5.2 * scale, stroke, color);
            let (x0, y0) = p(4.8, 4.8);
            let (x1, y1) = p(11.2, 11.2);
            canvas.line(x0, y0, x1, y1, stroke, color);
        }
    }
}

/// Everything the popup card needs for one frame, borrowed from `App`.
struct PopupView<'a> {
    online: bool,
    total: Rate,
    samples: &'a [InterfaceSample],
    rates: &'a [Rate],
    history: &'a History,
    settings: Settings,
    autostart: bool,
    update_line: &'a str,
    graph_rx: &'a mut Vec<f64>,
    graph_tx: &'a mut Vec<f64>,
}

/// All GDI resources and scratch buffers for the two layered surfaces.
struct Renderer {
    scale: f32,
    fonts: Fonts,
    popup_surface: Surface,
    bar_surface: Surface,
    bar_h: i32,
    card_w: i32,
    card_h: i32,
    margin_x: i32,
    margin_top: i32,
    margin_bottom: i32,
    /// Static sealed background (shadow, card body, border) reused each frame.
    base: Vec<u8>,
    /// Widest taskbar label measured so far. The indicator's text slot only
    /// grows, so a rate ticking down to a shorter string cannot pull it
    /// sideways.
    bar_slot: i32,
    /// Clickable switch rows in popup client coordinates.
    hits: Vec<(usize, RECT)>,
    /// Clickable tiny version/update pill in popup client coordinates.
    update_hit: Option<RECT>,
}

impl Renderer {
    unsafe fn new(scale: f32) -> Option<Self> {
        let scale = scale.clamp(0.75, 4.0);
        let fonts = Fonts::new(scale);
        let card_w = (POPUP_W as f32 * scale).round() as i32;
        let card_h = (POPUP_H as f32 * scale).round() as i32;
        let margin_x = (SHADOW_MARGIN_X as f32 * scale).round() as i32;
        let margin_top = (SHADOW_MARGIN_TOP as f32 * scale).round() as i32;
        let margin_bottom = (SHADOW_MARGIN_BOTTOM as f32 * scale).round() as i32;
        let bar_h = (BAR_H as f32 * scale).round().max(8.0) as i32;
        let popup_w = card_w + margin_x * 2;
        let popup_h = card_h + margin_top + margin_bottom;
        let mut popup_surface = Surface::default();
        if !popup_surface.fit(popup_w, popup_h) {
            return None;
        }
        let mut bar_surface = Surface::default();
        if !bar_surface.fit((BAR_MAX_W as f32 * scale).round() as i32, bar_h) {
            return None;
        }
        let mut renderer = Self {
            scale,
            fonts,
            popup_surface,
            bar_surface,
            bar_h,
            card_w,
            card_h,
            margin_x,
            margin_top,
            margin_bottom,
            base: Vec::new(),
            bar_slot: 0,
            hits: Vec::new(),
            update_hit: None,
        };
        renderer.build_popup_base();
        Some(renderer)
    }

    /// Paint the static popup background once: soft shadow, rounded card body,
    /// hairline border and its coverage mask, then seal it for the layered
    /// window. Each frame starts from a copy of this buffer instead of
    /// re-evaluating the shadow and rounded-corner distance fields.
    unsafe fn build_popup_base(&mut self) {
        let surf_w = self.popup_surface.width;
        let surf_h = self.popup_surface.height;
        let ox = self.margin_x;
        let oy = self.margin_top;
        let card_w = self.card_w;
        let card_h = self.card_h;
        let bits_len = (surf_w * surf_h * 4) as usize;
        if bits_len == 0 || self.popup_surface.bits.is_null() {
            self.base.clear();
            return;
        }
        let scale = self.scale;
        let card = RectF::new(0.0, 0.0, card_w as f32, card_h as f32);
        let radius = (POPUP_RADIUS as f32 * scale).round();
        let sf = |v: f32| v * scale;
        {
            let bits = std::slice::from_raw_parts_mut(self.popup_surface.bits, bits_len);
            let mut canvas = Canvas::new(bits, surf_w, surf_h, ox, oy);
            canvas.shadow(
                RectF::new(-sf(2.0), sf(3.0), card_w as f32 + sf(4.0), card_h as f32),
                radius,
                sf(SHADOW_BLUR as f32),
                C_SHADE,
                SHADOW_ALPHA,
                card,
            );
            let mask = &mut self.popup_surface.mask;
            mask.fill(0);
            let iy0 = (radius.ceil() as i32).clamp(0, card_h);
            let iy1 = (card_h - radius.ceil() as i32).clamp(0, card_h);
            if card_w > 0 && iy1 > iy0 {
                canvas.fill_solid(0, iy0, card_w, iy1 - iy0, C_CARD.rgb);
                for y in iy0..iy1 {
                    let row = ((y + oy) * surf_w + ox) as usize;
                    mask[row..row + card_w as usize].fill(255);
                }
            }
            for y in 0..card_h {
                if y >= iy0 && y < iy1 {
                    continue;
                }
                for x in 0..card_w {
                    let coverage = rounded_coverage(x as f32, y as f32, card, radius);
                    if coverage > 0.0 {
                        let idx = ((y + oy) * surf_w + x + ox) as usize;
                        mask[idx] = (coverage * 255.0).round() as u8;
                        canvas.blend(x, y, C_CARD.alpha(coverage));
                    }
                }
            }
            canvas.stroke_round_rect(card, radius, sf(1.0).max(1.0), C_BORDER);
        }
        {
            let bits = std::slice::from_raw_parts_mut(self.popup_surface.bits, bits_len);
            seal(bits, &self.popup_surface.mask);
            self.base.clear();
            self.base.extend_from_slice(bits);
        }
    }

    /// Rebuild fonts and bitmaps for a new DPI scale, keeping the old set
    /// alive if the replacement cannot be created.
    fn set_scale(&mut self, scale: f32) -> bool {
        let scale = scale.clamp(0.75, 4.0);
        if (self.scale - scale).abs() < 0.001 {
            return true;
        }
        unsafe {
            let fonts = Fonts::new(scale);
            let card_w = (POPUP_W as f32 * scale).round() as i32;
            let card_h = (POPUP_H as f32 * scale).round() as i32;
            let margin_x = (SHADOW_MARGIN_X as f32 * scale).round() as i32;
            let margin_top = (SHADOW_MARGIN_TOP as f32 * scale).round() as i32;
            let margin_bottom = (SHADOW_MARGIN_BOTTOM as f32 * scale).round() as i32;
            let bar_h = (BAR_H as f32 * scale).round().max(8.0) as i32;
            let mut popup_surface = Surface::default();
            if !popup_surface.fit(card_w + margin_x * 2, card_h + margin_top + margin_bottom) {
                return false;
            }
            let mut bar_surface = Surface::default();
            if !bar_surface.fit((BAR_MAX_W as f32 * scale).round() as i32, bar_h) {
                return false;
            }
            self.scale = scale;
            self.fonts = fonts;
            self.popup_surface = popup_surface;
            self.bar_surface = bar_surface;
            self.bar_h = bar_h;
            self.card_w = card_w;
            self.card_h = card_h;
            self.margin_x = margin_x;
            self.margin_top = margin_top;
            self.margin_bottom = margin_bottom;
            self.bar_slot = 0;
            self.hits.clear();
            self.update_hit = None;
            self.build_popup_base();
            true
        }
    }

    /// Render the taskbar indicator: the link-state icon and the two rate
    /// lines stacked one above the other, drawn straight onto the taskbar with
    /// no plate of its own. Returns its device width and height.
    unsafe fn render_bar(
        &mut self,
        lines: (&str, &str),
        icon: LinkIcon,
        online: bool,
        light: bool,
    ) -> Option<(i32, i32)> {
        let scale = self.scale;
        let h = self.bar_h;
        let surf_w = self.bar_surface.width;
        let hdc = self.bar_surface.hdc;
        if hdc.is_null() || self.bar_surface.bits.is_null() || surf_w <= 0 || h <= 0 {
            return None;
        }
        let pad_x = (BAR_PAD_X as f32 * scale).round() as i32;
        let icon_sz = (BAR_ICON as f32 * scale).round() as i32;
        let gap = (BAR_GAP as f32 * scale).round() as i32;
        let (top_line, bottom_line) = lines;
        // The label slot only ever grows: it starts at the widest common
        // label and widens if a wider one turns up, so the indicator never
        // shrinks and the digits ticking over every second cannot make it
        // twitch or shove its neighbours around.
        let tw = if top_line.is_empty() && bottom_line.is_empty() {
            0
        } else {
            if self.bar_slot == 0 {
                self.bar_slot = measure_text(hdc, self.fonts.panel, BAR_LINE_SLOT);
            }
            let need = measure_text(hdc, self.fonts.panel, top_line)
                .max(measure_text(hdc, self.fonts.panel, bottom_line));
            if need > self.bar_slot {
                self.bar_slot = need;
            }
            self.bar_slot
        };
        let width = (pad_x * 2 + icon_sz + if tw > 0 { gap + tw } else { 0 })
            .max(h)
            .min(surf_w);
        let fg = if light {
            if online {
                C_FG_LIGHT
            } else {
                C_RED_LIGHT
            }
        } else if online {
            C_TITLE
        } else {
            C_RED
        };
        let icon_x = pad_x as f32;
        let icon_y = (h - icon_sz) as f32 / 2.0;
        let bits_len = (surf_w * h * 4) as usize;

        {
            let bits = std::slice::from_raw_parts_mut(self.bar_surface.bits, bits_len);
            let mut canvas = Canvas::new(bits, surf_w, h, 0, 0);
            draw_link_icon(&mut canvas, icon, icon_x, icon_y, scale, fg);
        }

        // No plate: the icon and the label sit directly on the taskbar, so the
        // indicator matches the clock and its neighbours instead of standing
        // out as a coloured box. The mask stays empty, and `seal` premultiplies
        // the icon's own alpha.
        self.bar_surface.mask.fill(0);
        {
            let bits = std::slice::from_raw_parts_mut(self.bar_surface.bits, bits_len);
            seal(bits, &self.bar_surface.mask);
        }

        if tw > 0 {
            let text_left = pad_x + icon_sz + gap;
            let text_right = text_left + tw;
            // Download over upload, each line centred in its half of the bar.
            // That is the clock's time-over-date rhythm, so the two rates read
            // as one compact block instead of a long strip that shoves its
            // neighbours around. A single line (Offline) centres in the bar.
            let mut rects = [RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            }; 2];
            let mut labels: [&str; 2] = ["", ""];
            let n;
            if !top_line.is_empty() && !bottom_line.is_empty() {
                rects[0] = RECT {
                    left: text_left,
                    top: 0,
                    right: text_right,
                    bottom: h / 2,
                };
                labels[0] = top_line;
                rects[1] = RECT {
                    left: text_left,
                    top: h / 2,
                    right: text_right,
                    bottom: h,
                };
                labels[1] = bottom_line;
                n = 2;
            } else {
                rects[0] = RECT {
                    left: text_left,
                    top: 0,
                    right: text_right,
                    bottom: h,
                };
                labels[0] = if top_line.is_empty() {
                    bottom_line
                } else {
                    top_line
                };
                n = 1;
            }
            // GDI writes glyph coverage into the colour bytes but stamps the
            // alpha byte opaque across the whole text rect, which would paint
            // an opaque box over the taskbar. ClearType splits coverage across
            // the R/G/B subpixels, so averaging the three channels (each
            // measured against its own ink component) recovers plain coverage:
            // the smooth outlines of ClearType without its colour fringe. The
            // colour bytes are then rewritten premultiplied so the glyphs stay
            // neutral on the transparent surface.
            let ink = [
                fg.rgb[0].max(1) as f32,
                fg.rgb[1].max(1) as f32,
                fg.rgb[2].max(1) as f32,
            ];
            for k in 0..n {
                let rect = rects[k];
                draw_text(hdc, self.fonts.panel, fg, labels[k], rect, DT_LEFT);
                let bits = std::slice::from_raw_parts_mut(self.bar_surface.bits, bits_len);
                let x0 = rect.left.max(0) as usize;
                let x1 = rect.right.min(surf_w) as usize;
                let y0 = rect.top.max(0) as usize;
                let y1 = rect.bottom.min(h) as usize;
                for y in y0..y1 {
                    let row = y * surf_w as usize;
                    for x in x0..x1 {
                        let i = (row + x) * 4;
                        let px = &mut bits[i..i + 4];
                        let cov = ((px[2] as f32 / ink[0])
                            + (px[1] as f32 / ink[1])
                            + (px[0] as f32 / ink[2]))
                            / 3.0;
                        let cov = cov.clamp(0.0, 1.0);
                        if cov <= 0.0 {
                            px[0] = 0;
                            px[1] = 0;
                            px[2] = 0;
                            px[3] = 0;
                        } else {
                            px[0] = (fg.rgb[2] as f32 * cov).round() as u8;
                            px[1] = (fg.rgb[1] as f32 * cov).round() as u8;
                            px[2] = (fg.rgb[0] as f32 * cov).round() as u8;
                            px[3] = (cov * 255.0).round() as u8;
                        }
                    }
                }
            }
        }
        // Windows hit-tests a layered window per pixel by alpha: a pixel with
        // zero alpha is click-through. The indicator has no plate, so most of
        // its rect is empty and only the glyphs and icon caught clicks. Give
        // every pixel in the visible rect a floor of one alpha step (1/255 of
        // black, invisible) so the whole indicator is a click target.
        {
            let bits = std::slice::from_raw_parts_mut(self.bar_surface.bits, bits_len);
            for y in 0..h as usize {
                let row = y * surf_w as usize;
                for x in 0..width as usize {
                    let i = (row + x) * 4;
                    if bits[i + 3] == 0 {
                        bits[i] = 0;
                        bits[i + 1] = 0;
                        bits[i + 2] = 0;
                        bits[i + 3] = 1;
                    }
                }
            }
        }
        Some((width, h))
    }

    /// Paint the popup card into the layered surface, draw its text and seal
    /// the pixels for `UpdateLayeredWindow`.
    unsafe fn paint_popup(&mut self, view: &mut PopupView) -> bool {
        let online = view.online;
        let total = view.total;
        let samples = view.samples;
        let rates = view.rates;
        let history = view.history;
        let settings = view.settings;
        let autostart = view.autostart;
        let graph_rx: &mut Vec<f64> = &mut *view.graph_rx;
        let graph_tx: &mut Vec<f64> = &mut *view.graph_tx;
        let scale = self.scale;
        let hdc = self.popup_surface.hdc;
        if hdc.is_null() || self.popup_surface.bits.is_null() {
            return false;
        }
        let surf_w = self.popup_surface.width;
        let surf_h = self.popup_surface.height;
        let ox = self.margin_x;
        let oy = self.margin_top;
        let bits_len = (surf_w * surf_h * 4) as usize;
        let s = |v: i32| (v as f32 * scale).round() as i32;
        let sf = |v: f32| v * scale;

        // Badge width depends on the measured state label, so measure first.
        let state_text = if online { "Online" } else { "Offline" };
        let badge_tw = measure_text(hdc, self.fonts.body, state_text);
        let badge_pad_x = sf(8.0);
        let badge_h = sf(22.0);
        let dot_r = sf(4.0);
        let badge_gap = sf(6.0);
        let badge_w = badge_pad_x * 2.0 + dot_r * 2.0 + badge_gap + badge_tw as f32;
        let badge_x = sf(POPUP_W as f32) - sf(PAD as f32) - badge_w;
        let badge_y = sf(25.0) - badge_h / 2.0;
        let badge = RectF::new(badge_x, badge_y, badge_w, badge_h);

        // Tiny version/update pill shares the existing header row between the
        // title and the state badge, so the card size does not change.
        let update_tw = measure_text(hdc, self.fonts.small, view.update_line) as f32 / scale;
        let update_w = update_tw + 12.0;
        let update_h = 20.0;
        let update_x = ((badge_x / scale - 8.0 - update_w).max(PAD as f32 + 48.0)).max(0.0);
        let update_y = 25.0 - update_h / 2.0;
        let update_rect = RectF::new(
            sf(update_x),
            sf(update_y),
            sf(update_w),
            sf(update_h),
        );

        let flags = [
            settings.use_bits,
            settings.show_panel_rates,
            settings.show_inactive,
            autostart,
        ];
        self.hits.clear();
        self.update_hit = Some(lrect(
            ox,
            oy,
            scale,
            update_x,
            update_y,
            update_w,
            update_h,
        ));
        for (i, _) in TOGGLE_LABELS.iter().enumerate() {
            let top = s(TOGGLE_TOP + i as i32 * TOGGLE_H);
            let bottom = s(TOGGLE_TOP + (i as i32 + 1) * TOGGLE_H);
            self.hits.push((
                i,
                RECT {
                    left: ox + s(PAD),
                    top: oy + top,
                    right: ox + s(POPUP_W - PAD),
                    bottom: oy + bottom,
                },
            ));
        }

        let graph_left = sf(PAD as f32);
        let graph_right = sf((POPUP_W - PAD) as f32);
        let graph_top = sf(GRAPH_TOP as f32);
        let graph_bottom = sf((GRAPH_TOP + GRAPH_H) as f32);
        history.series_into(graph_rx, graph_tx);
        let n = graph_rx.len();
        let peak = history.peak().max(1.0);

        if self.base.len() != bits_len {
            return false;
        }
        {
            let bits = std::slice::from_raw_parts_mut(self.popup_surface.bits, bits_len);
            bits.copy_from_slice(&self.base);
            let mut canvas = Canvas::wrap(bits, surf_w, surf_h, ox, oy);

            // Header badge background, tiny version pill and state dot.
            canvas.fill_round_rect(badge, badge_h / 2.0, C_BADGE);
            canvas.fill_round_rect(update_rect, update_rect.h / 2.0, C_BADGE);
            canvas.fill_circle(
                badge_x + badge_pad_x + dot_r,
                sf(25.0),
                dot_r,
                if online { C_GREEN } else { C_RED },
            );

            // Graph baseline.
            let hairline = sf(1.0).max(1.0);
            canvas.fill_rect(
                RectF::new(
                    graph_left,
                    graph_bottom - hairline,
                    graph_right - graph_left,
                    hairline,
                ),
                C_BORDER,
            );

            // Graph series, anti-aliased and clipped to the plot height.
            if n >= 2 {
                let inner_top = graph_top + sf(2.0);
                let inner_bottom = graph_bottom - sf(2.0);
                let step = (graph_right - graph_left) / (n - 1) as f32;
                let stroke = sf(2.0).max(1.5);
                let rx = &graph_rx[..];
                let tx = &graph_tx[..];
                for (series, color) in [(rx, C_GREEN), (tx, C_BLUE)] {
                    let mut prev: Option<(f32, f32)> = None;
                    for (i, value) in series.iter().enumerate() {
                        let x = graph_left + i as f32 * step;
                        let frac = ((value / peak) as f32).clamp(0.0, 1.0);
                        let y = inner_bottom - frac * (inner_bottom - inner_top);
                        if let Some((px, py)) = prev {
                            canvas.line(px, py, x, y, stroke, color);
                        }
                        prev = Some((x, y));
                    }
                }
            }

            // Separator above the switches.
            canvas.fill_rect(
                RectF::new(
                    sf(PAD as f32),
                    sf(SEP_Y as f32),
                    sf((POPUP_W - 2 * PAD) as f32),
                    hairline,
                ),
                C_BORDER,
            );

            // GNOME-parity switches.
            for (i, &on) in flags.iter().enumerate() {
                let row_top = sf((TOGGLE_TOP + i as i32 * TOGGLE_H) as f32);
                let track = RectF::new(
                    sf((POPUP_W - PAD - 40) as f32),
                    row_top + sf(3.0),
                    sf(40.0),
                    sf(22.0),
                );
                canvas.fill_round_rect(
                    track,
                    track.h / 2.0,
                    if on { C_SWITCH_ON } else { C_SWITCH_OFF },
                );
                let knob_r = track.h / 2.0 - sf(2.0);
                let knob_cx = if on {
                    track.right() - knob_r - sf(2.0)
                } else {
                    track.x + knob_r + sf(2.0)
                };
                canvas.fill_circle(knob_cx, track.y + track.h / 2.0, knob_r, C_KNOB);
            }
        }

        // ---- text ---------------------------------------------------------
        let bits = settings.use_bits;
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
        let primary = primary_interface(samples);
        let session = session_label(online, primary);
        let peak_text = format!("↓ peak {}", format_rate(history.peak(), bits));
        let tx_legend = format!("↑ {}", format_rate(total.tx, bits));
        let show_inactive = settings.show_inactive;
        let listed = samples.iter().filter(|s| show_inactive || s.up).count();
        let caption = format!("Interfaces · {}", listed);

        let title_w = badge_x / scale - 8.0 - PAD as f32;
        draw_text(
            hdc,
            self.fonts.title,
            C_TITLE,
            "Netr",
            lrect(ox, oy, scale, PAD as f32, 12.0, title_w, 26.0),
            DT_LEFT,
        );
        draw_text(
            hdc,
            self.fonts.body,
            C_TITLE,
            state_text,
            lrect(
                ox,
                oy,
                scale,
                badge_x / scale + 22.0,
                14.0,
                badge_w / scale - 30.0,
                22.0,
            ),
            DT_LEFT,
        );

        draw_text(
            hdc,
            self.fonts.small,
            C_MUTED,
            view.update_line,
            lrect(
                ox,
                oy,
                scale,
                update_x,
                update_y,
                update_w,
                update_h,
            ),
            DT_CENTER,
        );

        draw_text(
            hdc,
            self.fonts.small,
            C_MUTED,
            "Download",
            lrect(
                ox,
                oy,
                scale,
                PAD as f32,
                46.0,
                (COL2 - 8 - PAD) as f32,
                16.0,
            ),
            DT_LEFT,
        );
        draw_text(
            hdc,
            self.fonts.small,
            C_MUTED,
            "Upload",
            lrect(
                ox,
                oy,
                scale,
                COL2 as f32,
                46.0,
                (POPUP_W - PAD - COL2) as f32,
                16.0,
            ),
            DT_LEFT,
        );
        draw_text(
            hdc,
            self.fonts.value,
            C_TITLE,
            &rx_text,
            lrect(
                ox,
                oy,
                scale,
                PAD as f32,
                62.0,
                (COL2 - 8 - PAD) as f32,
                32.0,
            ),
            DT_LEFT,
        );
        draw_text(
            hdc,
            self.fonts.value,
            C_TITLE,
            &tx_text,
            lrect(
                ox,
                oy,
                scale,
                COL2 as f32,
                62.0,
                (POPUP_W - PAD - COL2) as f32,
                32.0,
            ),
            DT_LEFT,
        );
        draw_text(
            hdc,
            self.fonts.small,
            C_MUTED,
            &session,
            lrect(
                ox,
                oy,
                scale,
                PAD as f32,
                96.0,
                (POPUP_W - 2 * PAD) as f32,
                16.0,
            ),
            DT_LEFT,
        );

        draw_text(
            hdc,
            self.fonts.small,
            C_GREEN,
            &peak_text,
            lrect(
                ox,
                oy,
                scale,
                PAD as f32,
                194.0,
                (COL2 - 8 - PAD) as f32,
                14.0,
            ),
            DT_LEFT,
        );
        draw_text(
            hdc,
            self.fonts.small,
            C_BLUE,
            &tx_legend,
            lrect(
                ox,
                oy,
                scale,
                COL2 as f32,
                194.0,
                (POPUP_W - PAD - COL2) as f32,
                14.0,
            ),
            DT_LEFT,
        );

        draw_text(
            hdc,
            self.fonts.small,
            C_MUTED,
            &caption,
            lrect(
                ox,
                oy,
                scale,
                PAD as f32,
                216.0,
                (POPUP_W - 2 * PAD) as f32,
                16.0,
            ),
            DT_LEFT,
        );

        let mut shown = 0usize;
        for (idx, sample) in samples.iter().enumerate() {
            if !sample.up && !show_inactive {
                continue;
            }
            if shown >= IFC_MAX {
                break;
            }
            let y = (IFC_TOP + shown as i32 * IFC_ROW_H) as f32;
            let row_color = if sample.up { C_TITLE } else { C_MUTED };
            draw_text(
                hdc,
                self.fonts.body,
                row_color,
                &sample.name,
                lrect(ox, oy, scale, PAD as f32, y, 130.0, 20.0),
                DT_LEFT,
            );
            let kind = if sample.up {
                sample.kind.label()
            } else {
                "down"
            };
            draw_text(
                hdc,
                self.fonts.small,
                C_MUTED,
                kind,
                lrect(ox, oy, scale, 150.0, y, 54.0, 20.0),
                DT_RIGHT,
            );
            let rate_text = if sample.up {
                let rate = rates.get(idx).copied().unwrap_or_default();
                format!(
                    "↓ {}  ↑ {}",
                    format_rate(rate.rx, bits),
                    format_rate(rate.tx, bits)
                )
            } else {
                "—".to_string()
            };
            draw_text(
                hdc,
                self.fonts.small,
                row_color,
                &rate_text,
                lrect(
                    ox,
                    oy,
                    scale,
                    208.0,
                    y,
                    (POPUP_W - PAD) as f32 - 208.0,
                    20.0,
                ),
                DT_RIGHT,
            );
            shown += 1;
        }
        if shown == 0 {
            draw_text(
                hdc,
                self.fonts.small,
                C_MUTED,
                "No interfaces up",
                lrect(
                    ox,
                    oy,
                    scale,
                    PAD as f32,
                    IFC_TOP as f32,
                    (POPUP_W - 2 * PAD) as f32,
                    20.0,
                ),
                DT_LEFT,
            );
        }

        for (i, label) in TOGGLE_LABELS.iter().enumerate() {
            let y = (TOGGLE_TOP + i as i32 * TOGGLE_H) as f32;
            draw_text(
                hdc,
                self.fonts.body,
                C_TITLE,
                label,
                lrect(
                    ox,
                    oy,
                    scale,
                    PAD as f32,
                    y,
                    (POPUP_W - 2 * PAD - 52) as f32,
                    TOGGLE_H as f32,
                ),
                DT_LEFT,
            );
        }

        // GDI text writes colour bytes into the opaque interior; restore the
        // alpha byte there (the rim and shadow in `base` are already sealed).
        {
            let bits = std::slice::from_raw_parts_mut(self.popup_surface.bits, bits_len);
            let mask = &self.popup_surface.mask;
            for (i, &m) in mask.iter().enumerate() {
                if m == 255 {
                    bits[i * 4 + 3] = 255;
                }
            }
        }
        true
    }
}

// ---- application state ---------------------------------------------------

type BarKey = (bool, u64, u64, bool, bool, u8, bool);

struct App {
    hwnd: HWND,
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
    /// Tiny header line showing the version and update status.
    update_line: String,
    update_busy: bool,
    /// True when the user asked for this check (or clicked while the
    /// background check was already running), so the result is shown.
    update_manual: bool,
    last_update_check: i64,
    // Taskbar indicator cache: repaint only when the visible state changes.
    bar_text: String,
    bar_width: i32,
    bar_key: BarKey,
    bar_light: bool,
    bar_shown: bool,
    // False while a fullscreen app (or hidden taskbar) owns the screen, so
    // repaints never bring the pill back over a game.
    bar_allowed: bool,
    render: Renderer,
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

    /// The two taskbar rate lines: download over upload, matching the
    /// clock's time-over-date stack. Offline shows one line; hidden panel
    /// rates show none.
    fn bar_lines(&self) -> (String, String) {
        let online = self.state == Connectivity::Online;
        if !online {
            return ("Offline".to_string(), String::new());
        }
        if !self.settings.show_panel_rates {
            return (String::new(), String::new());
        }
        let bits = self.settings.use_bits;
        (
            format!("↓ {}", format_rate(self.total.rx, bits)),
            format!("↑ {}", format_rate(self.total.tx, bits)),
        )
    }

    /// Update the taskbar indicator: icon + GNOME-style panel text, or just
    /// the icon when panel rates are hidden. Repaints/resizes only when the
    /// visible state actually changes.
    fn refresh_bar(&mut self, force: bool) {
        let bar = self.bar;
        if bar.is_null() {
            return;
        }
        let icon = self.link_icon();
        let online = self.state == Connectivity::Online;
        let light = self.bar_light;
        let key: BarKey = (
            online,
            self.total.rx.to_bits(),
            self.total.tx.to_bits(),
            self.settings.use_bits,
            self.settings.show_panel_rates,
            icon.id(),
            light,
        );
        if !force && self.bar_width > 0 && self.bar_key == key {
            return;
        }
        let (top, bottom) = self.bar_lines();
        let Some((width, height)) =
            (unsafe { self.render.render_bar((&top, &bottom), icon, online, light) })
        else {
            return;
        };
        let scale = self.render.scale;
        let (x, y) = unsafe { bar_origin(bar, width, height, scale) };
        let ok = unsafe { present_layered(bar, &self.render.bar_surface, x, y, width, height) };
        if !ok {
            return;
        }
        if !self.bar_shown && self.bar_allowed {
            unsafe { ShowWindow(bar, SW_SHOWNOACTIVATE) };
            self.bar_shown = true;
        }
        if self.bar_shown {
            ensure_above_taskbar(bar);
        }
        self.bar_text = format!("{top} {bottom}");
        self.bar_width = width;
        self.bar_key = key;
    }

    /// Hide the indicator when the taskbar itself is hidden or when a
    /// fullscreen app owns the taskbar's monitor (games, video players).
    /// Called once per timer tick.
    fn sync_bar_visibility(&mut self) {
        if self.bar.is_null() {
            return;
        }
        // Hide when Explorer's taskbar window itself is hidden, or when a
        // fullscreen app covers the taskbar's monitor. Borderless and
        // fullscreen-optimised games are ordinary top-level windows that just
        // cover the taskbar, so the topmost pill would otherwise float over
        // the game. Comparing taskbar/screen rectangles instead was fragile
        // under DPI scaling and auto-hide.
        let exposed = unsafe {
            let taskbar = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
            (taskbar.is_null() || IsWindowVisible(taskbar) != 0) && !fullscreen_app_active(taskbar)
        };
        self.bar_allowed = exposed;
        if exposed != self.bar_shown {
            self.bar_shown = exposed;
            unsafe {
                if exposed {
                    ShowWindow(self.bar, SW_SHOWNOACTIVATE);
                } else {
                    ShowWindow(self.bar, SW_HIDE);
                }
            }
        }
        if exposed {
            ensure_above_taskbar(self.bar);
        } else if !self.popup.is_null() && unsafe { IsWindowVisible(self.popup) } != 0 {
            // The card is topmost too; never leave it over a fullscreen app.
            unsafe { ShowWindow(self.popup, SW_HIDE) };
        }
    }

    /// Render the popup card and, when it has a window, present it at its
    /// anchored position. The card is a per-pixel-alpha layered window, so the
    /// shadow and rounded corners blend over whatever is behind it.
    fn render_popup(&mut self) {
        let popup = self.popup;
        let bar = self.bar;
        let online = self.state == Connectivity::Online;
        let total = self.total;
        let settings = self.settings;
        let autostart = self.autostart;
        let scale = self.render.scale;
        let App {
            render,
            samples,
            rates,
            history,
            update_line,
            graph_rx,
            graph_tx,
            ..
        } = self;
        let mut view = PopupView {
            online,
            total,
            samples: &*samples,
            rates: &*rates,
            history: &*history,
            settings,
            autostart,
            update_line: &*update_line,
            graph_rx: &mut *graph_rx,
            graph_tx: &mut *graph_tx,
        };
        let painted = unsafe { render.paint_popup(&mut view) };
        if !painted {
            return;
        }
        if !popup.is_null() {
            let (card_w, card_h) = (render.card_w, render.card_h);
            let (ox, oy) = (render.margin_x, render.margin_top);
            let (cx, cy) = unsafe { popup_origin(bar, card_w, card_h, scale) };
            let (w, h) = (render.popup_surface.width, render.popup_surface.height);
            unsafe {
                present_layered(popup, &render.popup_surface, cx - ox, cy - oy, w, h);
            }
        }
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
        if !self.popup.is_null() && unsafe { IsWindowVisible(self.popup) } != 0 {
            self.render_popup();
        }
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
        spawn_update_check(self.hwnd as usize);
    }

    fn handle_update_result(&mut self) {
        let Some(result) = UPDATE_RESULT.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        self.update_busy = false;
        let manual = self.update_manual;
        self.update_manual = false;
        let now = now_secs();
        self.last_update_check = now;
        settings::set_last_update_check(now);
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
                if !self.popup.is_null() && unsafe { IsWindowVisible(self.popup) } != 0 {
                    self.render_popup();
                }
                let exe = std::env::current_exe()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if apply_update(&staged, &exe) {
                    unsafe {
                        DestroyWindow(self.hwnd);
                    }
                    return;
                }
                let _ = std::fs::remove_file(&staged);
                self.update_line = status_update_line("Check failed");
            }
        }
        if !self.popup.is_null() && unsafe { IsWindowVisible(self.popup) } != 0 {
            self.render_popup();
        }
    }

    /// Flip one of the three GNOME-parity switches, persist it and refresh
    /// the indicator and open popup immediately.
    fn toggle_setting(&mut self, index: usize) {
        match index {
            0 => {
                self.settings.use_bits = !self.settings.use_bits;
                settings::save(&self.settings);
            }
            1 => {
                self.settings.show_panel_rates = !self.settings.show_panel_rates;
                settings::save(&self.settings);
            }
            2 => {
                self.settings.show_inactive = !self.settings.show_inactive;
                settings::save(&self.settings);
            }
            3 => {
                let enabled = !self.autostart;
                if startup::set_enabled(enabled) {
                    self.autostart = enabled;
                }
            }
            _ => return,
        }
        self.refresh_bar(true);
        if !self.popup.is_null() && unsafe { IsWindowVisible(self.popup) } != 0 {
            self.render_popup();
        }
    }
}

// ---- layered window presentation -----------------------------------------

/// Push `surface` to a layered window at `(x, y)` with per-pixel alpha.
unsafe fn present_layered(
    hwnd: HWND,
    surface: &Surface,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> bool {
    if surface.hdc.is_null() {
        return false;
    }
    let screen = GetDC(null_mut());
    if screen.is_null() {
        return false;
    }
    let dst = POINT { x, y };
    let size = SIZE {
        cx: width,
        cy: height,
    };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ok = UpdateLayeredWindow(
        hwnd,
        screen,
        &dst,
        &size,
        surface.hdc,
        &src,
        0,
        &blend,
        ULW_ALPHA,
    );
    ReleaseDC(null_mut(), screen);
    ok != 0
}

// ---- window procedures ---------------------------------------------------

/// Open the popup window. Renders before showing so the first frame is
/// already complete, and never pumps messages while `App` is borrowed.
fn open_popup() {
    let popup = match with_app(|app| app.popup) {
        Some(popup) if !popup.is_null() => popup,
        _ => return,
    };
    unsafe {
        let taskbar = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
        if fullscreen_app_active(taskbar) {
            return;
        }
        with_app(|app| app.render_popup());
        ShowWindow(popup, SW_SHOW);
        SetForegroundWindow(popup);
        ensure_above_taskbar(popup);
    }
}

/// Clicking the pill toggles the card.
fn toggle_popup() {
    let popup = match with_app(|app| app.popup) {
        Some(popup) if !popup.is_null() => popup,
        _ => return,
    };
    if unsafe { IsWindowVisible(popup) } != 0 {
        unsafe { ShowWindow(popup, SW_HIDE) };
        return;
    }
    open_popup();
}

/// Where the visible popup card should go: anchored above the taskbar pill
/// (or below it when the taskbar is docked at the top), clamped to the screen.
unsafe fn popup_origin(bar: HWND, card_w: i32, card_h: i32, scale: f32) -> (i32, i32) {
    let s = |v: f32| (v * scale).round() as i32;
    let mut anchor: RECT = std::mem::zeroed();
    let have_bar =
        !bar.is_null() && IsWindowVisible(bar) != 0 && GetWindowRect(bar, &mut anchor) != 0;
    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let screen_h = GetSystemMetrics(SM_CYSCREEN);

    let (ax, above, below) = if have_bar {
        (
            (anchor.left + anchor.right) / 2,
            anchor.top - card_h - s(8.0),
            anchor.bottom + s(8.0),
        )
    } else {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        (pt.x, pt.y - card_h - s(12.0), pt.y + s(12.0))
    };
    let margin = s(8.0).max(4);
    let x = (ax - card_w / 2).clamp(margin, (screen_w - card_w - margin).max(margin));
    let preferred = if above < margin && below + card_h <= screen_h - margin {
        below
    } else {
        above
    };
    let y = preferred.clamp(margin, (screen_h - card_h - margin).max(margin));
    (x, y)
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

/// Dock the indicator inside the taskbar just left of the notification area
/// (or above the clock on a vertical taskbar). It never overlaps a visible
/// taskbar child, so it cannot cover the tray, the battery widget or the
/// running-app buttons. Falls back to the bottom-right of the screen when no
/// taskbar is found.
unsafe fn bar_origin(bar: HWND, width: i32, height: i32, scale: f32) -> (i32, i32) {
    let s = |v: f32| (v * scale).round() as i32;
    let _ = bar;
    let (taskbar, rect) = taskbar_window();
    if let Some(tb) = rect {
        let tb_w = tb.right - tb.left;
        let tb_h = tb.bottom - tb.top;
        if tb_w >= tb_h {
            // Left edge of the right-hand cluster: the notification area and
            // any widget sitting beside it (battery, weather, ...). Docking
            // left of that keeps the indicator clear of every one of them.
            let mut edge = tb.right - s(190.0);
            let tray_class = wide("TrayNotifyWnd");
            let tray = FindWindowExW(taskbar, null_mut(), tray_class.as_ptr(), null());
            if !tray.is_null() {
                let mut tr: RECT = std::mem::zeroed();
                if GetWindowRect(tray, &mut tr) != 0 {
                    edge = tr.left;
                }
            }
            let mid = tb.left + tb_w / 2;
            let mut child: HWND = null_mut();
            loop {
                child = FindWindowExW(taskbar, child, null(), null());
                if child.is_null() {
                    break;
                }
                if IsWindowVisible(child) == 0 {
                    continue;
                }
                let mut cr: RECT = std::mem::zeroed();
                if GetWindowRect(child, &mut cr) == 0 || cr.right - cr.left < 2 {
                    continue;
                }
                // Only the right-hand cluster counts: the app buttons and the
                // start button live on the left half and must not push us.
                if cr.left > mid && cr.left < edge {
                    edge = cr.left;
                }
            }
            let right = edge - width - s(6.0);
            let x = right.clamp(
                tb.left + s(4.0),
                (tb.right - width - s(4.0)).max(tb.left + s(4.0)),
            );
            let y = tb.top + ((tb_h - height) / 2).max(0);
            return (x, y);
        }
        let x = tb.left + ((tb_w - width) / 2).max(0);
        let y = (tb.bottom - height - s(48.0)).max(tb.top + s(4.0));
        return (x, y);
    }
    let sw = GetSystemMetrics(SM_CXSCREEN);
    let sh = GetSystemMetrics(SM_CYSCREEN);
    (
        (sw - width - s(12.0)).max(0),
        (sh - height - s(56.0)).max(0),
    )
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
        // The menu owner is the hidden top-level window, not the NOACTIVATE
        // taskbar pill: a NOACTIVATE window cannot be made foreground, and
        // without that the menu would not dismiss correctly.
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
        // Standard Win32 dance: make the menu dismiss when clicking elsewhere.
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
}

/// Handle a command from the taskbar pill's context menu. Commands arrive as
/// WM_COMMAND in `app_wndproc`, including while TrackPopupMenu runs its own
/// modal message loop.
fn handle_command(hwnd: HWND, id: usize) {
    match id {
        ID_AUTOSTART => {
            with_app(|app| {
                let enabled = !app.autostart;
                if startup::set_enabled(enabled) {
                    app.autostart = enabled;
                    if !app.popup.is_null() && unsafe { IsWindowVisible(app.popup) } != 0 {
                        app.render_popup();
                    }
                }
            });
        }
        ID_EXIT => unsafe {
            DestroyWindow(hwnd);
        },
        _ => {}
    }
}

struct AppCell(UnsafeCell<Option<App>>);
// SAFETY: only touched from the thread that created the window.
unsafe impl Sync for AppCell {}

static APP: AppCell = AppCell(UnsafeCell::new(None));

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    unsafe { (*APP.0.get()).as_mut().map(f) }
}

/// Event hook: `EVENT_OBJECT_REORDER` is reported against the desktop window
/// whenever top-level windows change z-order. Explorer's taskbar XAML islands
/// climb above the pill on such a change; lifting it here makes it come back
/// immediately, without polling for it.
unsafe extern "system" fn zorder_changed(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event != EVENT_OBJECT_REORDER || hwnd != GetDesktopWindow() {
        return;
    }
    with_app(|app| {
        if !app.bar.is_null() && app.bar_shown {
            ensure_above_taskbar(app.bar);
        }
        if !app.popup.is_null() && unsafe { IsWindowVisible(app.popup) } != 0 {
            ensure_above_taskbar(app.popup);
        }
    });
}

/// Is a fullscreen app (game, video player, ...) in the foreground on the
/// same monitor as the taskbar?
///
/// Such apps are ordinary top-level windows that cover the monitor, so the
/// taskbar's `IsWindowVisible` stays true while a `WS_EX_TOPMOST` Netr window
/// would render on top of the game. Maximized windows are excluded (they
/// overshoot the monitor bounds by their frame and are zoomed), as are the
/// desktop, the shell and Netr's own windows.
unsafe fn fullscreen_app_active(taskbar: HWND) -> bool {
    let foreground = GetForegroundWindow();
    if foreground.is_null() {
        return false;
    }
    let mut class = [0u16; 64];
    let len = GetClassNameW(foreground, class.as_mut_ptr(), class.len() as i32);
    if len > 0 {
        let name = String::from_utf16_lossy(&class[..(len as usize).min(class.len())]);
        if matches!(
            name.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "NetrBarWindow"
                | "NetrPopup"
                | "NetrAppWindow"
        ) {
            return false;
        }
    }
    // Only the monitor that hosts the taskbar (and the pill) matters. If
    // Explorer's taskbar is gone, the pill falls back to the primary screen,
    // so any fullscreen foreground app should hide it.
    let taskbar_monitor = if taskbar.is_null() {
        MonitorFromWindow(foreground, MONITOR_DEFAULTTONEAREST)
    } else {
        let taskbar_monitor = MonitorFromWindow(taskbar, MONITOR_DEFAULTTONEAREST);
        if taskbar_monitor != MonitorFromWindow(foreground, MONITOR_DEFAULTTONEAREST) {
            return false;
        }
        taskbar_monitor
    };
    if IsZoomed(foreground) != 0 {
        return false;
    }
    let style = GetWindowLongW(foreground, GWL_STYLE) as u32;
    if style & WS_CAPTION == WS_CAPTION {
        return false;
    }
    let mut rect: RECT = std::mem::zeroed();
    if GetWindowRect(foreground, &mut rect) == 0 {
        return false;
    }
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(taskbar_monitor, &mut info) == 0 {
        return false;
    }
    let m = info.rcMonitor;
    rect.left <= m.left && rect.top <= m.top && rect.right >= m.right && rect.bottom >= m.bottom
}

/// Put a Netr window back in front of Explorer when the taskbar has
/// swallowed it.
///
/// Windows 11's taskbar is a stack of XAML islands
/// (`XamlExplorerHostIslandWindow_WASDK`, `TopLevelWindowForOverflowXamlIsland`,
/// ...) that get raised independently of the taskbar window. They can end up
/// above a `WS_EX_TOPMOST` popup, which leaves the pill invisible while
/// `IsWindowVisible` still reports true — the indicator vanishes from the
/// taskbar within seconds of launch, as reported in issue #1. Re-asserting
/// topmost only when the taskbar is found above us avoids a permanent z-order
/// fight with Explorer.
fn ensure_above_taskbar(window: HWND) {
    // GW_HWNDPREV: the window immediately above `window` in z-order.
    const GW_HWNDPREV: u32 = 3;
    unsafe {
        let taskbar = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
        if taskbar.is_null() {
            return;
        }
        let mut above = GetWindow(window, GW_HWNDPREV);
        let mut buried = false;
        // Bounded walk: the taskbar is close to the top, but never loop
        // forever if the window tree changes underneath us.
        for _ in 0..64 {
            if above.is_null() {
                break;
            }
            if above == taskbar {
                buried = true;
                break;
            }
            above = GetWindow(above, GW_HWNDPREV);
        }
        if buried {
            SetWindowPos(
                window,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }
}

/// One timer tick: sample, refresh the taskbar indicator, lift it back above
/// Explorer if the taskbar has covered it, and repaint the popup if it is
/// open. The z-order check rides on this tick instead of a second timer.
fn tick() {
    with_app(|app| {
        app.maybe_start_update_check();
        app.sample();
        app.refresh_bar(false);
        app.sync_bar_visibility();
        if !app.popup.is_null() && unsafe { IsWindowVisible(app.popup) } != 0 {
            app.render_popup();
            ensure_above_taskbar(app.popup);
        }
    });
}

/// Re-read the theme and DPI scale after a settings/display change and rebuild
/// the surfaces if the scale moved. Everything is reused when nothing changed.
fn environment_changed() {
    let dpi = unsafe { GetDpiForSystem() };
    let scale = if dpi == 0 {
        1.0
    } else {
        (dpi as f32 / 96.0).clamp(0.75, 4.0)
    };
    let popup_visible = with_app(|app| {
        if (app.render.scale - scale).abs() > 0.001 && app.render.set_scale(scale) {
            app.bar_width = 0;
        }
        app.bar_light = taskbar_is_light();
        app.sync_bar_visibility();
        app.refresh_bar(true);
        !app.popup.is_null() && unsafe { IsWindowVisible(app.popup) } != 0
    })
    .unwrap_or(false);
    if popup_visible {
        with_app(|app| app.render_popup());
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
            app.bar_shown = false;
            app.refresh_bar(true);
        });
        return 0;
    }

    match message {
        WM_TIMER if wparam == TIMER_REFRESH => {
            tick();
            0
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            environment_changed();
            0
        }
        WM_COMMAND => {
            handle_command(hwnd, wparam & 0xFFFF);
            0
        }
        WM_APP_UPDATE => {
            with_app(|app| app.handle_update_result());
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
    let show = SHOW_POPUP_MSG.load(Ordering::Relaxed);
    if show != 0 && message == show {
        // A second copy was launched (pinned icon, Start menu, double-click on
        // the exe): open the card instead of appearing to do nothing.
        open_popup();
        return 0;
    }
    match message {
        WM_LBUTTONUP => {
            toggle_popup();
            0
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            if let Some((owner, autostart)) = with_app(|app| (app.hwnd, app.autostart)) {
                if !owner.is_null() {
                    show_menu(owner, autostart);
                }
            }
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            environment_changed();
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
        WM_LBUTTONUP => {
            // The popup has no child controls: hit-test the stored switch rows.
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            with_app(|app| {
                let update_hit = app.render.update_hit.is_some_and(|r| {
                    x >= r.left && x < r.right && y >= r.top && y < r.bottom
                });
                if update_hit {
                    app.handle_update_click();
                    return;
                }
                let hit = app
                    .render
                    .hits
                    .iter()
                    .find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
                    .map(|(index, _)| *index);
                if let Some(index) = hit {
                    app.toggle_setting(index);
                }
            });
            0
        }
        WM_ACTIVATE => {
            // Hiding synchronously from WM_ACTIVATE can re-enter activation;
            // defer it to a posted message.
            if (wparam & 0xFFFF) as u32 == WA_INACTIVE {
                PostMessageW(hwnd, WM_APP_HIDE, 0, 0);
            }
            0
        }
        WM_APP_HIDE => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        WM_CLOSE => {
            ShowWindow(hwnd, SW_HIDE);
            0
        }
        WM_DPICHANGED => {
            environment_changed();
            0
        }
        _ => DefWindowProcW(hwnd, message, wparam, lparam),
    }
}

// ---- self-update ---------------------------------------------------------

fn spawn_update_check(hwnd: usize) {
    std::thread::spawn(move || {
        let result = perform_update_check();
        if let Ok(mut slot) = UPDATE_RESULT.lock() {
            *slot = Some(result);
        }
        unsafe {
            PostMessageW(hwnd as HWND, WM_APP_UPDATE, 0, 0);
        }
    });
}

fn perform_update_check() -> UpdateResult {
    let Some(json) = http_get(update::RELEASE_API_URL, 1_000_000) else {
        return UpdateResult::Failed;
    };
    let json = String::from_utf8_lossy(&json);
    let Some(tag) = update::release_tag(&json) else {
        return UpdateResult::Failed;
    };
    if !update::is_newer(&tag, VERSION) {
        return UpdateResult::UpToDate;
    }
    let Some(asset) = update::windows_asset() else {
        return UpdateResult::Failed;
    };
    let url = update::asset_url(&tag, asset);
    let Some(bytes) = http_get(&url, 32 * 1024 * 1024) else {
        return UpdateResult::Failed;
    };
    if bytes.len() < 1024 || !update::looks_like_pe(&bytes) {
        return UpdateResult::Failed;
    }
    let Some(dir) = local_appdata_dir().map(|p| p.join("Netr").join("updates")) else {
        return UpdateResult::Failed;
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return UpdateResult::Failed;
    }
    // Best-effort cleanup of older staged installers.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("exe") {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    let version = tag
        .trim_start_matches(['v', 'V'])
        .to_string();
    let staged = dir.join(format!("Netr-{version}.exe"));
    if std::fs::write(&staged, &bytes).is_err() {
        return UpdateResult::Failed;
    }
    UpdateResult::Updated { version, staged }
}

struct WinHttpHandle(*mut core::ffi::c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Minimal HTTPS GET via WinHTTP (no extra crate): returns the body when
/// the final response after redirects is HTTP 200.
fn http_get(url: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let ua = format!("Netr/{VERSION}");
    let ua = wide(&ua);
    let host = wide(host);
    let verb = wide("GET");
    let path = wide(path);
    let headers = wide("Accept: application/vnd.github+json\r\n");

    unsafe {
        let session = WinHttpHandle(WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            null(),
            null(),
            0,
        ));
        if session.0.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 15_000, 30_000);
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            session.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let connect = WinHttpHandle(WinHttpConnect(
            session.0,
            host.as_ptr(),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connect.0.is_null() {
            return None;
        }
        let request = WinHttpHandle(WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return None;
        }
        if WinHttpSendRequest(
            request.0,
            headers.as_ptr(),
            (headers.len() - 1) as u32,
            null(),
            0,
            0,
            0,
        ) == 0
        {
            return None;
        }
        if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
            return None;
        }
        let mut status: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut u32 as *mut core::ffi::c_void,
            &mut size,
            null_mut(),
        ) == 0
            || status != 200
        {
            return None;
        }
        let mut expected_length: u32 = 0;
        let mut length_size = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut expected_length as *mut u32 as *mut core::ffi::c_void,
            &mut length_size,
            null_mut(),
        ) == 0
        {
            expected_length = 0;
        }
        let mut out = Vec::new();
        loop {
            let mut available: u32 = 0;
            if WinHttpQueryDataAvailable(request.0, &mut available) == 0 {
                return None;
            }
            if available == 0 {
                break;
            }
            if out.len().saturating_add(available as usize) > max_bytes {
                return None;
            }
            let start = out.len();
            out.resize(start + available as usize, 0);
            let mut read: u32 = 0;
            if WinHttpReadData(
                request.0,
                out[start..].as_mut_ptr() as *mut core::ffi::c_void,
                available,
                &mut read,
            ) == 0
            {
                return None;
            }
            if read == 0 {
                break;
            }
            out.truncate(start + read as usize);
        }
        if expected_length != 0 && out.len() != expected_length as usize {
            return None;
        }
        Some(out)
    }
}

fn local_appdata_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(|home| PathBuf::from(home).join("AppData").join("Local"))
        })
}

fn ps_quote(value: &str) -> String {
    value.replace('\'', "''")
}

/// Wait for this process to exit, swap in the downloaded exe (falling back
/// to a writable per-user copy if the current folder is protected), and
/// start the new build. A hidden PowerShell script does the swap because a
/// running Windows executable cannot overwrite itself.
fn apply_update(staged: &Path, exe: &str) -> bool {
    let dir = local_appdata_dir()
        .map(|p| p.join("Netr"))
        .unwrap_or_else(std::env::temp_dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let script_path = dir.join("apply-update.ps1");
    let fallback = dir.join("Netr.exe");
    let pid = std::process::id();
    let script = format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$deadline = (Get-Date).AddSeconds(30)
while (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{
    if ((Get-Date) -gt $deadline) {{ exit 1 }}
    Start-Sleep -Milliseconds 200
}}
$staged = '{staged}'
$target = '{target}'
$fallback = '{fallback}'
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $fallback) | Out-Null
if (Test-Path -LiteralPath $target) {{
    $old = $target + '.old'
    Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
    try {{
        Move-Item -LiteralPath $target -Destination $old -Force -ErrorAction Stop
        try {{
            Move-Item -LiteralPath $staged -Destination $target -Force -ErrorAction Stop
            Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue
            Start-Process -FilePath $target
            Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
            exit
        }} catch {{
            Move-Item -LiteralPath $old -Destination $target -Force -ErrorAction SilentlyContinue
        }}
    }} catch {{}}
}}
try {{
    Copy-Item -LiteralPath $staged -Destination $fallback -Force -ErrorAction Stop
    Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
    Start-Process -FilePath $fallback
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
    exit
}} catch {{}}
if (Test-Path -LiteralPath $target) {{ Start-Process -FilePath $target }}
if (Test-Path -LiteralPath $fallback) {{ Start-Process -FilePath $fallback }}
Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
"#,
        pid = pid,
        staged = ps_quote(&staged.to_string_lossy()),
        target = ps_quote(exe),
        fallback = ps_quote(&fallback.to_string_lossy()),
    );
    if std::fs::write(&script_path, script).is_err() {
        return false;
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

// ---- headless preview and benchmark --------------------------------------

/// Write a `width` x `height` region of a 32-bit top-down bitmap as a BMP.
unsafe fn save_bmp_region(
    path: &str,
    bits: *const u8,
    stride: usize,
    width: i32,
    height: i32,
) -> bool {
    use std::io::Write;
    let row = (width * 4) as usize;
    let image = row * height as usize;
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
    if file.write_all(&header).is_err() {
        return false;
    }
    for y in 0..height as usize {
        let start = bits.add(y * stride);
        let slice = std::slice::from_raw_parts(start, row);
        if file.write_all(slice).is_err() {
            return false;
        }
    }
    true
}

/// Build a synthetic state for previews and benchmarks: one Wi-Fi link and
/// one VPN, a 60-sample history, and rates derived from a fake step.
fn synthetic_app(online: bool, render: Renderer) -> App {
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
        update_line: idle_update_line(),
        update_busy: false,
        update_manual: false,
        last_update_check: 0,
        bar_text: String::new(),
        bar_width: 0,
        bar_key: (false, 0, 0, false, false, 0, false),
        bar_light: false,
        bar_shown: false,
        bar_allowed: true,
        render,
        graph_rx: Vec::with_capacity(64),
        graph_tx: Vec::with_capacity(64),
    }
}

/// Render the popup and taskbar indicator to BMPs without a window. Used to
/// check the layout on a machine that is not running Windows (wine / CI).
pub fn preview(path: &str) {
    let stem = path.strip_suffix(".bmp").unwrap_or(path);
    for (online, suffix) in [(true, ""), (false, "-offline")] {
        let Some(render) = (unsafe { Renderer::new(1.0) }) else {
            errln!("could not create the preview surface");
            return;
        };
        let mut app = synthetic_app(online, render);
        app.render_popup();
        let file = if suffix.is_empty() {
            path.to_string()
        } else {
            format!("{stem}{suffix}.bmp")
        };
        unsafe {
            let surface = &app.render.popup_surface;
            if save_bmp_region(
                &file,
                surface.bits,
                (surface.width * 4) as usize,
                surface.width,
                surface.height,
            ) {
                outln!("wrote {file}");
            } else {
                errln!("could not write {file}");
            }
        }

        let (top, bottom) = app.bar_lines();
        let icon = app.link_icon();
        let online_now = app.state == Connectivity::Online;
        if let Some((w, h)) =
            unsafe { app.render.render_bar((&top, &bottom), icon, online_now, false) }
        {
            let bar_file = format!("{stem}-bar{suffix}.bmp");
            unsafe {
                let surface = &app.render.bar_surface;
                if save_bmp_region(&bar_file, surface.bits, (surface.width * 4) as usize, w, h) {
                    outln!("wrote {bar_file}");
                }
            }
        }
    }
}

/// Time the per-second sample and paint paths without a window.
pub fn bench(iterations: usize) {
    let Some(render) = (unsafe { Renderer::new(1.0) }) else {
        errln!("could not create the bench surface");
        return;
    };
    let mut app = synthetic_app(true, render);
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

    let start = std::time::Instant::now();
    for _ in 0..iterations {
        app.render_popup();
    }
    let paint_ns = start.elapsed().as_nanos() as f64 / iterations as f64;

    let (top, bottom) = app.bar_lines();
    let icon = app.link_icon();
    let start = std::time::Instant::now();
    for _ in 0..iterations {
        let _ = unsafe { app.render.render_bar((&top, &bottom), icon, true, false) };
    }
    let bar_ns = start.elapsed().as_nanos() as f64 / iterations as f64;

    outln!("sample: {:.0} ns/call", sample_ns);
    outln!("  of which read_interfaces: {:.0} ns/call", read_ns);
    outln!("bar:    {:.0} ns/call", bar_ns);
    outln!("paint:  {:.0} ns/call", paint_ns);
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

        // Claim the app identity before any window exists: the shell then
        // groups the pill, the popup and any pinned shortcut under one AUMID
        // instead of treating this as an anonymous exe.
        identity::register();
        let show_popup = RegisterWindowMessageW(wide(SHOW_POPUP_NAME).as_ptr());
        SHOW_POPUP_MSG.store(show_popup, Ordering::Relaxed);

        // One instance per session, or two timers fight over the indicator.
        let mutex = CreateMutexW(null(), 0, wide(MUTEX_NAME).as_ptr());
        if mutex.is_null() {
            return;
        }
        if GetLastError() == windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS {
            // Already running: ask that instance to open its popup, so clicking
            // the pinned icon or the Start menu entry does something visible.
            let running = FindWindowW(wide(BAR_CLASS).as_ptr(), null());
            if !running.is_null() && show_popup != 0 {
                PostMessageW(running, show_popup, 0, 0);
            }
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

        // Taskbar indicator window (per-pixel-alpha layered pill).
        let bar_class = wide(BAR_CLASS);
        let wc_bar = WNDCLASSW {
            style: 0,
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
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            bar_class.as_ptr(),
            wide("Netr").as_ptr(),
            WS_POPUP,
            0,
            0,
            10,
            BAR_H,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );

        // Popup window (per-pixel-alpha layered card with a soft shadow).
        let popup_class = wide("NetrPopup");
        let wc_popup = WNDCLASSW {
            style: 0,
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
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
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

        // Renderer surfaces/fonts live for the life of the process and are
        // rebuilt only if the DPI scale changes.
        let dpi = GetDpiForSystem();
        let scale = if dpi == 0 {
            1.0
        } else {
            (dpi as f32 / 96.0).clamp(0.75, 4.0)
        };
        let Some(render) = Renderer::new(scale) else {
            errln!("could not create the render surfaces");
            DestroyWindow(popup);
            DestroyWindow(bar);
            DestroyWindow(hwnd);
            CloseHandle(mutex);
            return;
        };

        let autostart = startup::is_enabled();
        let mut app = App {
            hwnd,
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
            update_line: idle_update_line(),
            update_busy: false,
            update_manual: false,
            last_update_check: settings::last_update_check(),
            bar_text: String::new(),
            bar_width: 0,
            bar_key: (false, 0, 0, false, false, 0, false),
            bar_light: taskbar_is_light(),
            bar_shown: false,
            bar_allowed: true,
            render,
            graph_rx: Vec::with_capacity(64),
            graph_tx: Vec::with_capacity(64),
        };
        app.sample();
        app.refresh_bar(true);
        // Apply fullscreen/taskbar visibility before the message loop runs so
        // a pill never appears over a fullscreen app that is already open.
        app.sync_bar_visibility();
        (*APP.0.get()) = Some(app);

        // If autostart is on, always refresh the Run entry to point at this
        // executable: after an update or move the new copy claims startup
        // without the user having to toggle it again.
        if autostart {
            startup::set_enabled(true);
        }

        SetTimer(hwnd, TIMER_REFRESH, REFRESH_MS, None);

        // Z-order changes are delivered to this thread's message loop, so a
        // buried pill is lifted as soon as Explorer raises something above it
        // rather than on the next sample tick.
        let zorder_hook = SetWinEventHook(
            EVENT_OBJECT_REORDER,
            EVENT_OBJECT_REORDER,
            null_mut(),
            Some(zorder_changed),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Tear down: kill the timer and destroy the windows. Dropping App
        // releases the GDI surfaces and fonts.
        KillTimer(hwnd, TIMER_REFRESH);
        if !zorder_hook.is_null() {
            UnhookWinEvent(zorder_hook);
        }
        if !bar.is_null() {
            DestroyWindow(bar);
        }
        if !popup.is_null() {
            DestroyWindow(popup);
        }
        (*APP.0.get()) = None;
        CloseHandle(mutex);
    }
}
