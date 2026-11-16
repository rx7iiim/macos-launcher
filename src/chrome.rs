//! The parts that all our Mac windows share: the frame, the three lights and coming to the front.

use crate::gfx::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Light {
    Close,
    Minimize,
    Zoom,
}

/// The light at a point, in DIPs.
pub fn light_at(x: f32, y: f32) -> Option<Light> {
    let near = |i: usize| (x - 22.0 - 20.0 * i as f32).hypot(y - 26.0) < 9.0;
    [Light::Close, Light::Minimize, Light::Zoom].into_iter().enumerate().find(|l| near(l.0)).map(|l| l.1)
}

pub fn draw_lights(p: &Painter, active: bool, near: bool, down: Option<Light>, grey: Color) -> Result<()> {
    for (i, (c, light)) in [
        (rgba(1.0, 0.373, 0.341, 1.0), Light::Close),
        (rgba(0.996, 0.737, 0.180, 1.0), Light::Minimize),
        (rgba(0.157, 0.784, 0.251, 1.0), Light::Zoom),
    ]
    .into_iter()
    .enumerate()
    {
        let (x, y) = (22.0 + 20.0 * i as f32, 26.0);
        p.dot(x, y, 6.0, if active || near { c } else { grey });
        if down == Some(light) {
            p.dot(x, y, 6.0, rgba(0.0, 0.0, 0.0, 0.25));
        }
        if !near {
            continue;
        }
        let ink = rgba(0.0, 0.0, 0.0, 0.55);
        match light {
            Light::Close => {
                p.line(v(x - 2.4, y - 2.4), v(x + 2.4, y + 2.4), 1.2, ink);
                p.line(v(x - 2.4, y + 2.4), v(x + 2.4, y - 2.4), 1.2, ink);
            }
            Light::Minimize => p.line(v(x - 3.0, y), v(x + 3.0, y), 1.2, ink),
            Light::Zoom => {
                for s in [-1.0f32, 1.0] {
                    let t = [
                        Op::Move(v(x + 3.0 * s, y + 3.0 * s)),
                        Op::Line(v(x + 3.0 * s, y - 1.2 * s)),
                        Op::Line(v(x - 1.2 * s, y + 3.0 * s)),
                        Op::Close,
                    ];
                    p.path(&t, ink, None)?;
                }
            }
        }
    }
    Ok(())
}

/// Must run while no window state is held.
pub fn press(h: HWND, l: Light) {
    unsafe {
        match l {
            Light::Close => drop(PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0))),
            Light::Minimize => drop(ShowWindow(h, SW_MINIMIZE)),
            Light::Zoom => drop(ShowWindow(h, if IsZoomed(h).as_bool() { SW_RESTORE } else { SW_MAXIMIZE })),
        }
    }
}

/// Answers WM_NCCALCSIZE: the whole window is ours to draw; only a maximized one is kept on the screen.
///
/// # Safety
/// `lp` must be that of the message, with a `wp` that is not zero.
pub unsafe fn fill_frame(h: HWND, lp: LPARAM) {
    unsafe {
        if IsZoomed(h).as_bool() {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
            (*(lp.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0] = mi.rcWork;
        }
    }
}

/// Answers WM_NCHITTEST. `title` says whether a point of the window, in pixels, drags it.
pub fn hit_test(h: HWND, x: i32, y: i32, title: impl Fn(i32, i32) -> bool) -> LRESULT {
    let mut r = RECT::default();
    let (e, zoomed) = unsafe {
        let _ = GetWindowRect(h, &mut r);
        (6 * GetDpiForWindow(h) as i32 / 96, IsZoomed(h).as_bool())
    };
    if !zoomed {
        let col = if x < r.left + e { 0 } else if x >= r.right - e { 2 } else { 1 };
        let row = if y < r.top + e { 0 } else if y >= r.bottom - e { 2 } else { 1 };
        let edges = [
            [HTTOPLEFT, HTTOP, HTTOPRIGHT],
            [HTLEFT, HTCLIENT, HTRIGHT],
            [HTBOTTOMLEFT, HTBOTTOM, HTBOTTOMRIGHT],
        ];
        if edges[row][col] != HTCLIENT {
            return LRESULT(edges[row][col] as isize);
        }
    }
    LRESULT(if title(x - r.left, y - r.top) { HTCAPTION } else { HTCLIENT } as isize)
}

/// Round corners, and a hair of frame that keeps the window's shadow.
pub fn dress(h: HWND) {
    let round = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), 4);
        let _ = DwmExtendFrameIntoClientArea(h, &MARGINS { cyTopHeight: 1, ..Default::default() });
    }
}

/// Puts a window of this size (in DIPs) in the middle of the screen with the pointer.
pub fn centre(h: HWND, w: f32, height: f32, offset: f32) {
    unsafe {
        let scale = GetDpiForWindow(h).max(96) as f32 / 96.0;
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let a = mi.rcWork;
        let (sw, sh) = (a.right - a.left, a.bottom - a.top);
        let (ww, wh) = (((w * scale) as i32).min(sw), ((height * scale) as i32).min(sh));
        let off = (offset * scale) as i32;
        let (x, y) = (a.left + (sw - ww) / 2 + off, a.top + (sh - wh) / 2 + off);
        let _ = SetWindowPos(h, None, x, y, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
}

/// Brings a window to the front even though another program is active: the user just asked for it.
pub fn come_forward(h: HWND) {
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let front = GetForegroundWindow();
        if front == h || SetForegroundWindow(h).as_bool() && GetForegroundWindow() == h {
            return;
        }
        let (me, other) = (GetCurrentThreadId(), GetWindowThreadProcessId(front, None));
        if other != 0 && AttachThreadInput(me, other, true).as_bool() {
            let _ = SetForegroundWindow(h);
            let _ = AttachThreadInput(me, other, false);
        }
    }
}
