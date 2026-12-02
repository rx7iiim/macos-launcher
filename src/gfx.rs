//! Direct2D / DirectWrite drawing into 32-bit layered-window surfaces.

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;
use std::cell::RefCell;
use windows_numerics::{Matrix3x2, Vector2};

pub type Color = D2D1_COLOR_F;

pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
    D2D1_COLOR_F { r, g, b, a }
}

pub fn v(x: f32, y: f32) -> Vector2 {
    Vector2 { x, y }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

/// A premultiplied BGRA bitmap selected into its own memory DC.
pub struct Surface {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    pub w: i32,
    pub h: i32,
}

impl Surface {
    pub fn new(w: i32, h: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        unsafe {
            let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bmp.into());
            Ok(Self { dc, bmp, old, bits: bits.cast(), w, h })
        }
    }

    pub fn pixels(&self) -> &[u32] {
        // SAFETY: the DIB section holds exactly w*h 32-bit pixels while `self` lives.
        unsafe { std::slice::from_raw_parts(self.bits, (self.w * self.h) as usize) }
    }

    /// Copies a region of the primary screen.
    pub fn from_screen(x: i32, y: i32, w: i32, h: i32) -> Result<Self> {
        let s = Self::new(w, h)?;
        unsafe {
            let screen = GetDC(None);
            let r = BitBlt(s.dc, 0, 0, w, h, Some(screen), x, y, SRCCOPY);
            ReleaseDC(None, screen);
            r?;
        }
        Ok(s)
    }

    /// Shows the surface as the contents of a layered window.
    pub fn present(&self, hwnd: HWND, x: i32, y: i32) -> Result<()> {
        self.present_faded(hwnd, x, y, 1.0)
    }

    /// The same, see-through: 0 is invisible.
    pub fn present_faded(&self, hwnd: HWND, x: i32, y: i32, opacity: f32) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT { x, y }),
                Some(&SIZE { cx: self.w, cy: self.h }),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Gfx {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    rt: RefCell<ID2D1DCRenderTarget>,
    round: ID2D1StrokeStyle,
    family: HSTRING,
}

/// San Francisco is used when the user has it; otherwise the closest installed face.
const FAMILIES: [PCWSTR; 7] = [
    w!("SF Pro Text"),
    w!("SF Pro"),
    w!("Inter"),
    w!("Inter Variable"),
    w!("Segoe UI Variable Text"),
    w!("Segoe UI Variable"),
    w!("Segoe UI"),
];

const PIXELS: D2D1_PIXEL_FORMAT =
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

fn target(d2d: &ID2D1Factory) -> Result<ID2D1DCRenderTarget> {
    let p = D2D1_RENDER_TARGET_PROPERTIES { pixelFormat: PIXELS, ..Default::default() };
    unsafe { d2d.CreateDCRenderTarget(&p) }
}

/// Uploads premultiplied pixels.
fn bitmap(rt: &ID2D1DCRenderTarget, px: &[u32], w: i32, h: i32, dpi: f32) -> Result<ID2D1Bitmap> {
    assert_eq!(px.len(), (w * h) as usize);
    unsafe {
        rt.CreateBitmap(
            D2D_SIZE_U { width: w as u32, height: h as u32 },
            Some(px.as_ptr().cast()),
            w as u32 * 4,
            &D2D1_BITMAP_PROPERTIES { pixelFormat: PIXELS, dpiX: dpi, dpiY: dpi },
        )
    }
}

