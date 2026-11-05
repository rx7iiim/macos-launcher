//! Pixel work: the blurred wallpaper behind the bar and the frosted panel of a menu.

use crate::gfx::Surface;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Gdi::{COLOR_DESKTOP, GetSysColor};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{HSTRING, Result};

fn unpack(p: u32) -> [f32; 3] {
    [(p >> 16 & 255) as f32, (p >> 8 & 255) as f32, (p & 255) as f32]
}

fn pack(c: [f32; 3], a: f32) -> u32 {
    let q = |x: f32| (x * a).round().clamp(0.0, 255.0) as u32;
    ((a * 255.0).round() as u32) << 24 | q(c[0]) << 16 | q(c[1]) << 8 | q(c[2])
}

fn mix(c: [f32; 3], t: [f32; 3], k: f32) -> [f32; 3] {
    std::array::from_fn(|i| c[i] + (t[i] - c[i]) * k)
}

/// Pushes colours away from grey, as the system material does.
fn saturate(c: [f32; 3], k: f32) -> [f32; 3] {
    let l = luma(c);
    std::array::from_fn(|i| (l + (c[i] - l) * k).clamp(0.0, 255.0))
}

fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Three box passes, close to a Gaussian. Alpha is ignored.
pub fn blur(px: &mut [u32], w: usize, h: usize, r: usize) {
    if r == 0 || w == 0 || h == 0 {
        return;
    }
    let mut out = vec![0u32; w.max(h)];
    let mut run = |px: &mut [u32], start: usize, step: usize, n: usize| {
        let at = |px: &[u32], i: isize| px[start + i.clamp(0, n as isize - 1) as usize * step];
        let mut sum = [0u32; 3];
        let mut add = |p: u32, sign: bool| {
            for (i, s) in sum.iter_mut().enumerate() {
                let ch = p >> (8 * i) & 255;
                *s = if sign { *s + ch } else { *s - ch };
            }
            sum
        };
        let r = r as isize;
        for i in -r - 1..r {
            add(at(px, i), true);
        }
        let d = 2 * r as u32 + 1;
        for (i, o) in out[..n].iter_mut().enumerate() {
            let i = i as isize;
            add(at(px, i + r), true);
            let s = add(at(px, i - r - 1), false);
            *o = (s[0] + d / 2) / d | (s[1] + d / 2) / d << 8 | (s[2] + d / 2) / d << 16;
        }
        for (i, o) in out[..n].iter().enumerate() {
            px[start + i * step] = *o;
        }
    };
    for _ in 0..3 {
        for y in 0..h {
            run(px, y * w, 1, w);
        }
        for x in 0..w {
            run(px, x, w, h);
        }
    }
}

pub struct Bar {
    pub px: Vec<u32>,
    /// True when the wallpaper is bright enough to need black text.
    pub dark_text: bool,
}

/// The strip of wallpaper under the bar, blurred and tinted.
pub fn bar(sw: i32, sh: i32, h: i32) -> Bar {
    let rows = (h * 3).min(sh);
    let (w, n) = (sw as usize, rows as usize);
    let mut px = wallpaper_rows(sw, sh, 0, rows).unwrap_or_else(|_| vec![desktop_colour(); w * n]);
    blur(&mut px, w, n, (h / 3) as usize);
    px.truncate(w * h as usize);
    let mean = px.iter().map(|p| luma(unpack(*p)) as f64).sum::<f64>() / px.len() as f64;
    let dark_text = mean > 150.0;
    let (tint, k) = if dark_text { ([255.0; 3], 0.30) } else { ([0.0; 3], 0.14) };
    for p in &mut px {
        *p = pack(mix(saturate(unpack(*p), 1.25), tint, k), 1.0);
    }
    Bar { px, dark_text }
}

/// The desktop colour, used when there is no wallpaper.
fn desktop_colour() -> u32 {
    let c = unsafe { GetSysColor(COLOR_DESKTOP) };
    (c & 255) << 16 | c & 0xff00 | c >> 16 & 255
}

/// Frosted wallpaper for a window at `(x, y, w, h)` on the screen.
pub fn dock(screen: (i32, i32), (x, y, w, h): (i32, i32, i32, i32), dark: bool) -> Vec<u32> {
    let (sw, sh) = screen;
    let y = y.clamp(0, sh - h);
    let mut px = wallpaper_rows(sw, sh, y, h).unwrap_or_else(|_| vec![desktop_colour(); (sw * h) as usize]);
    blur(&mut px, sw as usize, h as usize, 22);
    let (tint, k) = if dark { ([28.0, 28.0, 30.0], 0.42) } else { ([255.0; 3], 0.42) };
    let mut out = Vec::with_capacity((w * h) as usize);
    for row in px.chunks_exact(sw as usize) {
        out.extend((x..x + w).map(|x| {
            let c = unpack(row[x.clamp(0, sw - 1) as usize]);
            pack(mix(saturate(c, 1.4), tint, k), 1.0)
        }));
    }
    out
}

