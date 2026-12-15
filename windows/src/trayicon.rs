//! Pure-Rust tray icon renderer for Windows.
//!
//! Renders compact download/upload rates directly into a 32-bit BGRA icon
//! buffer sized for the notification area. There are no Win32 calls here, so
//! the renderer can be unit-tested, previewed and benchmarked on any OS; the
//! Windows UI layer only wraps the pixels in an HICON.
//!
//! Design constraints (16x16 logical pixels at 100% DPI, scaled to 20/24/32
//! for higher DPI):
//!   * two lines of 3x5 pixel glyphs: download on top, upload below
//!   * download is green and upload is blue, matching the GNOME extension
//!   * each value is at most four characters ("0", "900B", "918K", "1.8M")
//!   * no heap allocation in steady-state rendering

/// Logical icon grid. Everything is laid out on a 16x16 grid and scaled by
/// integer rectangles to the requested pixel size (16, 20, 24, 32, ...).
const GRID: u32 = 16;

/// A compact rate string of at most four characters, stored inline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactRate {
    buf: [u8; 4],
    len: u8,
}

impl CompactRate {
    fn from_parts(parts: &[u8]) -> Self {
        let mut buf = [0u8; 4];
        let len = parts.len().min(4);
        buf[..len].copy_from_slice(&parts[..len]);
        Self {
            buf,
            len: len as u8,
        }
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: only ASCII bytes are ever written by `format_compact`.
        std::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }
}

/// Compact human-readable rate for the tray icon (max four characters).
///
/// Mirrors `format_rate`'s units and 1024 divisors, but trims precision to fit
/// the icon: one decimal below 10, integer from 10 to 999.
pub fn format_compact(bytes_per_sec: f64) -> CompactRate {
    let v = if bytes_per_sec.is_finite() && bytes_per_sec > 0.0 {
        bytes_per_sec
    } else {
        0.0
    };
    if v < 1.0 {
        return CompactRate::from_parts(b"0");
    }
    if v < 1024.0 {
        let n = v.round() as u64;
        if n < 10 {
            return CompactRate::from_parts(&[b'0' + n as u8, b'B']);
        }
        if n < 100 {
            return CompactRate::from_parts(&[b'0' + (n / 10) as u8, b'0' + (n % 10) as u8, b'B']);
        }
        if n <= 999 {
            return CompactRate::from_parts(&[
                b'0' + (n / 100) as u8,
                b'0' + ((n / 10) % 10) as u8,
                b'0' + (n % 10) as u8,
                b'B',
            ]);
        }
    }

    let units = *b"KMGT";
    let mut value = v / 1024.0;
    let mut unit = 0usize;
    while value >= 1000.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let suffix = units[unit];
    if value < 10.0 {
        let scaled = (value * 10.0).round() as u64;
        if scaled >= 100 {
            // Rounded up to 10.0: print as two digits without a decimal.
            CompactRate::from_parts(&[b'1', b'0', suffix])
        } else {
            CompactRate::from_parts(&[
                b'0' + (scaled / 10) as u8,
                b'.',
                b'0' + (scaled % 10) as u8,
                suffix,
            ])
        }
    } else if value < 100.0 {
        let n = value.round() as u64;
        CompactRate::from_parts(&[b'0' + (n / 10) as u8, b'0' + (n % 10) as u8, suffix])
    } else {
        let n = value.round().min(999.0) as u64;
        CompactRate::from_parts(&[
            b'0' + (n / 100) as u8,
            b'0' + ((n / 10) % 10) as u8,
            b'0' + (n % 10) as u8,
            suffix,
        ])
    }
}