/// DirectWrite does not find ⌃, ⌥ and the like by itself. Of the fonts that come with Windows,
/// this one always has them; its lines are very tall, so the text's own height is kept.
fn find_symbols(l: &IDWriteTextLayout, text: &[u16], size: f32) -> Result<()> {
    let mut any = false;
    for (i, c) in text.iter().enumerate() {
        if (0x2190..0x2400).contains(c) && *c != 0x2212 {
            let range = DWRITE_TEXT_RANGE { startPosition: i as u32, length: 1 };
            unsafe { l.SetFontFamilyName(w!("Cambria Math"), range) }?;
            any = true;
        }
    }
    if any {
        unsafe { l.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, size * 1.33, size * 1.07) }?;
    }
    Ok(())
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let rt = RefCell::new(target(&d2d)?);
            let round = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    ..Default::default()
                },
                None,
            )?;
            let mut fonts = None;
            dw.GetSystemFontCollection(&mut fonts, false)?;
            let fonts = fonts.ok_or_else(Error::empty)?;
            let family = FAMILIES
                .into_iter()
                .find(|f| {
                    let (mut i, mut found) = (0, BOOL(0));
                    fonts.FindFamilyName(*f, &mut i, &mut found).is_ok() && found.as_bool()
                })
                .unwrap_or(w!("Segoe UI"));
            Ok(Self { d2d, dw, rt, round, family: HSTRING::from_wide(family.as_wide()) })
        }
    }

    fn layout(&self, text: &str, size: f32, bold: bool, height: f32) -> Result<IDWriteTextLayout> {
        let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        unsafe {
            let f = self.dw.CreateTextFormat(
                &self.family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-US"),
            )?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            let wide: Vec<u16> = text.encode_utf16().collect();
            let l = self.dw.CreateTextLayout(&wide, &f, 4096.0, height)?;
            find_symbols(&l, &wide, size)?;
            Ok(l)
        }
    }

    pub fn measure(&self, text: &str, size: f32, bold: bool) -> f32 {
        let mut m = DWRITE_TEXT_METRICS::default();
        match self.layout(text, size, bold, 100.0) {
            Ok(l) if unsafe { l.GetMetrics(&mut m) }.is_ok() => m.widthIncludingTrailingWhitespace,
            _ => 0.0,
        }
    }

    /// Draws `backdrop` pixel for pixel unless it is empty, then lets `f` paint over it in DIPs.
    pub fn paint(
        &self,
        s: &Surface,
        scale: f32,
        backdrop: &[u32],
        f: impl Fn(&Painter) -> Result<()>,
    ) -> Result<()> {
        // The device is lost after a driver update or some sleeps: rebuild it and draw again.
        self.paint_once(s, scale, backdrop, &f).or_else(|_| {
            *self.rt.borrow_mut() = target(&self.d2d)?;
            self.paint_once(s, scale, backdrop, &f)
        })
    }

    fn paint_once(
        &self,
        s: &Surface,
        scale: f32,
        backdrop: &[u32],
        f: &impl Fn(&Painter) -> Result<()>,
    ) -> Result<()> {
        let rt = self.rt.borrow().clone();
        let dpi = 96.0 * scale;
        unsafe {
            rt.BindDC(s.dc, &RECT { left: 0, top: 0, right: s.w, bottom: s.h })?;
            rt.SetDpi(dpi, dpi);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&rgba(0.0, 0.0, 0.0, 1.0), None)?;
            rt.BeginDraw();
            rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            if !backdrop.is_empty() {
                let bmp = bitmap(&rt, backdrop, s.w, s.h, dpi)?;
                rt.DrawBitmap(&bmp, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            }
            let drawn = f(&Painter { gfx: self, rt: rt.clone(), dpi, brush });
            rt.EndDraw(None, None)?;
            drawn
        }
    }
}

pub struct Painter<'a> {
    pub gfx: &'a Gfx,
    rt: ID2D1DCRenderTarget,
    dpi: f32,
    brush: ID2D1SolidColorBrush,
}