pub fn wallpaper_file() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft/Windows/Themes/TranscodedWallpaper")
}

/// The middle of the wallpaper, filling this size.
pub fn wallpaper_picture(w: i32, h: i32) -> Result<Vec<u32>> {
    wallpaper_rows(w, h, 0, h)
}

/// Decodes the current wallpaper scaled to fill the screen and returns some of its rows.
fn wallpaper_rows(sw: i32, sh: i32, top: i32, rows: i32) -> Result<Vec<u32>> {
    let path = HSTRING::from(wallpaper_file().as_os_str().to_string_lossy().replace('/', "\\"));
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let frame = wic
            .CreateDecoderFromFilename(&path, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?;
        let (mut iw, mut ih) = (0, 0);
        frame.GetSize(&mut iw, &mut ih)?;
        let k = (sw as f64 / iw as f64).max(sh as f64 / ih as f64);
        let (cw, ch) = ((iw as f64 * k).ceil().max(sw as f64), (ih as f64 * k).ceil().max(sh as f64));
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(&frame, cw as u32, ch as u32, WICBitmapInterpolationModeFant)?;
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let area = WICRect { X: (cw as i32 - sw) / 2, Y: (ch as i32 - sh) / 2 + top, Width: sw, Height: rows };
        let mut bytes = vec![0u8; (sw * rows * 4) as usize];
        conv.CopyPixels(&area, sw as u32 * 4, &mut bytes)?;
        Ok(bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
    }
}

/// Geometry of a menu window in pixels: a rounded panel with room for its shadow.
#[derive(Clone, Copy)]
pub struct Panel {
    pub win: (i32, i32),
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
    pub scale: f32,
}

impl Panel {
    /// Signed distance to the rounded edge; negative inside.
    fn distance(&self, px: f32, py: f32, dy: f32) -> f32 {
        let qx = (px - self.x - self.w / 2.0).abs() - self.w / 2.0 + self.radius;
        let qy = (py - dy - self.y - self.h / 2.0).abs() - self.h / 2.0 + self.radius;
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - self.radius
    }
}

/// Frosted glass: the screen behind the menu, blurred, tinted, rounded and shadowed.
pub fn panel(p: &Panel, screen: &Surface, left: i32, top: i32, dark: bool) -> Vec<u32> {
    let (w, h) = p.win;
    let src = screen.pixels();
    let mut px: Vec<u32> = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let row = (y + top).clamp(0, screen.h - 1) * screen.w;
        px.extend((0..w).map(|x| src[(row + (x + left).clamp(0, screen.w - 1)) as usize]));
    }
    blur(&mut px, w as usize, h as usize, (14.0 * p.scale) as usize);
    let (tint, k) = if dark { ([34.0, 34.0, 36.0], 0.74) } else { ([246.0, 246.0, 248.0], 0.76) };
    let rim = if dark { [255.0; 3] } else { [0.0; 3] };
    let (spread, drop) = (20.0 * p.scale, 5.0 * p.scale);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = p.distance(fx, fy, 0.0);
            let inside = (0.5 - d).clamp(0.0, 1.0);
            let fall = (1.0 - p.distance(fx, fy, drop).max(0.0) / spread).clamp(0.0, 1.0);
            let shade = 0.30 * fall * fall * fall;
            let o = &mut px[(y * w + x) as usize];
            let mut c = mix(saturate(unpack(*o), 1.6), tint, k);
            if d > -1.0 {
                c = mix(c, rim, 0.16);
            }
            // Panel over shadow, premultiplied.
            let a = inside + shade * (1.0 - inside);
            let q = |v: f32| (v * inside).round().clamp(0.0, 255.0) as u32;
            *o = ((a * 255.0).round() as u32) << 24 | q(c[0]) << 16 | q(c[1]) << 8 | q(c[2]);
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_keeps_flat_colour_and_spreads_a_point() {
        let mut flat = vec![0x0040_80c0; 30 * 20];
        blur(&mut flat, 30, 20, 4);
        assert!(flat.iter().all(|p| *p == 0x0040_80c0));
        let mut dot = vec![0; 21 * 21];
        dot[10 * 21 + 10] = 0x00ff_ffff;
        blur(&mut dot, 21, 21, 1);
        assert!(dot[10 * 21 + 10] < 0x00ff_ffff && dot[10 * 21 + 11] > 0);
        assert_eq!(dot[10 * 21 + 9], dot[10 * 21 + 11]);
    }

    #[test]
    fn panel_distance_has_the_right_sign() {
        let p = Panel { win: (100, 100), x: 10.0, y: 10.0, w: 80.0, h: 80.0, radius: 10.0, scale: 1.0 };
        assert!(p.distance(50.0, 50.0, 0.0) < 0.0);
        assert!(p.distance(10.5, 10.5, 0.0) > 0.0, "corner is cut");
        assert!(p.distance(5.0, 50.0, 0.0) > 0.0);
    }
}
