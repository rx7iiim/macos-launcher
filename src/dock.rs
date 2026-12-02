//! The Dock: pinned and running apps along the bottom edge, growing under the pointer.
//! It floats over the windows and takes no space from them.

use crate::art::{self, Art};
use crate::gfx::*;
use crate::menus::Item as Row;
use crate::sys::{self, Action};
use crate::{appbar_data, backdrop, strip, with};
use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::time::{Instant, SystemTime};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const ICON: f32 = 48.0;
/// How much the icon under the pointer grows.
const GROW: f32 = 1.67;
/// Distance over which its neighbours grow too.
const REACH: f32 = 150.0;
/// Cell width relative to the icon.
const CELL: f32 = 1.12;
const SEP: f32 = 15.0;
const PAD: f32 = 8.0;
const PANEL_H: f32 = 66.0;
const BELOW: f32 = 9.0;
const MARGIN: f32 = 4.0;
const LABEL: f32 = 44.0;
/// Room on each side for the icons to spread into.
const SIDE: f32 = 130.0;
const WIN_H: f32 = MARGIN + BELOW + ICON * GROW + LABEL;
const BOUNCE: f32 = 0.62;

const TICK: usize = 1;
const FRAME: usize = 2;
pub const MSG_REFRESH: u32 = WM_APP + 20;
const MSG_LAYOUT: u32 = WM_APP + 21;
const MSG_APPBAR: u32 = WM_APP + 1;

pub static HWND_DOCK: AtomicIsize = AtomicIsize::new(0);
thread_local!(static DOCK: RefCell<Option<Dock>> = const { RefCell::new(None) });

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Finder,
    Apps,
    App,
    Trash,
}

struct Item {
    kind: Kind,
    key: String,
    name: String,
    /// What to open when nothing is running.
    launch: String,
    pinned: bool,
    /// At rest size and at full size.
    icons: [Option<sys::Icon>; 2],
    /// Drawn by us instead of using the app's picture.
    art: Option<Art>,
    /// The user's picture of a Trash that holds something.
    full: [Option<sys::Icon>; 2],
    /// The picture comes from the user's `icons` folder and is shown as it is.
    custom: bool,
    /// The app's picture fills its square and needs no tile.
    square: bool,
    windows: Vec<isize>,
    bounce: Option<Instant>,
}

struct Dock {
    gfx: Gfx,
    hwnd: HWND,
    scale: f32,
    /// The part of the screen it stands on.
    ground: RECT,
    pos: (i32, i32),
    surface: Surface,
    clear: Vec<u32>,
    glass: Vec<u32>,
    glass_width: i32,
    wallpaper: Option<SystemTime>,
    dark: bool,
    items: Vec<Item>,
    icon: f32,
    /// Pointer position in DIPs, kept while the icons shrink back.
    cursor: f32,
    inside: bool,
    grown: f32,
    pressed: Option<usize>,
    last: Instant,
    animating: bool,
    ticks: u32,
    /// How often the work area had to be set since the last layout change.
    claims: u32,
    /// For how many more ticks to look after maximized windows once it was set.
    settling: u32,
}

/// Rest width of a cell: `true` for an icon, `false` for the divider.
fn rest(is_icon: bool, icon: f32) -> f32 {
    if is_icon { icon * CELL } else { SEP }
}

/// Lays cells out from `left`, magnified around `cursor` by `grown` (0..=1).
/// Returns each cell's x, width and icon size. The spot under the pointer stays put.
fn spread(cells: &[bool], left: f32, icon: f32, cursor: f32, grown: f32) -> Vec<(f32, f32, f32)> {
    let total: f32 = cells.iter().map(|c| rest(*c, icon)).sum();
    let cursor = cursor.clamp(left, left + total);
    let (mut x, mut grown_x, mut anchor) = (left, 0.0, None);
    let mut out = Vec::with_capacity(cells.len());
    for c in cells {
        let w = rest(*c, icon);
        let d = ((x + w / 2.0 - cursor).abs() / REACH).min(1.0);
        let k = (d * std::f32::consts::FRAC_PI_2).cos().powi(2) * grown;
        let size = icon * (1.0 + (GROW - 1.0) * k);
        let gw = if *c { size * CELL } else { w };
        if anchor.is_none() && cursor <= x + w {
            anchor = Some(grown_x + gw * (cursor - x) / w);
        }
        out.push((grown_x, gw, size));
        x += w;
        grown_x += gw;
    }
    let shift = cursor - anchor.unwrap_or(grown_x);
    for o in &mut out {
        o.0 += shift;
    }
    out
}