/// 3x5 pixel glyphs, top row first, each row 3 bits (bit 2 = left column).
fn glyph(c: u8) -> ([u8; 5], u8) {
    match c {
        b'0' => ([0b111, 0b101, 0b101, 0b101, 0b111], 3),
        b'1' => ([0b010, 0b110, 0b010, 0b010, 0b111], 3),
        b'2' => ([0b111, 0b001, 0b111, 0b100, 0b111], 3),
        b'3' => ([0b111, 0b001, 0b111, 0b001, 0b111], 3),
        b'4' => ([0b101, 0b101, 0b111, 0b001, 0b001], 3),
        b'5' => ([0b111, 0b100, 0b111, 0b001, 0b111], 3),
        b'6' => ([0b111, 0b100, 0b111, 0b101, 0b111], 3),
        b'7' => ([0b111, 0b001, 0b010, 0b010, 0b010], 3),
        b'8' => ([0b111, 0b101, 0b111, 0b101, 0b111], 3),
        b'9' => ([0b111, 0b101, 0b111, 0b001, 0b111], 3),
        b'.' => ([0b000, 0b000, 0b000, 0b000, 0b010], 1),
        b'B' => ([0b110, 0b101, 0b110, 0b101, 0b110], 3),
        b'K' => ([0b101, 0b101, 0b110, 0b101, 0b101], 3),
        b'M' => ([0b101, 0b111, 0b111, 0b101, 0b101], 3),
        b'G' => ([0b111, 0b100, 0b101, 0b101, 0b111], 3),
        b'T' => ([0b111, 0b010, 0b010, 0b010, 0b010], 3),
        b'O' => ([0b111, 0b101, 0b101, 0b101, 0b111], 3),
        b'F' => ([0b111, 0b100, 0b110, 0b100, 0b100], 3),
        _ => ([0, 0, 0, 0, 0], 3),
    }
}

fn down_arrow() -> [u8; 5] {
    [0b010, 0b010, 0b010, 0b111, 0b010]
}

fn up_arrow() -> [u8; 5] {
    [0b010, 0b111, 0b010, 0b010, 0b010]
}

fn text_width(text: &str) -> u32 {
    let mut w = 0u32;
    for (i, b) in text.bytes().enumerate() {
        if i > 0 {
            w += 1;
        }
        w += glyph(b).1 as u32;
    }
    w
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// A: two lines, arrow + value on each line.
    TwoLineArrows,
    /// B: single line `↓1 ↑2` (only one digit per direction fits).
    SingleLine,
    /// C: download only, arrow + value.
    DownloadOnly,
    /// D: two lines, colour-coded 4-character values, no arrows.
    TwoLineColor,
}

/// Link-state glyph shown when panel rates are hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkIcon {
    Wifi,
    Ethernet,
    Vpn,
    Offline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderKey {
    rx: CompactRate,
    tx: CompactRate,
    online: bool,
    show_rates: bool,
    icon: LinkIcon,
}

pub struct TrayIconRenderer {
    size: u32,
    light: bool,
    layout: Layout,
    pixels: Vec<u8>,
    last: Option<RenderKey>,
}

