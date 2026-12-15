//! Anti-aliased software rasteriser for the Windows UI.
//!
//! Shapes are composited in straight alpha into a 32-bit top-down BGRA bitmap,
//! the same surface GDI text and `UpdateLayeredWindow` use. Edges are covered
//! with 4x4 supersampling, but a distance-field early-out skips the sample
//! loop for every pixel that is clearly inside or outside a shape, so a full
//! card repaint stays cheap. The final [`seal`] pass premultiplies the bitmap
//! and applies the rounded-corner coverage mask for the layered window.
//!
//! Pure Rust with no Win32 dependency, so the rasteriser is unit-tested on any
//! platform.

/// A colour with straight (not premultiplied) alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    pub rgb: [u8; 3],
    pub alpha: f32,
}

pub const fn ink(r: u8, g: u8, b: u8) -> Ink {
    Ink {
        rgb: [r, g, b],
        alpha: 1.0,
    }
}

impl Ink {
    pub const fn alpha(self, alpha: f32) -> Ink {
        Ink { alpha, ..self }
    }
}

/// A rectangle in device pixels, used by the drawing routines.
#[derive(Clone, Copy, Debug)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// Signed distance from a point to a rounded rectangle: negative inside.
#[inline]
pub fn round_rect_distance(px: f32, py: f32, rect: RectF, radius: f32) -> f32 {
    let half_w = rect.w / 2.0;
    let half_h = rect.h / 2.0;
    let r = radius.min(half_w).min(half_h).max(0.0);
    let qx = (px - (rect.x + half_w)).abs() - (half_w - r);
    let qy = (py - (rect.y + half_h)).abs() - (half_h - r);
    let outside = if qx <= 0.0 && qy <= 0.0 {
        0.0
    } else {
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
    };
    outside + qx.max(qy).min(0.0) - r
}

const SAMPLES: f32 = 4.0;

/// Coverage of a rounded rectangle at pixel `(x, y)`, 4x4 supersampled along
/// the edge and short-circuited for pixels clearly inside or outside.
#[inline]
pub fn rounded_coverage(x: f32, y: f32, rect: RectF, radius: f32) -> f32 {
    let centre = round_rect_distance(x + 0.5, y + 0.5, rect, radius);
    if centre <= -0.75 {
        return 1.0;
    }
    if centre >= 0.75 {
        return 0.0;
    }
    let mut covered = 0.0;
    for sy in 0..4 {
        for sx in 0..4 {
            let ox = (sx as f32 + 0.5) / SAMPLES;
            let oy = (sy as f32 + 0.5) / SAMPLES;
            if round_rect_distance(x + ox, y + oy, rect, radius) <= 0.0 {
                covered += 1.0;
            }
        }
    }
    covered / (SAMPLES * SAMPLES)
}

#[inline]
fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let dx = bx - ax;
    let dy = by - ay;
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    };
    let qx = ax + t * dx;
    let qy = ay + t * dy;
    (px - qx).hypot(py - qy)
}

/// A drawing surface backed by a premultiplied-BGRA bitmap after sealing.
pub struct Canvas<'a> {
    bits: &'a mut [u8],
    w: i32,
    h: i32,
    /// Drawing coordinates are shifted by this origin (the shadow margin).
    ox: i32,
    oy: i32,
}

impl<'a> Canvas<'a> {
    /// Wrap a `w` x `h` 32-bit BGRA bitmap. `ox`/`oy` shift drawing
    /// coordinates inside the bitmap; the bitmap is cleared to transparent.
    pub fn new(bits: &'a mut [u8], w: i32, h: i32, ox: i32, oy: i32) -> Self {
        bits.fill(0);
        Self { bits, w, h, ox, oy }
    }

    /// Wrap a bitmap without clearing it, to draw over an existing sealed
    /// background.
    pub fn wrap(bits: &'a mut [u8], w: i32, h: i32, ox: i32, oy: i32) -> Self {
        Self { bits, w, h, ox, oy }
    }