impl Dock {
    fn new(hwnd: HWND) -> Result<Self> {
        let mut d = Self {
            gfx: Gfx::new()?,
            hwnd,
            scale: 1.0,
            ground: RECT::default(),
            pos: (0, 0),
            surface: Surface::new(1, 1)?,
            clear: vec![0],
            glass: vec![0],
            glass_width: 1,
            wallpaper: None,
            dark: sys::dark_mode(),
            items: Vec::new(),
            icon: ICON,
            cursor: 0.0,
            inside: false,
            grown: 0.0,
            pressed: None,
            last: Instant::now(),
            animating: false,
            ticks: 0,
            claims: 0,
            settling: 0,
        };
        d.scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
        let fixed = |kind, name: &str, launch: &str| Item {
            kind,
            key: launch.to_lowercase(),
            name: name.into(),
            launch: launch.into(),
            pinned: true,
            icons: [None, None],
            art: None,
            full: [None, None],
            custom: false,
            square: false,
            windows: Vec::new(),
            bounce: None,
        };
        let explorer = sys::explorer_path();
        sys::check_trash();
        d.items.push(fixed(Kind::Finder, "Finder", &explorer));
        d.items.push(fixed(Kind::Apps, "Apps", ""));
        for (name, target, link) in sys::pinned_apps() {
            if target.to_lowercase().ends_with("\\explorer.exe") || name == "File Explorer" {
                continue;
            }
            let path = if target.is_empty() { link.clone() } else { target };
            let mut i = fixed(Kind::App, &name, &link);
            i.key = path.to_lowercase();
            d.dress(&mut i, &path);
            d.items.push(i);
        }
        for (name, what) in sys::listed_apps() {
            let mut i = fixed(Kind::App, &name, &what);
            if d.items.iter().any(|o| sys::same_app(&i.key, &o.key)) {
                continue;
            }
            d.dress(&mut i, &what);
            d.items.push(i);
        }
        d.items.push(fixed(Kind::Trash, "Trash", sys::TRASH));
        let mut items = std::mem::take(&mut d.items);
        for i in items.iter_mut().filter(|i| i.kind != Kind::App) {
            d.dress(i, "");
        }
        d.items = items;
        d.collect();
        let shown = d.place(true);
        if !hwnd.is_invalid() {
            shown?;
        }
        Ok(d)
    }

    /// Picks an item's look: the user's own picture, then our drawing, then the app's icon.
    fn dress(&self, i: &mut Item, path: &str) {
        i.art = match i.kind {
            Kind::Finder => Some(Art::Finder),
            Kind::Apps => Some(Art::Apps),
            Kind::Trash => Some(Art::Trash),
            Kind::App => art::for_app(&i.key),
        };
        let own = |name: &str| {
            let file = sys::own_picture(name);
            [ICON, ICON * GROW].map(|n| sys::picture(file.as_ref()?, (n * self.scale).round() as u32).ok())
        };
        // Notepad may be labelled "Untitled" or in another language, so its Mac name works too.
        let names = [Some(i.name.clone()), i.art.map(|a| format!("{a:?}"))];
        if let Some(n) = names.into_iter().flatten().find(|n| sys::own_picture(n).is_some()) {
            i.icons = own(&n);
            if i.kind == Kind::Trash {
                i.full = own("Trash full");
            }
            i.custom = i.icons.iter().all(Option::is_some);
        }
        if !i.custom && i.art.is_none() {
            i.icons = self.load(path);
            i.square = i.icons[1].as_ref().is_some_and(|c| art::fills_square(&c.px, c.w, c.h));
        }
    }