impl TrayIconRenderer {
    pub fn new(size: u32, light: bool) -> Self {
        let size = size.max(8);
        Self {
            size,
            light,
            layout: Layout::TwoLineColor,
            pixels: vec![0u8; (size * size * 4) as usize],
            last: None,
        }
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    pub fn set_layout(&mut self, layout: Layout) {
        if self.layout != layout {
            self.layout = layout;
            self.last = None;
        }
    }

    pub fn set_light(&mut self, light: bool) {
        if self.light != light {
            self.light = light;
            self.last = None;
        }
    }

    /// Force the next `render` call to redraw even if the values match, for
    /// example after a failed tray icon update.
    pub fn invalidate(&mut self) {
        self.last = None;
    }

    /// Render `online`, `rx` and `tx` into the internal buffer with rates
    /// visible (the default view). Returns true when the visible
    /// representation changed and the buffer was rewritten.
    pub fn render(&mut self, online: bool, rx: f64, tx: f64) -> bool {
        let icon = if online {
            LinkIcon::Wifi
        } else {
            LinkIcon::Offline
        };
        self.render_full(online, rx, tx, true, icon)
    }

    /// Full renderer used by the app: when `show_rates` is false the icon
    /// shows only the link-state glyph, matching the GNOME panel's
    /// "Show rates in the panel" switch. Repeated identical inputs cost one
    /// key comparison and no drawing or allocation.
    pub fn render_full(
        &mut self,
        online: bool,
        rx: f64,
        tx: f64,
        show_rates: bool,
        icon: LinkIcon,
    ) -> bool {
        let rates = online && show_rates;
        let rx_text = if rates {
            format_compact(rx)
        } else {
            CompactRate::from_parts(b"")
        };
        let tx_text = if rates {
            format_compact(tx)
        } else {
            CompactRate::from_parts(b"")
        };
        let key = RenderKey {
            rx: rx_text,
            tx: tx_text,
            online,
            show_rates,
            icon,
        };
        if self.last == Some(key) {
            return false;
        }
        self.last = Some(key);
        self.pixels.fill(0);
        if !show_rates {
            let color = if online {
                self.color_icon()
            } else {
                self.color_offline()
            };
            self.draw_link_icon(icon, color);
            return true;
        }
        if !online {
            self.draw_centered(b"OFF", 5, self.color_offline());
        } else {
            let (rx_color, tx_color) = self.colors();
            match self.layout {
                Layout::TwoLineColor => {
                    self.draw_centered(rx_text.as_str().as_bytes(), 2, rx_color);
                    self.draw_centered(tx_text.as_str().as_bytes(), 9, tx_color);
                }
                Layout::TwoLineArrows => {
                    let rx_s = trim3(rx_text.as_str().as_bytes());
                    let tx_s = trim3(tx_text.as_str().as_bytes());
                    self.draw_arrow_line(&down_arrow(), rx_s, 2, rx_color);
                    self.draw_arrow_line(&up_arrow(), tx_s, 9, tx_color);
                }
                Layout::SingleLine => {
                    // Only one digit per direction fits at 16 px.
                    let rx_s = [first_digit(rx_text.as_str().as_bytes())];
                    let tx_s = [first_digit(tx_text.as_str().as_bytes())];
                    let mut x = 1u32;
                    self.draw_arrow_line_at(&down_arrow(), &rx_s, x, 5, rx_color);
                    x += 4 + 7 + 1;
                    self.draw_arrow_line_at(&up_arrow(), &tx_s, x, 5, tx_color);
                }
                Layout::DownloadOnly => {
                    let rx_s = trim3(rx_text.as_str().as_bytes());
                    let w = 4 + text_width(std::str::from_utf8(rx_s).unwrap_or(""));
                    let x = (GRID.saturating_sub(w)) / 2;
                    self.draw_arrow_line_at(&down_arrow(), rx_s, x, 5, rx_color);
                }
            }
        }
        true
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    fn colors(&self) -> (u32, u32) {
        if self.light {
            // GNOME light palette: #12803D and #216BCC.
            (0x0012_803D, 0x0021_6BCC)
        } else {
            // GNOME dark palette: #57D98C and #5C9EFA.
            (0x0057_D98C, 0x005C_9EFA)
        }
    }

    fn color_offline(&self) -> u32 {
        if self.light {
            0x00CF_222E
        } else {
            0x00FF_7B72
        }
    }

    fn color_icon(&self) -> u32 {
        if self.light {
            0x001F_1F1F
        } else {
            0x00F0_F0F0
        }
    }

    /// Draw a link-state glyph on the 16x16 logical grid when panel rates are
    /// hidden, matching the GNOME panel icon.
    fn draw_link_icon(&mut self, icon: LinkIcon, rgb: u32) {
        for ly in 0..GRID {
            for lx in 0..GRID {
                if in_icon(icon, lx as f32 + 0.5, ly as f32 + 0.5) {
                    self.plot(lx, ly, rgb);
                }
            }
        }
    }

    fn draw_centered(&mut self, text: &[u8], y: u32, rgb: u32) {
        let s = std::str::from_utf8(text).unwrap_or("");
        let w = text_width(s);
        let x = GRID.saturating_sub(w) / 2;
        self.draw_text(text, x, y, rgb);
    }

    fn draw_arrow_line(&mut self, arrow: &[u8; 5], text: &[u8], y: u32, rgb: u32) {
        let s = std::str::from_utf8(text).unwrap_or("");
        let w = 3 + 1 + text_width(s);
        let x = GRID.saturating_sub(w) / 2;
        self.draw_arrow_line_at(arrow, text, x, y, rgb);
    }

    fn draw_arrow_line_at(&mut self, arrow: &[u8; 5], text: &[u8], x: u32, y: u32, rgb: u32) {
        for (row, bits) in arrow.iter().enumerate() {
            for col in 0..3u32 {
                if bits & (1 << (2 - col)) != 0 {
                    self.plot(x + col, y + row as u32, rgb);
                }
            }
        }
        self.draw_text(text, x + 4, y, rgb);
    }

    fn draw_text(&mut self, text: &[u8], mut x: u32, y: u32, rgb: u32) {
        for &b in text {
            let (rows, width) = glyph(b);
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..width {
                    if bits & (1 << (width - 1 - col)) != 0 {
                        self.plot(x + col as u32, y + row as u32, rgb);
                    }
                }
            }
            x += width as u32 + 1;
        }
    }

    /// Plot one logical pixel as a filled rectangle scaled to the icon size.
    fn plot(&mut self, lx: u32, ly: u32, rgb: u32) {
        if lx >= GRID || ly >= GRID {
            return;
        }
        let x0 = lx * self.size / GRID;
        let x1 = ((lx + 1) * self.size / GRID).max(x0 + 1).min(self.size);
        let y0 = ly * self.size / GRID;
        let y1 = ((ly + 1) * self.size / GRID).max(y0 + 1).min(self.size);
        let b = (rgb & 0xFF) as u8;
        let g = ((rgb >> 8) & 0xFF) as u8;
        let r = ((rgb >> 16) & 0xFF) as u8;
        for y in y0..y1 {
            for x in x0..x1 {
                let idx = ((y * self.size + x) * 4) as usize;
                self.pixels[idx] = b;
                self.pixels[idx + 1] = g;
                self.pixels[idx + 2] = r;
                self.pixels[idx + 3] = 255;
            }
        }
    }
}

fn trim3(s: &[u8]) -> &[u8] {
    &s[..s.len().min(3)]
}

fn in_round_rect_filled(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    let dx = (x0 + r - x).max(x - (x1 - r)).max(0.0);
    let dy = (y0 + r - y).max(y - (y1 - r)).max(0.0);
    dx * dx + dy * dy <= r * r
}

#[allow(clippy::too_many_arguments)]
fn in_round_rect_outline(
    x: f32,
    y: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    r: f32,
    th: f32,
) -> bool {
    in_round_rect_filled(x, y, x0, y0, x1, y1, r)
        && !in_round_rect_filled(x, y, x0 + th, y0 + th, x1 - th, y1 - th, (r - th).max(0.0))
}

fn in_segment(x: f32, y: f32, x1: f32, y1: f32, x2: f32, y2: f32, th: f32) -> bool {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((x - x1) * dx + (y - y1) * dy) / len2).clamp(0.0, 1.0)
    };
    let px = x1 + t * dx;
    let py = y1 + t * dy;
    ((x - px) * (x - px) + (y - py) * (y - py)).sqrt() <= th * 0.5
}

