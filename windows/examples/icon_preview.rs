//! Render tray-icon layout candidates to BMP files and benchmark the
//! renderer. Runs on any OS: `cargo run --example icon_preview -- <outdir>`.

use netr::trayicon::{format_compact, Layout, TrayIconRenderer};

fn write_bmp(path: &std::path::Path, width: u32, height: u32, bgra: &[u8]) {
    use std::io::Write;
    let image = (width * height * 4) as usize;
    assert_eq!(bgra.len(), image);
    let mut header = Vec::with_capacity(54);
    header.extend_from_slice(b"BM");
    header.extend_from_slice(&((54 + image) as u32).to_le_bytes());
    header.extend_from_slice(&[0, 0, 0, 0]);
    header.extend_from_slice(&54u32.to_le_bytes());
    header.extend_from_slice(&40u32.to_le_bytes());
    header.extend_from_slice(&(width as i32).to_le_bytes());
    header.extend_from_slice(&(-(height as i32)).to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&32u16.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&(image as u32).to_le_bytes());
    header.extend_from_slice(&[0u8; 16]);
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&header).unwrap();
    f.write_all(bgra).unwrap();
}

fn fill_rect(canvas: &mut [u8], w: u32, x0: u32, y0: u32, rw: u32, rh: u32, rgb: (u8, u8, u8)) {
    for y in y0..(y0 + rh).min(canvas.len() as u32 / (w * 4)) {
        for x in x0..(x0 + rw).min(w) {
            let i = ((y * w + x) * 4) as usize;
            canvas[i] = rgb.2;
            canvas[i + 1] = rgb.1;
            canvas[i + 2] = rgb.0;
            canvas[i + 3] = 255;
        }
    }
}

fn blit(canvas: &mut [u8], cw: u32, icon: &[u8], size: u32, dx: u32, dy: u32, scale: u32) {
    for y in 0..size {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            let a = icon[i + 3];
            if a == 0 {
                continue;
            }
            for sy in 0..scale {
                for sx in 0..scale {
                    let px = dx + x * scale + sx;
                    let py = dy + y * scale + sy;
                    let di = ((py * cw + px) * 4) as usize;
                    canvas[di] = icon[i];
                    canvas[di + 1] = icon[i + 1];
                    canvas[di + 2] = icon[i + 2];
                    canvas[di + 3] = 255;
                }
            }
        }
    }
}

fn sheet(out: &std::path::Path, layout: Layout, light: bool) {
    let bg = if light {
        (0xF3, 0xF3, 0xF3)
    } else {
        (0x20, 0x20, 0x20)
    };
    let states: [(&str, bool, f64, f64); 6] = [
        ("zero", true, 0.0, 0.0),
        ("low", true, 900.0, 120.0),
        ("medium", true, 918.0 * 1024.0, 107.0 * 1024.0),
        ("high", true, 12.4 * 1024.0 * 1024.0, 1.8 * 1024.0 * 1024.0),
        (
            "veryhigh",
            true,
            150.0 * 1024.0 * 1024.0,
            45.6 * 1024.0 * 1024.0,
        ),
        ("offline", false, 0.0, 0.0),
    ];
    let cell = 24u32;
    let big_cell = 72u32;
    let w = (cell * states.len() as u32).max(big_cell * states.len() as u32);
    let h = cell + big_cell;
    let mut canvas = vec![0u8; (w * h * 4) as usize];
    fill_rect(&mut canvas, w, 0, 0, w, h, bg);
    let mut r = TrayIconRenderer::new(16, light);
    r.set_layout(layout);
    for (i, &(_, online, rx, tx)) in states.iter().enumerate() {
        r.render(online, rx, tx);
        let dx = i as u32 * cell + (cell - 16) / 2;
        blit(&mut canvas, w, r.pixels(), 16, dx, 4, 1);
        let bx = i as u32 * big_cell + (big_cell - 64) / 2;
        blit(&mut canvas, w, r.pixels(), 16, bx, cell + 4, 4);
    }
    let suffix = if light { "light" } else { "dark" };
    let name = match layout {
        Layout::TwoLineArrows => "layout_A",
        Layout::SingleLine => "layout_B",
        Layout::DownloadOnly => "layout_C",
        Layout::TwoLineColor => "layout_D",
    };
    let path = out.join(format!("{name}_{suffix}.bmp"));
    write_bmp(&path, w, h, &canvas);
    println!("wrote {}", path.display());
}

fn sizes_sheet(out: &std::path::Path) {
    let sizes = [16u32, 20, 24, 32];
    let w = 320u32;
    let h = 160u32;
    let mut canvas = vec![0u8; (w * h * 4) as usize];
    fill_rect(&mut canvas, w, 0, 0, w, h, (0x20, 0x20, 0x20));
    let mut x = 8u32;
    for &size in &sizes {
        let mut r = TrayIconRenderer::new(size, false);
        r.render(true, 918.0 * 1024.0, 107.0 * 1024.0);
        // Actual size, then 2x nearest for inspection.
        blit(&mut canvas, w, r.pixels(), size, x, 8, 1);
        blit(&mut canvas, w, r.pixels(), size, x, 52, 2);
        x += size * 2 + 16;
    }
    let path = out.join("sizes_dark.bmp");
    write_bmp(&path, w, h, &canvas);
    println!("wrote {}", path.display());
}

fn bench() {
    let iterations = 10_000usize;
    let mut r = TrayIconRenderer::new(16, false);
    // Force the actual raster path every call with changing values.
    let start = std::time::Instant::now();
    let mut changed = 0usize;
    for i in 0..iterations {
        let rx = 500_000.0 + (i % 4096) as f64 * 1024.0;
        if r.render(true, rx, 120_000.0) {
            changed += 1;
        }
    }
    let ns = start.elapsed().as_nanos() as f64 / iterations as f64;

    let start = std::time::Instant::now();
    for _ in 0..iterations {
        r.render(
            true,
            500_000.0 + (iterations % 4096) as f64 * 1024.0,
            120_000.0,
        );
    }
    let cached_ns = start.elapsed().as_nanos() as f64 / iterations as f64;
    println!("render changed: {ns:.0} ns/call ({changed} redraws)");
    println!("render cached:  {cached_ns:.0} ns/call");
    println!(
        "sample strings: {} / {}",
        format_compact(918.0 * 1024.0).as_str(),
        format_compact(107.0 * 1024.0).as_str()
    );
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("target/icon-preview"));
    std::fs::create_dir_all(&out).unwrap();
    for layout in [
        Layout::TwoLineArrows,
        Layout::SingleLine,
        Layout::DownloadOnly,
        Layout::TwoLineColor,
    ] {
        sheet(&out, layout, false);
        sheet(&out, layout, true);
    }
    sizes_sheet(&out);
    bench();
}