impl Painter<'_> {
    fn ink(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c) };
        &self.brush
    }

    /// Text vertically centred in a line box of height `h`.
    pub fn text(&self, s: &str, x: f32, y: f32, h: f32, size: f32, bold: bool, c: Color) -> Result<()> {
        let l = self.gfx.layout(s, size, bold, h)?;
        unsafe { self.rt.DrawTextLayout(v(x, y), &l, self.ink(c), D2D1_DRAW_TEXT_OPTIONS_NONE) };
        Ok(())
    }

    /// Lays text out inside `r`, on at most `lines` lines, ending in "…" when it does not fit.
    pub fn fit(&self, s: &str, r: Rect, size: f32, weight: i32, align: Align, lines: u32) -> Result<Fitted> {
        unsafe {
            let dw = &self.gfx.dw;
            let f = dw.CreateTextFormat(
                &self.gfx.family,
                None,
                DWRITE_FONT_WEIGHT(weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-US"),
            )?;
            f.SetWordWrapping(if lines > 1 { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP })?;
            f.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            if lines == 1 {
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            }
            let end = dw.CreateEllipsisTrimmingSign(&f)?;
            let how = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
            f.SetTrimming(&how, &end)?;
            let wide: Vec<u16> = s.encode_utf16().collect();
            let layout = dw.CreateTextLayout(&wide, &f, r.w, r.h)?;
            find_symbols(&layout, &wide, size)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            let bounds = Rect::new(r.x + m.left, r.y + m.top.max(0.0), m.width.min(r.w), m.height.min(r.h));
            Ok(Fitted { layout, at: v(r.x, r.y), bounds })
        }
    }

    pub fn put(&self, t: &Fitted, c: Color) {
        unsafe { self.rt.DrawTextLayout(t.at, &t.layout, self.ink(c), D2D1_DRAW_TEXT_OPTIONS_CLIP) };
    }

    /// A symbol of the Windows icon font, centred in `r`.
    pub fn symbol(&self, code: char, r: Rect, size: f32, c: Color) -> Result<()> {
        unsafe {
            let f = self.gfx.dw.CreateTextFormat(
                w!("Segoe Fluent Icons"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-US"),
            )?;
            f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            let mut b = [0u16; 2];
            let l = self.gfx.dw.CreateTextLayout(code.encode_utf16(&mut b), &f, r.w, r.h)?;
            self.rt.DrawTextLayout(v(r.x, r.y), &l, self.ink(c), D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        Ok(())
    }

    /// Runs `f` with drawing limited to `r`.
    pub fn clipped(&self, r: Rect, f: impl FnOnce() -> Result<()>) -> Result<()> {
        unsafe { self.rt.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) };
        let done = f();
        unsafe { self.rt.PopAxisAlignedClip() };
        done
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.rt.FillRoundedRectangle(&rr, self.ink(c)) };
    }

    pub fn stroke(&self, r: Rect, radius: f32, width: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.rt.DrawRoundedRectangle(&rr, self.ink(c), width, None) };
    }

    pub fn line(&self, a: Vector2, b: Vector2, width: f32, c: Color) {
        unsafe { self.rt.DrawLine(a, b, self.ink(c), width, &self.gfx.round) };
    }

    pub fn ring(&self, x: f32, y: f32, r: f32, width: f32, c: Color) {
        let e = D2D1_ELLIPSE { point: v(x, y), radiusX: r, radiusY: r };
        unsafe { self.rt.DrawEllipse(&e, self.ink(c), width, None) };
    }

    pub fn dot(&self, x: f32, y: f32, r: f32, c: Color) {
        let e = D2D1_ELLIPSE { point: v(x, y), radiusX: r, radiusY: r };
        unsafe { self.rt.FillEllipse(&e, self.ink(c)) };
    }

    /// Draws premultiplied pixels scaled into `r`.
    pub fn image(&self, px: &[u32], w: i32, h: i32, r: Rect, opacity: f32) -> Result<()> {
        let b = bitmap(&self.rt, px, w, h, 96.0)?;
        unsafe {
            self.rt.DrawBitmap(&b, Some(&r.d2d()), opacity, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None)
        };
        Ok(())
    }

    /// Fills a rounded panel with the matching part of a surface-sized picture.
    pub fn glass(&self, px: &[u32], w: i32, r: Rect, radius: f32) -> Result<()> {
        let b = bitmap(&self.rt, px, w, px.len() as i32 / w, self.dpi)?;
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe {
            let brush = self.rt.CreateBitmapBrush(&b, None, None)?;
            self.rt.FillRoundedRectangle(&rr, &brush);
        }
        Ok(())
    }

    pub fn path(&self, ops: &[Op], c: Color, stroke: Option<f32>) -> Result<()> {
        let g = self.geometry(ops, stroke.is_none())?;
        unsafe {
            match stroke {
                Some(w) => self.rt.DrawGeometry(&g, self.ink(c), w, None),
                None => self.rt.FillGeometry(&g, self.ink(c), None),
            }
        }
        Ok(())
    }

    /// A vertical gradient from `y0` to `y1`.
    fn shade(&self, y0: f32, y1: f32, top: Color, bottom: Color) -> Result<ID2D1LinearGradientBrush> {
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: top },
            D2D1_GRADIENT_STOP { position: 1.0, color: bottom },
        ];
        let ends = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v(0.0, y0), endPoint: v(0.0, y1) };
        unsafe {
            let stops = self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            self.rt.CreateLinearGradientBrush(&ends, None, &stops)
        }
    }

    pub fn fill_gradient(&self, r: Rect, radius: f32, top: Color, bottom: Color) -> Result<()> {
        let brush = self.shade(r.y, r.y + r.h, top, bottom)?;
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.rt.FillRoundedRectangle(&rr, &brush) };
        Ok(())
    }

    pub fn path_gradient(&self, ops: &[Op], y0: f32, y1: f32, top: Color, bottom: Color) -> Result<()> {
        let brush = self.shade(y0, y1, top, bottom)?;
        let g = self.geometry(ops, true)?;
        unsafe { self.rt.FillGeometry(&g, &brush, None) };
        Ok(())
    }

    /// Draws premultiplied pixels scaled into `r`, cut to round corners.
    pub fn image_rounded(&self, px: &[u32], w: i32, h: i32, r: Rect, radius: f32) -> Result<()> {
        let b = bitmap(&self.rt, px, w, h, 96.0)?;
        let place = D2D1_BRUSH_PROPERTIES {
            opacity: 1.0,
            transform: Matrix3x2 {
                m11: r.w / w as f32,
                m12: 0.0,
                m21: 0.0,
                m22: r.h / h as f32,
                m31: r.x,
                m32: r.y,
            },
        };
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe {
            let brush = self.rt.CreateBitmapBrush(&b, None, Some(&place))?;
            self.rt.FillRoundedRectangle(&rr, &brush);
        }
        Ok(())
    }

    fn geometry(&self, ops: &[Op], filled: bool) -> Result<ID2D1PathGeometry> {
        unsafe {
            let g = self.gfx.d2d.CreatePathGeometry()?;
            let sink = g.Open()?;
            let begin = if filled { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW };
            let mut open = false;
            for op in ops {
                match *op {
                    Op::Move(p) => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        }
                        sink.BeginFigure(p, begin);
                        open = true;
                    }
                    Op::Line(p) => sink.AddLine(p),
                    Op::Curve(a, b, p) => {
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: a, point2: b, point3: p })
                    }
                    Op::Arc(r, p) => sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: p,
                        size: D2D_SIZE_F { width: r, height: r },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    }),
                    Op::Close => {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                    }
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            Ok(g)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Text ready to draw, and the space it covers.
pub struct Fitted {
    layout: IDWriteTextLayout,
    at: Vector2,
    pub bounds: Rect,
}

#[derive(Clone, Copy, Debug)]
pub enum Op {
    Move(Vector2),
    Line(Vector2),
    Curve(Vector2, Vector2, Vector2),
    /// Clockwise arc of the given radius to a point.
    Arc(f32, Vector2),
    Close,
}