fn in_icon(icon: LinkIcon, x: f32, y: f32) -> bool {
    match icon {
        LinkIcon::Wifi => {
            let (cx, cy) = (8.0_f32, 12.5_f32);
            let dx = x - cx;
            let dy = y - cy;
            let d = (dx * dx + dy * dy).sqrt();
            if d <= 1.5 {
                return true;
            }
            let deg = dy.atan2(dx).to_degrees();
            (-140.0..=-40.0).contains(&deg) && ((d - 4.0).abs() <= 0.8 || (d - 7.0).abs() <= 0.8)
        }
        LinkIcon::Ethernet => {
            in_round_rect_outline(x, y, 2.5, 3.5, 13.5, 10.5, 1.2, 1.3)
                || in_segment(x, y, 8.0, 10.5, 8.0, 12.8, 1.3)
                || in_segment(x, y, 5.0, 13.5, 11.0, 13.5, 1.3)
        }
        LinkIcon::Vpn => {
            let (cx, cy) = (8.0_f32, 7.5_f32);
            let dx = x - cx;
            let dy = y - cy;
            let d = (dx * dx + dy * dy).sqrt();
            let deg = dy.atan2(dx).to_degrees();
            in_round_rect_filled(x, y, 4.0, 7.5, 12.0, 13.5, 1.5)
                || ((-180.0..=0.0).contains(&deg) && (d - 2.8).abs() <= 0.8)
                || in_segment(x, y, 5.2, 7.0, 5.2, 8.5, 1.3)
                || in_segment(x, y, 10.8, 7.0, 10.8, 8.5, 1.3)
        }
        LinkIcon::Offline => {
            let dx = x - 8.0;
            let dy = y - 8.0;
            let d = (dx * dx + dy * dy).sqrt();
            (d - 5.0).abs() <= 0.8 || in_segment(x, y, 4.7, 4.7, 11.3, 11.3, 1.4)
        }
    }
}

