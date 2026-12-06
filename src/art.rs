//! Dock icons drawn here in the style of the Mac, and the tile that other apps sit on.

use crate::gfx::*;
use crate::sys;
use std::f32::consts::PI;
use windows::core::Result;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Art {
    Finder,
    Apps,
    Trash,
    Settings,
    Terminal,
    Notes,
    Calculator,
}

/// The drawing that stands in for a Windows app, from its lower-case path or app id.
pub fn for_app(key: &str) -> Option<Art> {
    if key.contains("windows.immersivecontrolpanel") {
        return Some(Art::Settings);
    }
    if key.contains("microsoft.windowscalculator") {
        return Some(Art::Calculator);
    }
    if key == crate::notes::NAME {
        return Some(Art::Notes);
    }
    let file = key.rsplit(['\\', '/']).next()?;
    match file.strip_suffix(".exe")? {
        "systemsettings" => Some(Art::Settings),
        "windowsterminal" | "cmd" | "powershell" | "pwsh" | "conhost" | "openconsole" => Some(Art::Terminal),
        "calculatorapp" | "calc" => Some(Art::Calculator),
        _ => None,
    }
}

/// How an app's picture is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    /// From the user's `icons` folder: as it is.
    Own,
    /// Fills its square and only needs round corners.
    Square,
    /// Stands on a white tile.
    Tile,
}

/// The picture of an app: the user's own if there is one, as in the Dock, else the app's.
pub fn load_app(name: &str, path: &str, size: i32) -> Option<(sys::Icon, Style)> {
    let key = path.to_lowercase();
    let listed = sys::listed_apps().into_iter().find(|a| a.1.to_lowercase() == key).map(|a| a.0);
    let names = [Some(name.to_string()), listed, for_app(&key).map(|a| format!("{a:?}"))];
    if let Some(f) = names.into_iter().flatten().find_map(|n| sys::own_picture(&n))
        && let Ok(i) = sys::picture(&f, size as u32)
    {
        return Some((i, Style::Own));
    }
    // Our Notes has no icon file of its own to fall back on.
    let path = if key == crate::notes::NAME { "C:\\Windows\\notepad.exe" } else { path };
    let i = sys::icon(path, size).ok()?;
    let style = if fills_square(&i.px, i.w, i.h) { Style::Square } else { Style::Tile };
    Some((i, style))
}

pub fn app(p: &Painter, c: &sys::Icon, style: Style, r: Rect) -> Result<()> {
    match style {
        Style::Own => p.image(&c.px, c.w, c.h, r, 1.0),
        Style::Square => {
            let (t, radius) = tile(r);
            p.image_rounded(&c.px, c.w, c.h, t, radius)
        }
        Style::Tile => {
            white_tile(p, r)?;
            let m = r.w * 0.16;
            p.image(&c.px, c.w, c.h, Rect::new(r.x + m, r.y + m, r.w - 2.0 * m, r.h - 2.0 * m), 1.0)
        }
    }
}

const fn grey(l: f32) -> Color {
    rgba(l, l, l, 1.0)
}

/// The rounded square inside an icon's space, and its corner radius.
pub fn tile(r: Rect) -> (Rect, f32) {
    let m = r.w * 0.035;
    let t = Rect::new(r.x + m, r.y + m, r.w - 2.0 * m, r.h - 2.0 * m);
    (t, t.w * 0.225)
}

pub fn draw_tile(p: &Painter, r: Rect, top: Color, bottom: Color) -> Result<()> {
    let (t, radius) = tile(r);
    p.fill(Rect::new(t.x, t.y + r.w * 0.018, t.w, t.h), radius, rgba(0.0, 0.0, 0.0, 0.22));
    p.fill_gradient(t, radius, top, bottom)
}

pub fn white_tile(p: &Painter, r: Rect) -> Result<()> {
    draw_tile(p, r, grey(1.0), grey(0.90))
}