    fn load(&self, path: &str) -> [Option<sys::Icon>; 2] {
        [ICON, ICON * GROW].map(|n| sys::icon(path, (n * self.scale).round() as i32).ok())
    }

    /// Matches open windows to items. Returns whether items came or went, and whether anything changed.
    fn collect(&mut self) -> (bool, bool) {
        let state = |d: &Self| d.items.iter().map(|i| (i.key.clone(), i.windows.clone())).collect::<Vec<_>>();
        let before = state(self);
        for i in &mut self.items {
            i.windows.clear();
        }
        for w in sys::dock_windows() {
            if let Some(i) = self.items.iter_mut().find(|i| sys::same_app(&i.key, &w.key)) {
                i.windows.push(w.hwnd);
                continue;
            }
            let mut item = Item {
                kind: Kind::App,
                icons: [None, None],
                art: None,
                full: [None, None],
                custom: false,
                square: false,
                key: w.key,
                name: w.name,
                launch: w.source,
                pinned: false,
                windows: vec![w.hwnd],
                bounce: None,
            };
            let source = item.launch.clone();
            self.dress(&mut item, &source);
            // New apps join before the Trash.
            self.items.insert(self.items.len() - 1, item);
        }
        self.items.retain(|i| i.pinned || !i.windows.is_empty());
        let after = state(self);
        let moved = before.len() != after.len() || before.iter().zip(&after).any(|(a, b)| a.0 != b.0);
        (moved, before != after)
    }

    /// Whether each cell is an icon; the only divider stands before the Trash.
    fn cells(&self) -> Vec<bool> {
        let mut c = vec![true; self.items.len() + 1];
        c[self.items.len() - 1] = false;
        c
    }

    fn cell_of(&self, item: usize) -> usize {
        if item + 1 == self.items.len() { item + 1 } else { item }
    }

    fn layout(&self) -> Vec<(f32, f32, f32)> {
        spread(&self.cells(), SIDE + PAD, self.icon, self.cursor, self.grown)
    }