fn first_digit(s: &[u8]) -> u8 {
    s.first()
        .copied()
        .filter(|b| b.is_ascii_digit())
        .unwrap_or(b'0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_rate_fits_four_chars() {
        let cases = [
            (0.0, "0"),
            (f64::NAN, "0"),
            (-5.0, "0"),
            (5.0, "5B"),
            (42.0, "42B"),
            (512.0, "512B"),
            (1024.0, "1.0K"),
            (918.0 * 1024.0, "918K"),
            (12.4 * 1024.0 * 1024.0, "12M"),
            (1.8 * 1024.0 * 1024.0, "1.8M"),
            (150.0 * 1024.0 * 1024.0, "150M"),
            (2.0 * 1024.0 * 1024.0 * 1024.0, "2.0G"),
        ];
        for (input, expected) in cases {
            let got = format_compact(input);
            assert_eq!(got.as_str(), expected, "input={input}");
            assert!(got.as_str().len() <= 4);
            assert!(text_width(got.as_str()) <= GRID - 1, "{got:?} too wide");
        }
    }

    #[test]
    fn render_caches_unchanged_values() {
        let mut r = TrayIconRenderer::new(16, false);
        assert!(r.render(true, 1024.0, 512.0));
        let first = r.pixels().to_vec();
        assert!(!r.render(true, 1024.0, 512.0));
        assert_eq!(r.pixels(), &first[..]);
        // Theme flip or state change invalidates.
        assert!(r.render(false, 1024.0, 512.0));
        assert!(r.render(true, 2048.0, 512.0));
        r.set_light(true);
        assert!(r.render(true, 2048.0, 512.0));
    }

    #[test]
    fn offline_renders_red_off_glyphs() {
        let mut r = TrayIconRenderer::new(16, false);
        r.render(false, 12345.0, 67890.0);
        let px = r.pixels();
        assert!(px.chunks_exact(4).any(|p| p == [0x72, 0x7B, 0xFF, 255]));
        // No green/blue online pixels when offline.
        assert!(!px.chunks_exact(4).any(|p| p == [0x8C, 0xD9, 0x57, 255]));
    }

    #[test]
    fn icon_only_mode_matches_panel_switch() {
        let mut r = TrayIconRenderer::new(16, false);
        assert!(r.render_full(true, 918.0 * 1024.0, 107.0 * 1024.0, true, LinkIcon::Wifi));
        let rates = r.pixels().to_vec();
        assert!(r.render_full(true, 918.0 * 1024.0, 107.0 * 1024.0, false, LinkIcon::Wifi));
        assert_ne!(r.pixels(), &rates[..]);
        assert!(!r.render_full(true, 918.0 * 1024.0, 107.0 * 1024.0, false, LinkIcon::Wifi));
        // Changing the link kind or offline state redraws the glyph.
        assert!(r.render_full(true, 918.0 * 1024.0, 107.0 * 1024.0, false, LinkIcon::Vpn));
        assert!(r.render_full(false, 0.0, 0.0, false, LinkIcon::Offline));
        let px = r.pixels();
        assert!(px.chunks_exact(4).any(|p| p == [0x72, 0x7B, 0xFF, 255]));
    }

    #[test]
    fn renders_all_sizes_with_alpha() {
        for size in [16u32, 20, 24, 32] {
            let mut r = TrayIconRenderer::new(size, false);
            r.render(true, 918.0 * 1024.0, 107.0 * 1024.0);
            assert_eq!(r.pixels().len(), (size * size * 4) as usize);
            let opaque = r.pixels().chunks_exact(4).filter(|p| p[3] == 255).count();
            assert!(opaque > 0, "size {size} rendered nothing");
            assert!(
                opaque < (size * size) as usize,
                "size {size} is fully opaque"
            );
        }
    }
}
