//! Red, yellow and green window buttons, laid over the minimize, maximize and close
//! buttons of every app. Nothing is changed inside the apps, so quitting removes them.
//!
//! This runs on its own thread: it asks other programs questions, and a frozen one
//! must not hold up the menu bar or the Dock.

use crate::gfx::*;
use crate::sys;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::thread::JoinHandle;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const DIAMETER: f32 = 12.0;
const STEP: f32 = 20.0;
/// From the right edge of the window to the centre of the last light.
const INSET: f32 = 20.0;
const CORNER: f32 = 8.0;

const SYNC: usize = 1;
const TICK: usize = 2;
/// Reads the colours again once a title bar has faded to its new state.
const SETTLE: usize = 3;
/// Seconds to keep asking a window that shows no buttons.
const TRIES: u32 = 10;
const CLASS: PCWSTR = w!("MacWindowButtons");

static THREAD: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);
thread_local!(static LIGHTS: RefCell<Option<Lights>> = const { RefCell::new(None) });

#[derive(Clone, Copy, Debug, PartialEq)]
enum Button {
    Close,
    Minimize,
    Zoom,
}

/// Where an app keeps its own buttons, in pixels from the top right corner of the window.
#[derive(Clone, Debug, PartialEq)]
struct Spot {
    w: i32,
    h: i32,
    buttons: Vec<Button>,
}

struct Light {
    hwnd: HWND,
    frame: RECT,
    zoomed: bool,
    scale: f32,
    /// `None` when the window has no buttons, or does not answer.
    spot: Option<Spot>,
    /// How many more times to ask, once a second.
    tries: u32,
    /// Set when the window changed size and must be asked again.
    stale: bool,
    /// Title bar colours beside the buttons, one per row.
    column: Vec<u32>,
    active: bool,
    hover: bool,
    pressed: Option<Button>,
    shown: bool,
}

struct Lights {
    gfx: Gfx,
    control: HWND,
    all: HashMap<isize, Light>,
}

fn frame_of(h: HWND) -> RECT {
    let mut r = RECT::default();
    let size = size_of::<RECT>() as u32;
    unsafe {
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut r).cast(), size).is_err() {
            let _ = GetWindowRect(h, &mut r);
        }
    }
    r
}

fn scale_of(h: HWND) -> f32 {
    let (mut x, mut y) = (96, 96);
    unsafe {
        let _ = GetDpiForMonitor(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    x.max(96) as f32 / 96.0
}

fn pack_point(x: i32, y: i32) -> LPARAM {
    LPARAM(((y as u16 as u32) << 16 | x as u16 as u32) as i32 as isize)
}

/// Asks a window which of its parts is at a point of the screen.
fn hit(h: HWND, x: i32, y: i32) -> Option<u32> {
    let mut r = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            h,
            WM_NCHITTEST,
            WPARAM(0),
            pack_point(x, y),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            60,
            Some(&mut r),
        )
    };
    (ok.0 != 0).then_some(r as u32)
}

fn button_of(code: u32) -> Option<Button> {
    match code {
        HTCLOSE => Some(Button::Close),
        HTMINBUTTON => Some(Button::Minimize),
        HTMAXBUTTON => Some(Button::Zoom),
        _ => None,
    }
}

/// Finds the native buttons by walking left from the top right corner.
fn probe(frame: RECT, scale: f32, ask: impl Fn(i32, i32) -> Option<u32>) -> Option<Spot> {
    let px = |v: f32| (v * scale).round() as i32;
    let y = frame.top + px(12.0);
    let step = px(3.0).max(1);
    let (mut left, mut close) = (None, None);
    let mut buttons = Vec::new();
    let mut x = frame.right - 2;
    let end = (frame.right - px(260.0)).max(frame.left);
    while x > end {
        match button_of(ask(x, y)?) {
            Some(b) => {
                if !buttons.contains(&b) {
                    buttons.push(b);
                }
                if b == Button::Close {
                    close = Some(x);
                }
                left = Some(x);
            }
            // Past the buttons, or no button near the corner at all.
            None if left.is_some_and(|l| l - x > px(8.0)) => break,
            None if left.is_none() && frame.right - x > px(30.0) => return None,
            None => {}
        }
        x -= step;
    }
    let (mut left, close) = (left?, close?);
    while left - 1 > end && button_of(ask(left - 1, y)?).is_some() {
        left -= 1;
    }
    let mut bottom = y;
    while bottom < frame.top + px(60.0) && ask(close, bottom + 1)? == HTCLOSE {
        bottom += 1;
    }
    let order = [Button::Close, Button::Minimize, Button::Zoom];
    let buttons = order.into_iter().filter(|b| buttons.contains(b)).collect();
    Some(Spot { w: frame.right - left, h: bottom + 1 - frame.top, buttons })
}