    /// Unless forced, does nothing when the Dock already fits.
    fn place(&mut self, force: bool) -> Result<()> {
        let before = (self.ground, self.scale);
        unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
            let m = mi.rcMonitor;
            self.scale = GetDpiForWindow(self.hwnd).max(96) as f32 / 96.0;
            let s = self.scale;
            self.ground = strip(self.hwnd, ABE_BOTTOM, m, ((PANEL_H + 2.0 * MARGIN) * s).round() as i32).rc;
            if !force && before == (self.ground, self.scale) {
                return Ok(());
            }
            let screen = (m.right - m.left) as f32 / s;
            // Shrink the icons when there are too many to fit.
            let fit = (screen - 2.0 * SIDE - 2.0 * PAD - SEP) / (self.items.len() as f32 * CELL);
            self.icon = ICON.min(fit).max(16.0);
            let content: f32 = self.cells().iter().map(|c| rest(*c, self.icon)).sum();
            let w = ((content + 2.0 * PAD + 2.0 * SIDE) * s).round() as i32;
            let h = (WIN_H * s).round() as i32;
            self.pos = (m.left + (m.right - m.left - w) / 2, self.ground.bottom - h);
            self.surface = Surface::new(w, h)?;
            self.clear = vec![0; (w * h) as usize];
            self.glass_width = w;
            self.dark = sys::dark_mode();
            self.wallpaper = crate::wallpaper_time();
            self.glass = backdrop::dock(
                (m.right - m.left, m.bottom - m.top),
                (self.pos.0 - m.left, self.pos.1 - m.top, w, h),
                self.dark,
            );
        }
        self.draw()
    }

    fn draw(&self) -> Result<()> {
        let lay = self.layout();
        let (first, last) = (lay[0], lay[lay.len() - 1]);
        let base = WIN_H - MARGIN;
        let panel_h = PANEL_H - ICON + self.icon;
        let panel = Rect::new(first.0 - PAD, base - panel_h, last.0 + last.1 - first.0 + 2.0 * PAD, panel_h);
        let ink = if self.dark { rgba(1.0, 1.0, 1.0, 0.85) } else { rgba(0.0, 0.0, 0.0, 0.75) };
        let hot = self.hot();
        self.gfx.paint(&self.surface, self.scale, &self.clear, |p| {
            p.glass(&self.glass, self.glass_width, panel, 19.0)?;
            let rim = if self.dark { 0.22 } else { 0.45 };
            let line = Rect::new(panel.x + 0.5, panel.y + 0.5, panel.w - 1.0, panel.h - 1.0);
            p.stroke(line, 18.5, 1.0, rgba(1.0, 1.0, 1.0, rim));
            let sep = lay[self.items.len() - 1];
            p.fill(
                Rect::new(sep.0 + sep.1 / 2.0 - 0.5, panel.y + 11.0, 1.0, panel.h - 22.0),
                0.0,
                Color { a: 0.28, ..ink },
            );
            for (n, i) in self.items.iter().enumerate() {
                let (x, w, size) = lay[self.cell_of(n)];
                let hop = i.bounce.map_or(0.0, |t| {
                    (t.elapsed().as_secs_f32() / BOUNCE * std::f32::consts::PI).sin().abs() * 26.0
                });
                let r = Rect::new(x + (w - size) / 2.0, base - BELOW - size - hop, size, size);
                let which = usize::from(size > self.icon + 0.5);
                let full = i.full[which].as_ref().filter(|_| sys::trash_full());
                let picture = &full.or(i.icons[which].as_ref());
                match (picture, i.art) {
                    (Some(c), _) if i.custom => p.image(&c.px, c.w, c.h, r, 1.0)?,
                    (_, Some(a)) => art::draw(p, a, r, sys::trash_full())?,
                    (Some(c), None) => {
                        let style = if i.square { art::Style::Square } else { art::Style::Tile };
                        art::app(p, c, style, r)?
                    }
                    (None, None) => art::white_tile(p, r)?,
                }
                if self.pressed == Some(n) && i.art != Some(Art::Trash) {
                    let (t, radius) = art::tile(r);
                    p.fill(t, radius, rgba(0.0, 0.0, 0.0, 0.35));
                }
                if !i.windows.is_empty() {
                    p.dot(x + w / 2.0, base - 4.6, 1.9, ink);
                }
            }
            if let Some(n) = hot {
                let (x, w, size) = lay[self.cell_of(n)];
                let name = &self.items[n].name;
                let tw = self.gfx.measure(name, 13.0, false).ceil();
                let (lw, lh) = (tw + 22.0, 26.0);
                let cx = (x + w / 2.0).clamp(lw / 2.0, self.glass_width as f32 / self.scale - lw / 2.0);
                let y = base - BELOW - size - 12.0 - lh;
                let (fill, text) = if self.dark {
                    (rgba(0.17, 0.17, 0.18, 0.96), rgba(1.0, 1.0, 1.0, 0.95))
                } else {
                    (rgba(0.96, 0.96, 0.97, 0.96), rgba(0.0, 0.0, 0.0, 0.88))
                };
                p.fill(Rect::new(cx - lw / 2.0, y, lw, lh), 7.0, fill);
                p.path(
                    &[
                        Op::Move(v(cx - 6.0, y + lh)),
                        Op::Line(v(cx + 6.0, y + lh)),
                        Op::Line(v(cx, y + lh + 6.0)),
                        Op::Close,
                    ],
                    fill,
                    None,
                )?;
                p.text(name, cx - tw / 2.0, y - 0.5, lh, 13.0, false, text)?;
            }
            Ok(())
        })?;
        self.surface.present(self.hwnd, self.pos.0, self.pos.1)
    }

    fn item_at(&self, x: f32) -> Option<usize> {
        let lay = self.layout();
        (0..self.items.len()).find(|n| {
            let c = lay[self.cell_of(*n)];
            x >= c.0 && x < c.0 + c.1
        })
    }

    fn hot(&self) -> Option<usize> {
        if self.inside { self.item_at(self.cursor) } else { None }
    }

    fn wake(&mut self) {
        if !self.animating {
            self.animating = true;
            self.last = Instant::now();
            unsafe { SetTimer(Some(self.hwnd), FRAME, 10, None) };
        }
    }

    fn frame(&mut self) {
        let dt = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = Instant::now();
        let goal = if self.inside { 1.0 } else { 0.0 };
        self.grown += (goal - self.grown) * (1.0 - (-dt * 18.0).exp());
        if (goal - self.grown).abs() < 0.004 {
            self.grown = goal;
        }
        for i in &mut self.items {
            if let Some(t) = i.bounce {
                let hops = t.elapsed().as_secs_f32() / BOUNCE;
                // Land before stopping: once the app shows up, or after a few hops.
                let done = !i.windows.is_empty() || hops > 6.0;
                if hops > 1.0 && done && hops.fract() < 0.12 {
                    i.bounce = None;
                }
            }
        }
        let _ = self.draw();
        if self.grown == goal && self.items.iter().all(|i| i.bounce.is_none()) {
            self.animating = false;
            let _ = unsafe { KillTimer(Some(self.hwnd), FRAME) };
        }
    }

    fn tick(&mut self) {
        self.ticks += 1;
        if self.ticks % 10 == 0 {
            sys::check_trash();
        }
        let (moved, changed) = self.collect();
        let stale = self.dark != sys::dark_mode() || self.wallpaper != crate::wallpaper_time();
        if moved || stale {
            self.pressed = None;
            let _ = self.place(true);
        } else if changed || self.ticks % 10 == 0 {
            let _ = self.draw();
        }
    }

    fn hover(&mut self, x: f32) {
        self.cursor = x;
        if !self.inside {
            self.inside = true;
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut t) };
        }
        self.wake();
    }

    fn click(&mut self, x: f32) -> Option<Click> {
        let n = self.item_at(x);
        let same = self.pressed.take() == n;
        let _ = self.draw();
        let i = self.items.get_mut(n.filter(|_| same)?)?;
        if i.kind == Kind::Apps {
            return Some(Click::Apps);
        }
        if let Some(w) = i.windows.first() {
            return Some(Click::Show(*w));
        }
        if i.kind == Kind::App {
            i.bounce = Some(Instant::now());
        }
        let what = i.launch.clone();
        self.wake();
        Some(Click::Launch(what))
    }

    /// Rows of the right-click menu, and where it points in screen pixels.
    fn menu(&mut self, x: f32) -> (Vec<Row>, i32, i32) {
        let n = self.item_at(x);
        let rows = match n.map(|n| &self.items[n]) {
            Some(i) if i.kind == Kind::Trash => crate::menus::trash(),
            Some(i) if i.kind != Kind::Apps && !i.windows.is_empty() => {
                crate::menus::dock_app(&i.windows, i.kind == Kind::Finder)
            }
            _ => crate::menus::dock(sys::taskbar_hidden(), crate::takeover::wanted()),
        };
        self.inside = false;
        self.wake();
        let top = WIN_H - MARGIN - PANEL_H - 6.0;
        (rows, self.pos.0 + (x * self.scale) as i32, self.pos.1 + (top * self.scale) as i32)
    }
}