    #[inline]
    fn blend_raw(&mut self, x: i32, y: i32, color: Ink) {
        let (x, y) = (x + self.ox, y + self.oy);
        if x < 0 || y < 0 || x >= self.w || y >= self.h || color.alpha <= 0.0 {
            return;
        }
        let i = ((y * self.w + x) * 4) as usize;
        let dst = &mut self.bits[i..i + 4];
        let sa = color.alpha.clamp(0.0, 1.0);
        // Solid fills take the cheap path: no divide, no floats.
        if sa >= 1.0 {
            dst[0] = color.rgb[2];
            dst[1] = color.rgb[1];
            dst[2] = color.rgb[0];
            dst[3] = 255;
            return;
        }
        let da = dst[3] as f32 * (1.0 / 255.0);
        let oa = sa + da * (1.0 - sa);
        if oa <= 0.0 {
            return;
        }
        let inv = 1.0 / oa;
        let src_weight = sa * inv;
        let dst_weight = da * (1.0 - sa) * inv;
        let src = [
            color.rgb[2] as f32,
            color.rgb[1] as f32,
            color.rgb[0] as f32,
        ];
        for (c, channel) in src.iter().enumerate() {
            let v = channel * src_weight + dst[c] as f32 * dst_weight;
            dst[c] = (v + 0.5) as u8;
        }
        dst[3] = (oa * 255.0 + 0.5) as u8;
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, color: Ink) {
        self.blend_raw(x, y, color);
    }

    /// Store an opaque block of pixels without blending.
    pub fn fill_solid(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: [u8; 3]) {
        for yy in y..y + h {
            let py = yy + self.oy;
            if py < 0 || py >= self.h {
                continue;
            }
            for xx in x..x + w {
                let px = xx + self.ox;
                if px < 0 || px >= self.w {
                    continue;
                }
                let i = ((py * self.w + px) * 4) as usize;
                self.bits[i] = rgb[2];
                self.bits[i + 1] = rgb[1];
                self.bits[i + 2] = rgb[0];
                self.bits[i + 3] = 255;
            }
        }
    }