/// Standard windows answer with narrower buttons than Windows draws. Where plain title bar
/// follows the buttons, takes the drawn size instead. `drawn` is in screen pixels.
fn widen(spot: &mut Spot, frame: RECT, drawn: RECT, scale: f32, beside: Option<u32>) {
    let px = |v: f32| (v * scale).round() as i32;
    let (w, h) = (frame.right - drawn.left, drawn.bottom - frame.top);
    let sound = drawn.right > drawn.left && (frame.right - drawn.right).abs() <= px(12.0);
    if beside == Some(HTCAPTION) && sound && w <= px(260.0) && h <= px(60.0) {
        spot.w = spot.w.max(w);
        spot.h = spot.h.max(h);
    }
}

fn locate(h: HWND, frame: RECT, scale: f32) -> Option<Spot> {
    let mut spot = probe(frame, scale, |x, y| hit(h, x, y))?;
    let (mut b, mut win) = (RECT::default(), RECT::default());
    unsafe {
        let size = size_of::<RECT>() as u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CAPTION_BUTTON_BOUNDS, (&raw mut b).cast(), size);
        let _ = GetWindowRect(h, &mut win);
    }
    let drawn = RECT {
        left: win.left + b.left,
        top: win.top + b.top,
        right: win.left + b.right,
        bottom: win.top + b.bottom,
    };
    let beside = hit(h, frame.right - spot.w - 3, frame.top + (12.0 * scale) as i32);
    widen(&mut spot, frame, drawn, scale, beside);
    Some(spot)
}

/// Replaces stray pixels, such as bits of an icon or title, with the usual colour.
fn clean(column: &mut [u32]) {
    let ch = |p: u32, s: u32| (p >> s & 255) as i32;
    let mut sorted: Vec<u32> = column.to_vec();
    sorted.sort_by_key(|p| ch(*p, 16) + ch(*p, 8) + ch(*p, 0));
    let Some(usual) = sorted.get(sorted.len() / 2).copied() else { return };
    for p in column {
        if [0, 8, 16].iter().any(|s| (ch(*p, *s) - ch(usual, *s)).abs() > 20) {
            *p = usual;
        }
        *p |= 0xff00_0000;
    }
}