/// `full` is whether the Trash holds anything.
pub fn draw(p: &Painter, art: Art, r: Rect, full: bool) -> Result<()> {
    let (t, radius) = tile(r);
    let k = t.w / 100.0;
    // Every drawing uses a 100 by 100 grid laid over the tile.
    let at = |x: f32, y: f32| v(t.x + x * k, t.y + y * k);
    let area = |x: f32, y: f32, w: f32, h: f32| Rect::new(t.x + x * k, t.y + y * k, w * k, h * k);
    match art {
        Art::Finder => {
            draw_tile(p, r, rgba(0.16, 0.72, 1.0, 1.0), rgba(0.03, 0.42, 0.94, 1.0))?;
            let c = radius / k;
            let profile = [
                Op::Curve(at(57.0, 86.0), at(54.0, 72.0), at(54.5, 58.0)),
                Op::Line(at(43.0, 58.0)),
                Op::Curve(at(43.0, 36.0), at(48.0, 14.0), at(56.0, 0.0)),
            ];
            let mut face = vec![
                Op::Move(at(56.0, 0.0)),
                Op::Line(at(100.0 - c, 0.0)),
                Op::Arc(radius, at(100.0, c)),
                Op::Line(at(100.0, 100.0 - c)),
                Op::Arc(radius, at(100.0 - c, 100.0)),
                Op::Line(at(62.0, 100.0)),
            ];
            face.extend(profile);
            face.push(Op::Close);
            p.path_gradient(&face, t.y, t.y + t.h, rgba(0.97, 0.99, 1.0, 1.0), rgba(0.80, 0.90, 0.99, 1.0))?;
            let ink = rgba(0.05, 0.13, 0.27, 1.0);
            let mut edge = vec![Op::Move(at(62.0, 100.0))];
            edge.extend(profile);
            p.path(&edge, ink, Some(3.0 * k))?;
            for x in [27.0, 74.0] {
                p.line(at(x, 30.0), at(x, 40.0), 5.0 * k, ink);
            }
            let smile = [Op::Move(at(18.0, 66.0)), Op::Curve(at(34.0, 86.0), at(66.0, 86.0), at(82.0, 66.0))];
            p.path(&smile, ink, Some(4.4 * k))?;
            for x in [18.0, 82.0] {
                let q = at(x, 66.0);
                p.dot(q.x, q.y, 2.2 * k, ink);
            }
        }
        Art::Apps => {
            white_tile(p, r)?;
            const C: [[f32; 3]; 9] = [
                [0.98, 0.33, 0.30],
                [1.00, 0.62, 0.04],
                [1.00, 0.80, 0.00],
                [0.20, 0.78, 0.35],
                [0.00, 0.68, 0.75],
                [0.00, 0.48, 1.00],
                [0.35, 0.34, 0.84],
                [0.69, 0.32, 0.87],
                [1.00, 0.18, 0.33],
            ];
            for (i, c) in C.iter().enumerate() {
                let (x, y) = ((i % 3) as f32 * 26.0 + 15.0, (i / 3) as f32 * 26.0 + 15.0);
                p.fill(area(x, y, 18.0, 18.0), 5.0 * k, rgba(c[0], c[1], c[2], 1.0));
            }
        }
        Art::Trash => {
            // A frosted basket, without a tile.
            if full {
                for (x, y, s) in [(33.0, 13.0, 13.0), (52.0, 9.0, 15.0), (68.0, 14.0, 12.0)] {
                    let q = at(x, y);
                    p.dot(q.x, q.y + 1.0 * k, s * k, rgba(0.55, 0.57, 0.60, 1.0));
                    p.dot(q.x, q.y, (s - 1.0) * k, grey(0.96));
                    p.line(at(x - s * 0.4, y - 2.0), at(x + s * 0.2, y + 3.0), 1.2 * k, grey(0.74));
                    p.line(at(x + s * 0.1, y - 6.0), at(x + s * 0.5, y - 1.0), 1.2 * k, grey(0.78));
                }
            }
            let body = [
                Op::Move(at(14.0, 14.0)),
                Op::Line(at(86.0, 14.0)),
                Op::Line(at(77.0, 90.0)),
                Op::Curve(at(76.0, 97.0), at(72.0, 99.0), at(66.0, 99.0)),
                Op::Line(at(34.0, 99.0)),
                Op::Curve(at(28.0, 99.0), at(24.0, 97.0), at(23.0, 90.0)),
                Op::Close,
            ];
            p.path_gradient(&body, t.y, t.y + t.h, rgba(0.97, 0.98, 1.0, 0.94), rgba(0.72, 0.75, 0.79, 0.94))?;
            let wire = rgba(0.42, 0.45, 0.50, 0.55);
            for i in 0..7 {
                let f = i as f32 / 6.0;
                p.line(at(23.0 + 54.0 * f, 25.0), at(30.0 + 40.0 * f, 90.0), 2.0 * k, wire);
            }
            for y in [40.0, 57.0, 74.0] {
                let inset = 17.5 + (y - 14.0) * 0.118;
                p.line(at(inset, y), at(100.0 - inset, y), 1.4 * k, Color { a: 0.32, ..wire });
            }
            p.fill_gradient(area(9.0, 9.0, 82.0, 10.0), 5.0 * k, grey(1.0), grey(0.80))?;
            p.stroke(area(9.0, 9.0, 82.0, 10.0), 5.0 * k, 0.8 * k, rgba(0.35, 0.38, 0.42, 0.5));
        }
        Art::Settings => {
            draw_tile(p, r, grey(0.86), grey(0.55))?;
            let q = at(50.0, 50.0);
            for (teeth, outer, ink) in [(24, 39.0, grey(0.23)), (12, 25.0, grey(0.33))] {
                for i in 0..teeth {
                    let (s, c) = (i as f32 / teeth as f32 * 2.0 * PI).sin_cos();
                    let (a, b) = (outer - 5.0, outer);
                    p.line(at(50.0 + a * c, 50.0 + a * s), at(50.0 + b * c, 50.0 + b * s), 4.0 * k, ink);
                }
                p.ring(q.x, q.y, (outer - 6.0) * k, 5.0 * k, ink);
            }
            for i in 0..6 {
                let (s, c) = (i as f32 / 3.0 * PI + PI / 6.0).sin_cos();
                p.line(at(50.0 + 7.0 * c, 50.0 + 7.0 * s), at(50.0 + 31.0 * c, 50.0 + 31.0 * s), 3.6 * k, grey(0.27));
            }
            p.dot(q.x, q.y, 8.0 * k, grey(0.23));
            p.dot(q.x, q.y, 3.6 * k, grey(0.72));
        }
        Art::Terminal => {
            draw_tile(p, r, grey(0.80), grey(0.56))?;
            p.fill_gradient(area(4.0, 4.0, 92.0, 92.0), radius * 0.88, grey(0.20), grey(0.07))?;
            let ink = grey(0.97);
            p.line(at(20.0, 25.0), at(34.0, 36.0), 5.0 * k, ink);
            p.line(at(34.0, 36.0), at(20.0, 47.0), 5.0 * k, ink);
            p.line(at(42.0, 48.0), at(61.0, 48.0), 5.0 * k, ink);
        }
        Art::Notes => {
            white_tile(p, r)?;
            let c = radius / k;
            let cap = [
                Op::Move(at(0.0, 27.0)),
                Op::Line(at(0.0, c)),
                Op::Arc(radius, at(c, 0.0)),
                Op::Line(at(100.0 - c, 0.0)),
                Op::Arc(radius, at(100.0, c)),
                Op::Line(at(100.0, 27.0)),
                Op::Close,
            ];
            p.path_gradient(&cap, t.y, t.y + 27.0 * k, rgba(1.0, 0.85, 0.30, 1.0), rgba(0.98, 0.73, 0.08, 1.0))?;
            for i in 0..12 {
                let q = at(6.0 + i as f32 * 8.0, 33.5);
                p.dot(q.x, q.y, 1.5 * k, grey(0.72));
            }
            for y in [49.0, 65.0, 81.0] {
                p.line(at(13.0, y), at(87.0, y), 2.0 * k, grey(0.76));
            }
        }
        Art::Calculator => {
            draw_tile(p, r, grey(0.36), grey(0.17))?;
            p.fill(area(15.0, 12.0, 70.0, 19.0), 6.0 * k, grey(0.09));
            for i in 0..12 {
                let (col, row) = (i % 4, i / 4);
                let q = at(23.0 + col as f32 * 18.0, 44.0 + row as f32 * 18.0);
                let ink = match (col, row) {
                    (3, _) => rgba(1.0, 0.62, 0.04, 1.0),
                    (_, 0) => grey(0.66),
                    _ => grey(0.48),
                };
                p.dot(q.x, q.y, 7.2 * k, ink);
            }
        }
    }
    Ok(())
}