    pub fn fill_rect(&mut self, rect: RectF, color: Ink) {
        let x0 = rect.x.floor() as i32;
        let y0 = rect.y.floor() as i32;
        let x1 = rect.right().ceil() as i32;
        let y1 = rect.bottom().ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend_raw(x, y, color);
            }
        }
    }

    pub fn fill_round_rect(&mut self, rect: RectF, radius: f32, color: Ink) {
        let x0 = rect.x.floor() as i32;
        let y0 = rect.y.floor() as i32;
        let x1 = rect.right().ceil() as i32;
        let y1 = rect.bottom().ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                let coverage = rounded_coverage(x as f32, y as f32, rect, radius);
                if coverage > 0.0 {
                    self.blend_raw(x, y, color.alpha(color.alpha * coverage));
                }
            }
        }
    }

    pub fn stroke_round_rect(&mut self, rect: RectF, radius: f32, width: f32, color: Ink) {
        let x0 = rect.x.floor() as i32;
        let y0 = rect.y.floor() as i32;
        let x1 = rect.right().ceil() as i32;
        let y1 = rect.bottom().ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                let centre = round_rect_distance(x as f32 + 0.5, y as f32 + 0.5, rect, radius);
                if centre > 0.75 || centre < -(width + 0.75) {
                    continue;
                }
                let mut inside: f32 = 0.0;
                let mut band: f32 = 0.0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let ox = (sx as f32 + 0.5) / SAMPLES;
                        let oy = (sy as f32 + 0.5) / SAMPLES;
                        let d = round_rect_distance(x as f32 + ox, y as f32 + oy, rect, radius);
                        if d <= 0.0 {
                            inside += 1.0;
                        }
                        if d > -width && d <= 0.0 {
                            band += 1.0;
                        }
                    }
                }
                if band > 0.0 {
                    let coverage = (band / 16.0).min(inside / 16.0);
                    self.blend_raw(x, y, color.alpha(color.alpha * coverage));
                }
            }
        }
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Ink) {
        self.fill_round_rect(
            RectF::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
            radius,
            color,
        );
    }

    /// Anti-aliased circle outline with a fixed stroke width.
    pub fn stroke_circle(&mut self, cx: f32, cy: f32, radius: f32, width: f32, color: Ink) {
        let half = width * 0.5;
        let pad = half + 1.0;
        let x0 = (cx - radius - pad).floor() as i32;
        let y0 = (cy - radius - pad).floor() as i32;
        let x1 = (cx + radius + pad).ceil() as i32;
        let y1 = (cy + radius + pad).ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                let d = ((x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) - radius).abs();
                let cov = (half + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_raw(x, y, color.alpha(color.alpha * cov));
                }
            }
        }
    }

    /// Anti-aliased line segment with round caps.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Ink) {
        let half = width * 0.5;
        let pad = half + 1.0;
        let bx0 = (x0.min(x1) - pad).floor() as i32;
        let by0 = (y0.min(y1) - pad).floor() as i32;
        let bx1 = (x0.max(x1) + pad).ceil() as i32;
        let by1 = (y0.max(y1) + pad).ceil() as i32;
        for y in by0..by1 {
            for x in bx0..bx1 {
                let d = dist_to_segment(x as f32 + 0.5, y as f32 + 0.5, x0, y0, x1, y1);
                let cov = (half + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_raw(x, y, color.alpha(color.alpha * cov));
                }
            }
        }
    }

    pub fn polyline(&mut self, pts: &[(f32, f32)], width: f32, color: Ink) {
        for seg in pts.windows(2) {
            self.line(seg[0].0, seg[0].1, seg[1].0, seg[1].1, width, color);
        }
    }

    /// Soft drop shadow falling off with distance from a rounded rectangle.
    /// Pixels strictly inside the opaque card are skipped: the card covers
    /// them anyway.
    pub fn shadow(
        &mut self,
        rect: RectF,
        radius: f32,
        blur: f32,
        color: Ink,
        strength: f32,
        cutout: RectF,
    ) {
        let x0 = (rect.x - blur).floor() as i32;
        let y0 = (rect.y - blur).floor() as i32;
        let x1 = (rect.right() + blur).ceil() as i32;
        let y1 = (rect.bottom() + blur).ceil() as i32;
        let inner_x0 = cutout.x + radius;
        let inner_x1 = cutout.right() - radius;
        let inner_y0 = cutout.y + radius;
        let inner_y1 = cutout.bottom() - radius;
        for y in y0..y1 {
            let fy = y as f32 + 0.5;
            for x in x0..x1 {
                let fx = x as f32 + 0.5;
                if fx >= inner_x0 && fx <= inner_x1 && fy >= inner_y0 && fy <= inner_y1 {
                    continue;
                }
                if fx >= cutout.x
                    && fx <= cutout.right()
                    && fy >= cutout.y
                    && fy <= cutout.bottom()
                    && round_rect_distance(fx, fy, cutout, radius) <= -0.75
                {
                    continue;
                }
                let d = round_rect_distance(fx, fy, rect, radius);
                if d > blur {
                    continue;
                }
                let t = ((blur - d) / blur).clamp(0.0, 1.0);
                let alpha = strength * t * t;
                if alpha > 0.002 {
                    self.blend_raw(x, y, color.alpha(alpha));
                }
            }
        }
    }
}

