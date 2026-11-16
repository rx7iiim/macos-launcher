//! Right-click menus of the Finder.

use crate::backdrop;
use crate::gfx::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const ROW: f32 = 22.0;
const GAP: f32 = 11.0;
const PAD: f32 = 5.0;
const SHADOW: f32 = 24.0;
const FONT: f32 = 13.0;

pub enum Row<T> {
    Sep,
    Cmd { label: String, keys: &'static str, on: bool, act: T },
}

pub fn row<T>(label: impl Into<String>, keys: &'static str, on: bool, act: T) -> Row<T> {
    Row::Cmd { label: label.into(), keys, on, act }
}

fn height<T>(r: &Row<T>) -> f32 {
    if matches!(r, Row::Sep) { GAP } else { ROW }
}

/// Room for ticks, where there are any.
fn gutter<T>(rows: &[Row<T>]) -> f32 {
    let ticked = |r: &Row<T>| matches!(r, Row::Cmd { label, .. } if label.starts_with('✓'));
    if rows.iter().any(ticked) { 12.0 } else { 0.0 }
}

fn usable<T>(r: &Row<T>) -> bool {
    matches!(r, Row::Cmd { on: true, .. })
}

fn draw<T>(gfx: &Gfx, s: &Surface, scale: f32, back: &[u32], w: f32, rows: &[Row<T>], hot: Option<usize>, dark: bool) -> Result<()> {
    let base = if dark { rgba(1.0, 1.0, 1.0, 0.92) } else { rgba(0.0, 0.0, 0.0, 0.88) };
    let fade = |k: f32| Color { a: base.a * k, ..base };
    gfx.paint(s, scale, back, |p| {
        let (x, w) = (SHADOW + PAD, w - 2.0 * PAD);
        let gutter = gutter(rows);
        let mut y = SHADOW + PAD;
        for (i, r) in rows.iter().enumerate() {
            match r {
                Row::Sep => p.fill(Rect::new(x + 10.0, y + GAP / 2.0 - 0.5, w - 20.0, 1.0), 0.0, fade(0.14)),
                Row::Cmd { label, keys, on, .. } => {
                    let lit = hot == Some(i);
                    if lit {
                        p.fill(Rect::new(x, y, w, ROW), 5.0, rgba(0.0, 0.478, 1.0, 1.0));
                    }
                    let ink = |a| if lit { rgba(1.0, 1.0, 1.0, 1.0) } else { fade(if *on { a } else { 0.3 }) };
                    let r = Rect::new(x + 12.0, y - 0.5, w - 24.0, ROW);
                    let name = Rect { x: r.x + gutter, w: r.w - gutter, ..r };
                    match label.strip_prefix("✓ ") {
                        Some(l) => {
                            p.put(&p.fit("✓", Rect { x: r.x - 4.0, ..r }, FONT, 400, Align::Left, 1)?, ink(1.0));
                            p.put(&p.fit(l, name, FONT, 400, Align::Left, 1)?, ink(1.0));
                        }
                        None => p.put(&p.fit(label, name, FONT, 400, Align::Left, 1)?, ink(1.0)),
                    }
                    p.put(&p.fit(keys, r, FONT, 400, Align::Right, 1)?, ink(0.45));
                }
            }
            y += height(r);
        }
        Ok(())
    })
}

unsafe extern "system" fn menu_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

/// Shows a menu at a point of the screen and waits for a choice. Messages keep flowing
/// meanwhile, so never call this while holding window state.
pub fn show<T: Copy>(gfx: &Gfx, scale: f32, dark: bool, at: POINT, rows: &[Row<T>]) -> Option<T> {
    let text = |r: &Row<T>| match r {
        Row::Sep => 0.0,
        Row::Cmd { label, keys, .. } => {
            gutter(rows) + gfx.measure(label.trim_start_matches("✓ "), FONT, false) + if keys.is_empty() { 0.0 } else { 30.0 + gfx.measure(keys, FONT, false) }
        }
    };
    let w = (rows.iter().map(text).fold(0.0, f32::max) + 2.0 * (PAD + 12.0) + 2.0).ceil().max(170.0);
    let h = rows.iter().map(height).sum::<f32>() + 2.0 * PAD;
    let win = (((w + 2.0 * SHADOW) * scale) as i32, ((h + 2.3 * SHADOW) * scale) as i32);
    unsafe {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut mi);
        let (pw, ph, edge) = ((w * scale) as i32, (h * scale) as i32, (SHADOW * scale) as i32);
        let x = at.x.min(mi.rcMonitor.right - pw - 4).max(mi.rcMonitor.left + 4) - edge;
        let y = at.y.min(mi.rcMonitor.bottom - ph - 4).max(mi.rcMonitor.top + 4) - edge;
        let me: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(menu_proc),
            hInstance: me,
            hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
            lpszClassName: w!("MacFinderMenu"),
            ..Default::default()
        });
        let style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd =
            CreateWindowExW(style, w!("MacFinderMenu"), None, WS_POPUP, x, y, 1, 1, None, None, Some(me), None).ok()?;
        let chosen = track(gfx, scale, dark, hwnd, (x, y), win, (w, h), rows);
        let _ = DestroyWindow(hwnd);
        match &rows[chosen?] {
            Row::Cmd { act, .. } => Some(*act),
            Row::Sep => None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn track<T>(
    gfx: &Gfx,
    scale: f32,
    dark: bool,
    hwnd: HWND,
    pos: (i32, i32),
    win: (i32, i32),
    (w, h): (f32, f32),
    rows: &[Row<T>],
) -> Option<usize> {
    let screen = Surface::from_screen(pos.0, pos.1, win.0, win.1).ok()?;
    let geo = backdrop::Panel {
        win,
        x: SHADOW * scale,
        y: SHADOW * scale,
        w: w * scale,
        h: h * scale,
        radius: 8.0 * scale,
        scale,
    };
    let back = backdrop::panel(&geo, &screen, 0, 0, dark);
    let surface = Surface::new(win.0, win.1).ok()?;
    let show = |hot| {
        let _ = draw(gfx, &surface, scale, &back, w, rows, hot, dark);
        let _ = surface.present(hwnd, pos.0, pos.1);
    };
    show(None);
    let mut hot: Option<usize> = None;
    let row_at = |p: POINT| {
        let (x, y) = ((p.x - pos.0) as f32 / scale - SHADOW, (p.y - pos.1) as f32 / scale - SHADOW);
        if x < 0.0 || y < 0.0 || x >= w || y >= h {
            return None;
        }
        let mut top = PAD;
        Some(rows.iter().position(|r| {
            let hit = y >= top && y < top + height(r);
            top += height(r);
            hit
        }))
    };
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetCapture(hwnd);
        let front = GetForegroundWindow();
        let mut m = MSG::default();
        let mut chosen = None;
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let mut at = POINT { x: m.lParam.0 as i16 as i32, y: (m.lParam.0 >> 16) as i16 as i32 };
            if (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&m.message) {
                let _ = ClientToScreen(m.hwnd, &mut at);
            }
            match m.message {
                WM_MOUSEMOVE => {
                    let now = row_at(at).flatten().filter(|i| usable(&rows[*i]));
                    if now != hot {
                        hot = now;
                        show(hot);
                    }
                }
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN if row_at(at).is_none() => break,
                WM_LBUTTONUP | WM_RBUTTONUP => {
                    if let Some(i) = hot.filter(|i| row_at(at) == Some(Some(*i))) {
                        chosen = Some(i);
                        break;
                    }
                }
                WM_KEYDOWN | WM_SYSKEYDOWN => match VIRTUAL_KEY(m.wParam.0 as u16) {
                    VK_ESCAPE => break,
                    VK_RETURN => {
                        chosen = hot;
                        break;
                    }
                    k @ (VK_UP | VK_DOWN) => {
                        let n = rows.len();
                        let from = hot.unwrap_or(if k == VK_DOWN { n - 1 } else { 0 });
                        hot = (1..=n)
                            .map(|d| if k == VK_DOWN { (from + d) % n } else { (from + n - d) % n })
                            .find(|i| usable(&rows[*i]));
                        show(hot);
                    }
                    _ => {}
                },
                WM_CHAR | WM_KEYUP | WM_SYSCHAR | WM_SYSKEYUP => {}
                WM_QUIT => {
                    PostQuitMessage(0);
                    break;
                }
                _ => {
                    DispatchMessageW(&m);
                }
            }
            // Another window took over, for example through Alt+Tab.
            if GetCapture() != hwnd || GetForegroundWindow() != front {
                break;
            }
        }
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
        chosen
    }
}