/// Whether an icon already fills its square, so that it needs no tile behind it.
pub fn fills_square(px: &[u32], w: i32, h: i32) -> bool {
    let solid = |fx: f32, fy: f32| {
        let (x, y) = ((fx * (w - 1) as f32) as i32, (fy * (h - 1) as f32) as i32);
        px.get((y * w + x) as usize).is_some_and(|p| p >> 24 > 230)
    };
    [0.06, 0.94].iter().all(|e| [0.3, 0.5, 0.7].iter().all(|m| solid(*e, *m) && solid(*m, *e)))
        && [(0.12, 0.12), (0.88, 0.12), (0.12, 0.88), (0.88, 0.88)].iter().all(|c| solid(c.0, c.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_apps_get_their_mac_counterpart() {
        assert_eq!(for_app(crate::notes::NAME), Some(Art::Notes));
        assert_eq!(for_app("c:\\windows\\system32\\notepad.exe"), None);
        assert_eq!(for_app("c:\\program files\\windowsapps\\x\\windowsterminal.exe"), Some(Art::Terminal));
        let settings = "shell:appsfolder\\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows";
        assert_eq!(for_app(settings), Some(Art::Settings));
        assert_eq!(for_app("c:\\program files\\brave\\brave.exe"), None);
        assert_eq!(for_app(""), None);
    }

    #[test]
    fn only_square_icons_go_without_a_tile() {
        assert!(fills_square(&[0xffff_0000; 400], 20, 20));
        let circle: Vec<u32> = (0..400)
            .map(|i| if ((i % 20) as f32 - 9.5).hypot((i / 20) as f32 - 9.5) < 9.6 { 0xffff_0000 } else { 0 })
            .collect();
        assert!(!fills_square(&circle, 20, 20));
    }
}