/// The title bar behind the lights. Leaves the window's border and round corner alone.
fn cover(column: &[u32], w: i32, corner: f32, border: f32) -> Vec<u32> {
    let mut px = Vec::with_capacity(column.len() * w as usize);
    for (y, c) in column.iter().enumerate() {
        for x in 0..w {
            let cut = if corner > 0.0 {
                let (dx, dy) = (x as f32 + 0.5 - (w as f32 - corner), corner - (y as f32 + 0.5));
                let d = if dx > 0.0 && dy > 0.0 { dx.hypot(dy) - corner } else { dx.max(dy) - corner };
                (0.5 - border - d).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let q = |s: u32| ((c >> s & 255) as f32 * cut).round() as u32;
            px.push(((cut * 255.0).round() as u32) << 24 | q(16) << 16 | q(8) << 8 | q(0));
        }
    }
    px
}

fn centre(index: usize, count: usize, width: f32) -> f32 {
    width - INSET.min(width / 2.0) - (count - 1 - index) as f32 * STEP
}

fn button_at(buttons: &[Button], width: f32, x: f32) -> Option<Button> {
    let near = |i: &usize| (x - centre(*i, buttons.len(), width)).abs() < STEP / 2.0;
    (0..buttons.len()).find(near).map(|i| buttons[i])
}

impl Light {
    fn new() -> Result<Self> {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?
        };
        Ok(Self {
            hwnd,
            frame: RECT::default(),
            zoomed: false,
            scale: 1.0,
            spot: None,
            tries: TRIES,
            stale: true,
            column: Vec::new(),
            active: false,
            hover: false,
            pressed: None,
            shown: false,
        })
    }

    fn origin(&self) -> (i32, i32) {
        (self.frame.right - self.spot.as_ref().map_or(0, |s| s.w), self.frame.top)
    }

    /// Reads the title bar colours just left of the buttons. Returns whether they changed.
    fn sample(&mut self, target: HWND) -> bool {
        let Some(spot) = &self.spot else { return false };
        let (left, y) = (self.frame.right - spot.w, self.frame.top);
        // Something else may be in front there; then keep the last colours. While the
        // app's own buttons still show, their edges have the title bar colour too.
        let mut spots = vec![left - 3];
        if !self.shown {
            spots.extend([left + 4, self.frame.right - (6.0 * self.scale) as i32]);
        }
        let seen = |x: &i32| unsafe {
            GetAncestor(WindowFromPoint(POINT { x: *x, y: y + spot.h / 2 }), GA_ROOT) == target
        };
        let Some(x) = spots.into_iter().find(seen) else { return false };
        let Ok(s) = Surface::from_screen(x, y, 1, spot.h) else { return false };
        let mut column = s.pixels().to_vec();
        clean(&mut column);
        let changed = column != self.column;
        self.column = column;
        changed
    }

    fn draw(&self, gfx: &Gfx) -> Result<()> {
        let Some(spot) = &self.spot else { return Ok(()) };
        if self.column.len() != spot.h as usize {
            return Ok(());
        }
        let corner = if self.zoomed { 0.0 } else { CORNER * self.scale };
        let px = cover(&self.column, spot.w, corner, self.scale.ceil());
        let mid = self.column[self.column.len() / 2];
        let dark = (mid >> 16 & 255) * 2 + (mid >> 8 & 255) * 7 + (mid & 255) < 1280;
        let surface = Surface::new(spot.w, spot.h)?;
        let (w, cy) = (spot.w as f32 / self.scale, spot.h as f32 / self.scale / 2.0);
        gfx.paint(&surface, self.scale, &px, |p| {
            for (i, b) in spot.buttons.iter().enumerate() {
                let cx = centre(i, spot.buttons.len(), w);
                let grey = if dark { rgba(0.36, 0.36, 0.37, 1.0) } else { rgba(0.81, 0.81, 0.83, 1.0) };
                let mut fill = match b {
                    _ if !self.active && !self.hover => grey,
                    Button::Close => rgba(1.0, 0.373, 0.341, 1.0),
                    Button::Minimize => rgba(0.996, 0.737, 0.18, 1.0),
                    Button::Zoom => rgba(0.157, 0.784, 0.251, 1.0),
                };
                if self.pressed == Some(*b) {
                    fill = rgba(fill.r * 0.72, fill.g * 0.72, fill.b * 0.72, 1.0);
                }
                let r = DIAMETER / 2.0;
                p.dot(cx, cy, r, fill);
                p.ring(cx, cy, r - 0.25, 0.5, rgba(0.0, 0.0, 0.0, 0.16));
                if self.hover {
                    glyph(p, *b, cx, cy, self.zoomed)?;
                }
            }
            Ok(())
        })?;
        let (x, y) = self.origin();
        surface.present(self.hwnd, x, y)
    }

    fn show(&mut self, on: bool) {
        if self.shown != on {
            self.shown = on;
            let _ = unsafe { ShowWindow(self.hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
        }
    }

    /// Keeps the lights directly above their window, and below whatever covers it.
    fn stack(&self, target: HWND) {
        unsafe {
            let topmost = |h| GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
            let above = GetWindow(target, GW_HWNDPREV).unwrap_or_default();
            if above == self.hwnd {
                return;
            }
            let put = |after| {
                let _ = SetWindowPos(self.hwnd, Some(after), 0, 0, 0, 0, KEEP);
            };
            match topmost(target) {
                true if above.is_invalid() => put(HWND_TOPMOST),
                // The window is the first ordinary one. HWND_TOP is refused while another
                // program is active; stepping down from topmost ends in the same place.
                false if above.is_invalid() || topmost(above) => {
                    put(HWND_TOPMOST);
                    put(HWND_NOTOPMOST);
                }
                _ => put(above),
            }
        }
    }

    fn follow(&mut self) {
        let (x, y) = self.origin();
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        let _ = unsafe { SetWindowPos(self.hwnd, None, x, y, 0, 0, flags) };
    }
}

const KEEP: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0);

fn glyph(p: &Painter, b: Button, x: f32, y: f32, zoomed: bool) -> Result<()> {
    let ink = rgba(0.0, 0.0, 0.0, 0.55);
    match b {
        Button::Close => {
            p.line(v(x - 2.4, y - 2.4), v(x + 2.4, y + 2.4), 1.2, ink);
            p.line(v(x - 2.4, y + 2.4), v(x + 2.4, y - 2.4), 1.2, ink);
        }
        Button::Minimize => p.line(v(x - 3.0, y), v(x + 3.0, y), 1.3, ink),
        Button::Zoom => {
            // Two triangles, pointing out to grow and in to shrink back.
            for k in [1.0f32, -1.0] {
                let (corner, leg) = if zoomed { (0.5 * k, 3.4 * k) } else { (3.0 * k, -3.9 * k) };
                p.path(
                    &[
                        Op::Move(v(x + corner, y - corner)),
                        Op::Line(v(x + corner + leg, y - corner)),
                        Op::Line(v(x + corner, y - corner - leg)),
                        Op::Close,
                    ],
                    ink,
                    None,
                )?;
            }
        }
    }
    Ok(())
}

impl Lights {
    /// Matches the lights to the windows that are open now. `full` also reads colours
    /// again and asks windows that did not answer before.
    fn sync(&mut self, full: bool) {
        let front = unsafe { GetForegroundWindow() };
        let windows: Vec<HWND> = sys::app_windows()
            .into_iter()
            .map(|w| w.0)
            .filter(|h| unsafe { !IsIconic(*h).as_bool() } && !sys::is_ours(*h))
            .collect();
        self.all.retain(|t, l| {
            let keep = windows.iter().any(|h| h.0 as isize == *t);
            if !keep {
                let _ = unsafe { DestroyWindow(l.hwnd) };
            }
            keep
        });
        for h in windows {
            let id = h.0 as isize;
            if !self.all.contains_key(&id) {
                let Ok(l) = Light::new() else { continue };
                self.all.insert(id, l);
            }
            let Some(l) = self.all.get_mut(&id) else { continue };
            let (frame, zoomed, scale) = (frame_of(h), unsafe { IsZoomed(h) }.as_bool(), scale_of(h));
            let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
            let mut redraw = zoomed != l.zoomed || scale != l.scale;
            if size(frame) != size(l.frame) || redraw {
                (l.stale, l.tries) = (true, TRIES);
            }
            (l.frame, l.zoomed, l.scale) = (frame, zoomed, scale);
            // An app that is still starting may not answer yet, so ask again for a while.
            let again = full && l.spot.is_none() && l.tries > 0;
            let mut read = full || !l.shown;
            if l.stale || again {
                l.stale = false;
                l.tries -= u32::from(again);
                read = true;
                let spot = locate(h, frame, scale);
                redraw |= spot != l.spot;
                l.spot = spot;
            }
            if l.spot.is_none() {
                l.show(false);
                continue;
            }
            if read {
                redraw |= l.sample(h);
            }
            let active = h == front;
            redraw |= active != l.active || !l.shown;
            l.active = active;
            let ready = l.spot.as_ref().is_some_and(|s| s.h as usize == l.column.len());
            if redraw && ready {
                let _ = l.draw(&self.gfx);
            }
            l.follow();
            l.show(ready);
            l.stack(h);
        }
    }

    fn sync_soon(&self, ms: u32) {
        unsafe { SetTimer(Some(self.control), SYNC, ms, None) };
    }

    fn event(&mut self, event: u32, h: HWND) {
        if event != EVENT_OBJECT_LOCATIONCHANGE {
            // Menus, tooltips and the parts inside a window come and go all the time.
            let known = self.all.contains_key(&(h.0 as isize));
            let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32;
            if !known && (style & WS_CHILD.0 != 0 || style & WS_CAPTION.0 != WS_CAPTION.0) {
                return;
            }
            if event == EVENT_SYSTEM_FOREGROUND {
                unsafe { SetTimer(Some(self.control), SETTLE, 250, None) };
            }
            if let Some(l) = self.all.get(&(h.0 as isize)) {
                l.stack(h);
            }
            return self.sync_soon(15);
        }
        // Follow a moving window at once and look closer when it rests.
        if let Some(l) = self.all.get_mut(&(h.0 as isize)) {
            let frame = frame_of(h);
            if frame != l.frame {
                let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
                if size(frame) != size(l.frame) {
                    (l.stale, l.tries) = (true, TRIES);
                }
                l.frame = frame;
                l.follow();
                self.sync_soon(90);
            }
        }
    }

    fn find(&mut self, overlay: HWND) -> Option<(HWND, &mut Light)> {
        self.all.iter_mut().find(|(_, l)| l.hwnd == overlay).map(|(t, l)| (HWND(*t as *mut _), l))
    }

    fn mouse(&mut self, overlay: HWND, msg: u32, x: i32, y: i32) {
        let Some((target, l)) = self.find(overlay) else { return };
        let Some(spot) = l.spot.clone() else { return };
        let width = spot.w as f32 / l.scale;
        let at = button_at(&spot.buttons, width, x as f32 / l.scale);
        let before = (l.hover, l.pressed);
        let mut chosen = None;
        match msg {
            WM_MOUSEMOVE => {
                if !l.hover {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: overlay,
                        dwHoverTime: 0,
                    };
                    let _ = unsafe { TrackMouseEvent(&mut t) };
                }
                l.hover = at.is_some() || (l.hover && x as f32 / l.scale > centre(0, spot.buttons.len(), width));
            }
            WM_MOUSELEAVE => (l.hover, l.pressed) = (false, None),
            WM_LBUTTONDOWN => {
                l.pressed = at;
                if at.is_none() {
                    // The empty part still works as title bar, to raise or drag the window.
                    let (left, top) = l.origin();
                    let _ = unsafe {
                        PostMessageW(
                            Some(target),
                            WM_NCLBUTTONDOWN,
                            WPARAM(HTCAPTION as usize),
                            pack_point(left + x, top + y),
                        )
                    };
                }
            }
            WM_LBUTTONUP => chosen = l.pressed.take().filter(|b| Some(*b) == at),
            _ => {}
        }
        let (zoomed, redraw) = (l.zoomed, before != (l.hover, l.pressed));
        if redraw && let Some(l) = self.all.get(&(target.0 as isize)) {
            let _ = l.draw(&self.gfx);
        }
        // A window waiting on its own dialog cannot be closed, as with the real buttons.
        if let Some(b) = chosen
            && unsafe { IsWindowEnabled(target) }.as_bool()
        {
            // Windows drops WM_SYSCOMMAND from another program without an error, so ask directly.
            let _ = unsafe {
                match b {
                    Button::Close => PostMessageW(Some(target), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok(),
                    Button::Minimize => ShowWindowAsync(target, SW_MINIMIZE).as_bool(),
                    Button::Zoom if zoomed => ShowWindowAsync(target, SW_RESTORE).as_bool(),
                    Button::Zoom => ShowWindowAsync(target, SW_MAXIMIZE).as_bool(),
                }
            };
        }
    }
}

fn with_lights<R>(f: impl FnOnce(&mut Lights) -> R) -> Option<R> {
    LIGHTS.with(|l| l.try_borrow_mut().ok()?.as_mut().map(f))
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, h: HWND, object: i32, child: i32, _: u32, _: u32) {
    if object == OBJID_WINDOW.0 && child == 0 && !h.is_invalid() {
        with_lights(|l| l.event(event, h));
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let (x, y) = crate::point(lp);
            with_lights(|l| l.mouse(h, msg, x, y));
        }
        WM_TIMER => {
            with_lights(|l| {
                if wp.0 != TICK {
                    let _ = unsafe { KillTimer(Some(l.control), wp.0) };
                }
                l.sync(wp.0 != SYNC);
            });
        }
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    LRESULT(0)
}

fn run() -> Result<()> {
    unsafe {
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: me,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        });
        let control = Light::new()?.hwnd;
        LIGHTS.with(|l| -> Result<()> {
            *l.borrow_mut() = Some(Lights { gfx: Gfx::new()?, control, all: HashMap::new() });
            Ok(())
        })?;
        let hooks: Vec<_> = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_REORDER),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ]
        .into_iter()
        .map(|(a, b)| {
            SetWinEventHook(a, b, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
        })
        .collect();
        SetTimer(Some(control), SYNC, 10, None);
        SetTimer(Some(control), TICK, 1000, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        for h in hooks {
            let _ = UnhookWinEvent(h);
        }
        // As in `main`: release Direct2D before the thread is torn down.
        if let Some(l) = LIGHTS.with(|l| l.take()) {
            for h in l.all.values().map(|l| l.hwnd).chain([control]) {
                let _ = DestroyWindow(h);
            }
        }
    }
    Ok(())
}