enum Click {
    Apps,
    Show(isize),
    Launch(String),
}

fn with_dock<R>(f: impl FnOnce(&mut Dock) -> R) -> Option<R> {
    DOCK.with(|d| d.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn start(hwnd: HWND) -> Result<()> {
    unsafe {
        SHAppBarMessage(ABM_NEW, &mut appbar_data(hwnd));
        HWND_DOCK.store(hwnd.0 as isize, Relaxed);
        sys::keep_taskbar_hidden();
        let dock = Dock::new(hwnd).inspect_err(|_| stop())?;
        DOCK.with(|d| *d.borrow_mut() = Some(dock));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), TICK, 1000, None);
    }
    Ok(())
}

/// While the Windows taskbar is hidden, gives its space to maximized windows.
/// Stops after a few tries, in case something else keeps setting another area.
fn claim_hidden_space() {
    if !sys::taskbar_hidden() {
        return;
    }
    let Some(top) = with(|a| a.reserved.bottom) else { return };
    let Some(want) = with_dock(|d| RECT { top, ..d.ground }) else { return };
    if want.bottom > want.top && with_dock(|d| d.claims < 5) == Some(true) && sys::set_work_area(want) {
        with_dock(|d| (d.claims, d.settling) = (d.claims + 1, 6));
    } else if with_dock(|d| d.settling > 0) == Some(true) {
        with_dock(|d| d.settling -= 1);
        sys::stretch_maximized(want);
    }
}