/// Force the inside of the card opaque and premultiply every pixel for
/// `UpdateLayeredWindow`.
///
/// GDI paints glyphs straight into the colour bytes and leaves the alpha
/// channel alone, so text must sit on an opaque interior. The interior's
/// colour bytes already contain GDI's anti-aliased blending, so they are kept
/// as-is and only alpha is forced to 255; overwriting colour there would
/// destroy glyph smoothing. Pixels outside the card (`mask == 0`) keep only
/// their shadow alpha, and the anti-aliased rim uses the mask coverage.
pub fn seal(bits: &mut [u8], mask: &[u8]) {
    for (i, &m) in mask.iter().enumerate() {
        let p = &mut bits[i * 4..i * 4 + 4];
        if m == 0 {
            let a = p[3];
            if a != 255 {
                for c in &mut p[..3] {
                    *c = ((*c as u32 * a as u32 + 127) / 255) as u8;
                }
            }
        } else if m < 255 {
            let a = m;
            p[3] = a;
            for c in &mut p[..3] {
                *c = ((*c as u32 * a as u32 + 127) / 255) as u8;
            }
        } else if p[3] != 255 {
            p[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(w: i32, h: i32) -> (Vec<u8>, i32, i32) {
        (vec![0u8; (w * h * 4) as usize], w, h)
    }

    #[test]
    fn rounded_rect_corners_stay_transparent() {
        let (mut bits, w, h) = canvas(40, 20);
        let mut c = Canvas::new(&mut bits, w, h, 0, 0);
        c.fill_round_rect(RectF::new(0.0, 0.0, 40.0, 20.0), 10.0, ink(32, 32, 32));
        let corner = &bits[0..4];
        assert_eq!(corner[3], 0, "corner pixel must be transparent");
        let centre = ((10 * 40 + 20) * 4) as usize;
        assert_eq!(bits[centre + 3], 255);
        assert_eq!(&bits[centre..centre + 3], &[32, 32, 32]);
        // A pixel on the straight top edge is fully opaque.
        let edge = ((0 * 40 + 20) * 4) as usize;
        assert_eq!(bits[edge + 3], 255);
    }

    #[test]
    fn seal_keeps_colour_and_forces_alpha_inside() {
        let mut bits = vec![0u8; 4];
        bits[0] = 10;
        bits[1] = 20;
        bits[2] = 30;
        bits[3] = 0; // GDI-style cleared alpha
        seal(&mut bits, &[255]);
        assert_eq!(bits, vec![10, 20, 30, 255]);
    }

    #[test]
    fn seal_premultiplies_rim_and_outside() {
        let mut bits = vec![200, 100, 50, 0, 200, 100, 50, 0];
        seal(&mut bits, &[128, 0]);
        // Rim: alpha becomes 128 and RGB is premultiplied by 128/255.
        assert_eq!(bits[3], 128);
        assert_eq!(bits[0], 100);
        assert_eq!(bits[1], 50);
        assert_eq!(bits[2], 25);
        // Outside: alpha stays 0, RGB is multiplied by 0.
        assert_eq!(&bits[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn line_is_anti_aliased() {
        // A 1px line centred on a pixel boundary spreads fractional coverage
        // over both neighbouring rows instead of a hard aliased step.
        let (mut bits, w, h) = canvas(16, 8);
        let mut c = Canvas::new(&mut bits, w, h, 0, 0);
        c.line(1.0, 4.0, 15.0, 4.0, 1.0, ink(255, 255, 255));
        let row = |y: usize| -> Vec<u8> { (0..16).map(|x| bits[(y * 16 + x) * 4 + 3]).collect() };
        let above = row(3);
        let below = row(4);
        assert!(above.iter().all(|&a| a > 0 && a < 255));
        assert!(below.iter().all(|&a| a > 0 && a < 255));

        // Centred on a pixel row it is fully opaque there.
        let (mut bits, w, h) = canvas(16, 8);
        let mut c = Canvas::new(&mut bits, w, h, 0, 0);
        c.line(1.0, 4.5, 15.0, 4.5, 1.0, ink(255, 255, 255));
        let centre = (0..16)
            .map(|x| bits[(4 * 16 + x) * 4 + 3])
            .collect::<Vec<_>>();
        assert!(centre[1..15].iter().all(|&a| a == 255));
    }

    #[test]
    fn shadow_fades_outward_and_skips_cutout() {
        let (mut bits, w, h) = canvas(80, 80);
        let mut c = Canvas::new(&mut bits, w, h, 0, 0);
        let card = RectF::new(20.0, 20.0, 40.0, 40.0);
        c.shadow(
            RectF::new(20.0, 22.0, 40.0, 40.0),
            8.0,
            10.0,
            ink(0, 0, 0),
            0.5,
            card,
        );
        let centre = ((40 * 80 + 40) * 4) as usize;
        assert_eq!(bits[centre + 3], 0, "cutout stays untouched");
        let near = ((40 * 80 + 17) * 4) as usize;
        let far = ((40 * 80 + 8) * 4) as usize;
        assert!(bits[near + 3] > 0, "shadow near the card");
        assert!(bits[near + 3] > bits[far + 3], "shadow fades with distance");
    }
}