pub fn start() {
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _ = tx.send(unsafe { GetCurrentThreadId() });
        let _ = run();
    });
    if let Ok(id) = rx.recv() {
        *THREAD.lock().unwrap() = Some((id, thread));
    }
}

pub fn stop() {
    if let Some((id, thread)) = THREAD.lock().unwrap().take() {
        // Fails only while the thread has no message queue yet, so try again shortly.
        while !thread.is_finished()
            && unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_err()
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let _ = thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: RECT = RECT { left: 0, top: 0, right: 1000, bottom: 600 };

    /// A window whose buttons are 46 wide and 30 high.
    fn native(x: i32, y: i32) -> Option<u32> {
        Some(match 1000 - x {
            _ if y >= 30 => 1,
            1..=46 => HTCLOSE,
            47..=92 => HTMAXBUTTON,
            93..=138 => HTMINBUTTON,
            _ => HTCAPTION,
        })
    }

    #[test]
    fn native_buttons_are_found_exactly() {
        let s = probe(FRAME, 1.0, native).unwrap();
        assert_eq!((s.w, s.h), (138, 30));
        assert_eq!(s.buttons, [Button::Close, Button::Minimize, Button::Zoom]);
    }

    #[test]
    fn drawn_size_is_used_only_beside_plain_title_bar() {
        let drawn = RECT { left: 862, top: 0, right: 999, bottom: 31 };
        let narrow = Spot { w: 105, h: 29, buttons: vec![Button::Close] };
        let after = |beside, drawn| {
            let mut s = narrow.clone();
            widen(&mut s, FRAME, drawn, 1.0, beside);
            (s.w, s.h)
        };
        assert_eq!(after(Some(HTCAPTION), drawn), (138, 31));
        // An app's own control sits there.
        assert_eq!(after(Some(HTCLIENT), drawn), (105, 29));
        assert_eq!(after(Some(HTCAPTION), RECT::default()), (105, 29));
    }

    #[test]
    fn windows_without_buttons_or_answers_are_left_alone() {
        assert_eq!(probe(FRAME, 1.0, |_, _| Some(1)), None);
        assert_eq!(probe(FRAME, 1.0, |_, _| None), None);
    }

    #[test]
    fn a_dialog_gets_only_its_close_button() {
        let s = probe(FRAME, 1.0, |x, y| native(x, y).filter(|c| *c == HTCLOSE).or(Some(HTCAPTION))).unwrap();
        assert_eq!((s.w, s.buttons), (46, vec![Button::Close]));
    }

    #[test]
    fn each_light_answers_at_its_centre() {
        let all = [Button::Close, Button::Minimize, Button::Zoom];
        for (i, b) in all.iter().enumerate() {
            assert_eq!(button_at(&all, 138.0, centre(i, 3, 138.0)), Some(*b));
        }
        assert_eq!(button_at(&all, 138.0, 10.0), None);
        assert_eq!(button_at(&[Button::Close], 30.0, 15.0), Some(Button::Close));
    }

    #[test]
    fn stray_pixels_take_the_title_bar_colour() {
        let mut c = vec![0x0020_2020; 9];
        c[4] = 0x00ff_ffff;
        clean(&mut c);
        assert!(c.iter().all(|p| *p == 0xff20_2020));
    }

    #[test]
    fn the_round_corner_stays_clear() {
        let px = cover(&[0xffff_ffff; 30], 40, 8.0, 1.0);
        assert_eq!(px[39] >> 24, 0);
        assert_eq!(px[15 * 40 + 20] >> 24, 255);
        assert_eq!(cover(&[0xffff_ffff; 30], 40, 0.0, 1.0)[39] >> 24, 255);
    }
}