/// Hides the Dock and the menu bar while a movie, game or the like fills the screen.
pub fn step_aside() {
    let dock = HWND(HWND_DOCK.load(Relaxed) as *mut _);
    let hide = sys::full_screen();
    if dock.is_invalid() || hide != unsafe { IsWindowVisible(dock) }.as_bool() {
        return;
    }
    if hide {
        with(|a| a.close_menu());
        with_dock(|d| (d.inside, d.pressed) = (false, None));
    }
    let bar = HWND(crate::BAR.load(Relaxed) as *mut _);
    for h in [dock, bar] {
        let _ = unsafe { ShowWindow(h, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE }) };
    }
}

/// Gives the screen edge and the Windows taskbar back.
pub fn stop() {
    let h = HWND(HWND_DOCK.swap(0, Relaxed) as *mut _);
    if !h.is_invalid() {
        sys::restore_taskbar();
        unsafe { SHAppBarMessage(ABM_REMOVE, &mut appbar_data(h)) };
        drop(DOCK.with(|d| d.take()));
    }
}

pub fn lay_out_again() {
    with_dock(|d| {
        d.ground = RECT::default();
        d.claims = 0;
        let _ = unsafe { PostMessageW(Some(d.hwnd), MSG_LAYOUT, WPARAM(0), LPARAM(0)) };
    });
}

pub fn explorer_restarted() {
    let h = HWND(HWND_DOCK.load(Relaxed) as *mut _);
    unsafe { SHAppBarMessage(ABM_NEW, &mut appbar_data(h)) };
    with_dock(|d| {
        d.ground = RECT::default();
        let _ = d.place(true);
    });
}

pub unsafe extern "system" fn dock_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let px = lp.0 as i16 as f32;
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            with_dock(|d| d.hover(px / d.scale));
        }
        WM_MOUSELEAVE => {
            with_dock(|d| {
                d.inside = false;
                d.pressed = None;
                d.wake();
            });
        }
        WM_LBUTTONDOWN => {
            with_dock(|d| {
                d.pressed = d.item_at(px / d.scale);
                let _ = d.draw();
            });
        }
        // Opening things can re-enter this window, so act after the state is released.
        WM_LBUTTONUP => match with_dock(|d| d.click(px / d.scale)).flatten() {
            Some(Click::Apps) => crate::finder::show_apps(),
            Some(Click::Show(w)) => sys::run(Action::Show(w), &Default::default()),
            Some(Click::Launch(what)) => sys::open(&what),
            None => {}
        },
        WM_RBUTTONUP => {
            if let Some((rows, x, y)) = with_dock(|d| d.menu(px / d.scale)) {
                with(|a| {
                    a.close_menu();
                    a.open_above(rows, x, y)
                });
            }
        }
        WM_TIMER if wp.0 == FRAME => {
            with_dock(Dock::frame);
        }
        WM_TIMER | MSG_REFRESH => {
            with_dock(Dock::tick);
            sys::keep_taskbar_hidden();
            claim_hidden_space();
            step_aside();
        }
        MSG_LAYOUT => {
            with_dock(|d| d.place(false));
        }
        MSG_APPBAR => match wp.0 as u32 {
            ABN_FULLSCREENAPP => step_aside(),
            ABN_POSCHANGED => {
                let _ = unsafe { PostMessageW(Some(h), MSG_LAYOUT, WPARAM(0), LPARAM(0)) };
            }
            _ => {}
        },
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            let _ = unsafe { PostMessageW(Some(h), MSG_LAYOUT, WPARAM(0), LPARAM(0)) };
        }
        // Signing out: do not leave the taskbar setting changed.
        WM_ENDSESSION if wp.0 != 0 => sys::restore_taskbar(),
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELLS: [bool; 7] = [true, true, true, true, true, false, true];

    #[test]
    fn at_rest_every_icon_has_its_normal_size() {
        let l = spread(&CELLS, 100.0, 48.0, 200.0, 0.0);
        assert!((l[0].0 - 100.0).abs() < 0.01);
        assert!(l.iter().all(|c| c.2 == 48.0));
    }

    #[test]
    fn the_icon_under_the_pointer_is_largest_and_stays_there() {
        let still = spread(&CELLS, 100.0, 48.0, 0.0, 0.0);
        for n in [0usize, 2, 4, 6] {
            let cursor = still[n].0 + still[n].1 / 2.0;
            let l = spread(&CELLS, 100.0, 48.0, cursor, 1.0);
            assert!((l[n].2 - 48.0 * GROW).abs() < 0.01);
            assert!(l.iter().all(|c| c.2 <= l[n].2));
            assert!((l[n].0 + l[n].1 / 2.0 - cursor).abs() < 0.01);
        }
    }

    #[test]
    fn grown_icons_stay_inside_the_window() {
        let cells = [true; 30];
        let total = 30.0 * rest(true, 48.0);
        for step in 0..=60 {
            let l = spread(&cells, SIDE + PAD, 48.0, SIDE + PAD + total * step as f32 / 60.0, 1.0);
            assert!(l[0].0 - PAD >= 0.0);
            assert!(l[29].0 + l[29].1 + PAD <= total + 2.0 * (SIDE + PAD));
        }
    }

    /// Draws the magnified Dock to the file named by DOCK_PREVIEW, without showing a window:
    /// `cargo test preview -- --ignored`
    #[test]
    #[ignore = "writes a picture for a person to look at"]
    fn preview() {
        use windows::Win32::System::Com::*;
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        let mut d = Dock::new(HWND::default()).unwrap_or_else(|e| panic!("{e}"));
        for (name, key) in [("Settings", "systemsettings.exe"), ("Calculator", "calc.exe")] {
            let mut i = Item {
                kind: Kind::App,
                key: key.into(),
                name: name.into(),
                launch: String::new(),
                pinned: true,
                icons: [None, None],
                art: None,
                full: [None, None],
                custom: false,
                square: false,
                windows: Vec::new(),
                bounce: None,
            };
            d.dress(&mut i, "");
            d.items.insert(d.items.len() - 1, i);
        }
        for i in &d.items {
            println!("{} | own picture: {}", i.name, i.custom);
        }
        let _ = d.place(true);
        d.cursor = SIDE + PAD + ICON * CELL * std::env::var("DOCK_AT").map_or(2.5, |s| s.parse().unwrap());
        d.inside = true;
        d.grown = 1.0;
        let _ = d.draw(); // Presenting fails without a window; the picture is still drawn.
        let mut out = format!("{} {}\n", d.surface.w, d.surface.h).into_bytes();
        out.extend(d.surface.pixels().iter().flat_map(|p| p.to_le_bytes()));
        std::fs::write(std::env::var("DOCK_PREVIEW").unwrap(), out).unwrap();
    }
}
