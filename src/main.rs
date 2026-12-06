#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! A macOS-style menu bar for Windows.

mod apps;
mod art;
mod backdrop;
mod chrome;
mod controls;
mod dock;
mod editor;
mod files;
mod finder;
mod gfx;
mod icons;
mod lights;
mod menus;
mod notebook;
mod notes;
mod notify;
mod panels;
mod popup;
mod settings;
mod sys;
mod takeover;

use gfx::*;
use menus::Item;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering::Relaxed};
use std::time::SystemTime;
use sys::{Action, Target};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Height of the bar on a Mac display without a notch, in points.
const BAR_H: f32 = 24.0;
const FONT: f32 = 13.0;
const EDGE: f32 = 8.0;

const ROW_H: f32 = 22.0;
const SEP_H: f32 = 11.0;
const MENU_PAD: f32 = 5.0;
const MENU_RADIUS: f32 = 8.0;
const PANEL_RADIUS: f32 = 20.0;
const SHADOW: f32 = 24.0;
const ACCENT: Color = rgba(0.0, 0.478, 1.0, 1.0);

const MSG_APPBAR: u32 = WM_APP + 1;
const MSG_FOCUS: u32 = WM_APP + 2;
const MSG_REFRESH: u32 = WM_APP + 3;
const MSG_LAYOUT: u32 = WM_APP + 4;
const MSG_DISMISS: u32 = WM_APP + 5;
const MSG_KEY: u32 = WM_APP + 6;
const MSG_PANEL: u32 = WM_APP + 7;
/// From the Settings window: hide the Windows taskbar (1) or show it (0).
const MSG_TASKBAR: u32 = WM_APP + 8;
const TIMER: usize = 1;

/// Read by the input hooks, which must not touch the app state.
static BAR: AtomicIsize = AtomicIsize::new(0);
static MENU: AtomicIsize = AtomicIsize::new(0);
static SWALLOW_UP: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED: AtomicI32 = AtomicI32::new(0);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Slot {
    Apple,
    App,
    Title(usize),
    Battery,
    Network,
    Search,
    Control,
    Clock,
    /// The bar's own right-click menu.
    Context,
    /// A right-click menu of the Dock.
    Dock,
}

struct Open {
    slot: Slot,
    items: Vec<Item>,
    /// A panel with controls instead of a list of commands.
    ui: Option<panels::Ui>,
    hot: Option<usize>,
    /// Panel within the menu window, in DIPs.
    panel: Rect,
    pos: (i32, i32),
    surface: Surface,
    backdrop: Vec<u32>,
    /// The mouse button that opened the menu is still down.
    pressed: bool,
}

struct App {
    gfx: Gfx,
    bar: HWND,
    menu: HWND,
    scale: f32,
    origin: (i32, i32),
    size: (i32, i32),
    reserved: RECT,
    surface: Surface,
    backdrop: backdrop::Bar,
    wallpaper: Option<SystemTime>,
    slots: Vec<(Slot, Rect)>,
    target: Target,
    clock: String,
    battery: Option<sys::Battery>,
    network: sys::Network,
    dark: bool,
    user: String,
    open: Option<Open>,
    /// The screen as it was before any menu covered it.
    screen: Option<Surface>,
    hooks: Vec<HHOOK>,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

fn wallpaper_time() -> Option<SystemTime> {
    std::fs::metadata(backdrop::wallpaper_file()).and_then(|m| m.modified()).ok()
}

fn point(lp: LPARAM) -> (i32, i32) {
    (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32)
}

impl App {
    fn new(bar: HWND, menu: HWND) -> Result<Self> {
        let mut app = Self {
            gfx: Gfx::new()?,
            bar,
            menu,
            scale: 1.0,
            origin: (0, 0),
            size: (1, 1),
            reserved: RECT::default(),
            surface: Surface::new(1, 1)?,
            backdrop: backdrop::Bar { px: vec![0], dark_text: false },
            wallpaper: None,
            slots: Vec::new(),
            target: Target::finder(),
            clock: sys::clock(),
            battery: sys::battery(),
            network: Default::default(),
            dark: sys::dark_mode(),
            user: std::env::var("USERNAME").unwrap_or_default(),
            open: None,
            screen: None,
            hooks: Vec::new(),
        };
        if let Some(t) = sys::target(unsafe { GetForegroundWindow() }.0 as isize) {
            app.target = t;
        }
        app.place(true)?;
        Ok(app)
    }

    /// Reserves the top edge of the primary screen and fits the bar into it.
    /// Unless forced, does nothing when the bar already fits.
    fn place(&mut self, force: bool) -> Result<()> {
        let before = (self.reserved, self.scale);
        unsafe {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
            self.scale = GetDpiForWindow(self.bar).max(96) as f32 / 96.0;
            let h = (BAR_H * self.scale).round() as i32;
            reserve(self.bar, ABE_TOP, mi.rcMonitor, h, &mut self.reserved);
            if !force && before == (self.reserved, self.scale) {
                return Ok(());
            }
            self.origin = (self.reserved.left, self.reserved.top);
            self.size = (self.reserved.right - self.reserved.left, h);
            self.surface = Surface::new(self.size.0, h)?;
            self.backdrop = backdrop::bar(self.size.0, mi.rcMonitor.bottom - mi.rcMonitor.top, h);
            self.wallpaper = wallpaper_time();
        }
        self.draw()
    }

    fn lay_out(&mut self) {
        let title = |s: &str, bold| self.gfx.measure(s, FONT, bold).ceil() + 20.0;
        let mut slots = Vec::new();
        let mut x = EDGE;
        let mut left = |slot, w: f32| {
            slots.push((slot, Rect::new(x, 0.0, w, BAR_H)));
            x += w;
        };
        left(Slot::Apple, icons::APPLE_W + 20.0);
        left(Slot::App, title(&self.target.name, true));
        for (i, t) in menus::titles(&self.target).iter().enumerate() {
            left(Slot::Title(i), title(t, false));
        }
        let mut x = self.size.0 as f32 / self.scale - EDGE;
        let mut right = |slot, w: f32| {
            x -= w;
            slots.push((slot, Rect::new(x, 0.0, w, BAR_H)));
        };
        right(Slot::Clock, title(&self.clock, false));
        right(Slot::Control, icons::CONTROL_W + 18.0);
        right(Slot::Search, icons::SEARCH_W + 18.0);
        right(Slot::Network, icons::WIFI_W + 18.0);
        if self.battery.is_some() {
            right(Slot::Battery, icons::BATTERY_W + 18.0);
        }
        self.slots = slots;
    }

    fn draw(&mut self) -> Result<()> {
        self.lay_out();
        let dark_text = self.backdrop.dark_text;
        let ink = if dark_text { rgba(0.0, 0.0, 0.0, 0.88) } else { rgba(1.0, 1.0, 1.0, 1.0) };
        let lit = if dark_text { rgba(0.0, 0.0, 0.0, 0.12) } else { rgba(1.0, 1.0, 1.0, 0.24) };
        let names = menus::titles(&self.target);
        let cy = BAR_H / 2.0;
        self.gfx.paint(&self.surface, self.scale, &self.backdrop.px, |p| {
            for (slot, r) in &self.slots {
                if self.open.as_ref().is_some_and(|o| o.slot == *slot) {
                    p.fill(*r, 5.0, lit);
                }
                let label = |s: &str, bold| p.text(s, r.x + 10.0, -0.5, BAR_H, FONT, bold, ink);
                match slot {
                    Slot::Apple => icons::apple(p, r.x + 10.0, cy, ink)?,
                    Slot::App => label(&self.target.name, true)?,
                    Slot::Title(i) => label(names[*i], false)?,
                    Slot::Clock => label(&self.clock, false)?,
                    Slot::Control => icons::control_center(p, r.x + 9.0, cy, ink)?,
                    Slot::Search => icons::search(p, r.x + 9.0, cy, ink),
                    Slot::Network => {
                        let bars = if self.network.name.is_empty() { 0 } else { self.network.bars };
                        icons::wifi(p, r.x + 9.0, cy, bars, ink)?
                    }
                    Slot::Battery => {
                        if let Some(b) = self.battery {
                            icons::battery(p, r.x + 9.0, cy, b.percent, b.charging, ink)?
                        }
                    }
                    Slot::Context | Slot::Dock => {}
                }
            }
            Ok(())
        })?;
        self.surface.present(self.bar, self.origin.0, self.origin.1)
    }

    fn tick(&mut self) -> Result<()> {
        let (clock, battery) = (sys::clock(), sys::battery());
        let network = sys::NETWORK.lock().unwrap().clone();
        self.dark = sys::dark_mode();
        if self.open.as_ref().is_some_and(|o| o.slot == Slot::Clock) {
            let _ = self.draw_menu();
        }
        if wallpaper_time() != self.wallpaper {
            return self.place(true);
        }
        if (&clock, &battery, &network) != (&self.clock, &self.battery, &self.network) {
            (self.clock, self.battery, self.network) = (clock, battery, network);
            return self.draw();
        }
        Ok(())
    }

    fn slot_at(&self, x: i32, y: i32) -> Option<Slot> {
        let (x, y) = (x as f32 / self.scale, y as f32 / self.scale);
        self.slots.iter().find(|(_, r)| r.contains(x, y)).map(|s| s.0)
    }

    fn items(&self, slot: Slot) -> Vec<Item> {
        match slot {
            Slot::Apple => menus::apple(&self.user),
            Slot::App => menus::app(&self.target),
            Slot::Title(i) => menus::named(menus::titles(&self.target)[i], &self.target),
            Slot::Battery => self.battery.as_ref().map(menus::battery).unwrap_or_default(),
            Slot::Context => menus::bar(),
            Slot::Search | Slot::Network | Slot::Control | Slot::Clock | Slot::Dock => Vec::new(),
        }
    }

    fn panel_of(slot: Slot) -> Option<panels::Kind> {
        match slot {
            Slot::Network => Some(panels::Kind::Wifi),
            Slot::Control => Some(panels::Kind::Control),
            Slot::Clock => Some(panels::Kind::Clock),
            _ => None,
        }
    }

    /// Opens the menu of `slot`, replacing any other. `at` is used by the context menu.
    fn open_menu(&mut self, slot: Slot, at: f32) -> Result<()> {
        if let Some(kind) = Self::panel_of(slot) {
            controls::send(controls::Order::Watch(self.bar.0 as isize, MSG_PANEL));
            if kind == panels::Kind::Clock {
                notify::look();
            }
            return self.show_menu(slot, Vec::new(), at, None, Some(panels::Ui::new(kind)));
        }
        let items = self.items(slot);
        if items.is_empty() {
            return Ok(());
        }
        self.show_menu(slot, items, at, None, None)
    }

    /// Opens a menu centred above a point of the screen, for the Dock.
    fn open_above(&mut self, items: Vec<Item>, x: i32, bottom: i32) -> Result<()> {
        self.show_menu(Slot::Dock, items, 0.0, Some((x, bottom)), None)
    }

    /// Shows a panel's news, and fits the panel again when it grew.
    fn panel_news(&mut self) {
        let fits = |o: &Open| o.ui.as_ref().is_none_or(|ui| ui.size() == (o.panel.w, o.panel.h));
        match &self.open {
            Some(o) if !fits(o) => {
                let Some(mut o) = self.open.take() else { return };
                let pressed = o.pressed;
                let _ = self.show_menu(o.slot, Vec::new(), 0.0, None, o.ui.take());
                if let Some(o) = &mut self.open {
                    o.pressed = pressed;
                }
            }
            _ => drop(self.draw_menu()),
        }
    }

    fn show_menu(
        &mut self,
        slot: Slot,
        items: Vec<Item>,
        at: f32,
        above: Option<(i32, i32)>,
        ui: Option<panels::Ui>,
    ) -> Result<()> {
        let s = self.scale;
        if self.screen.is_none() && above.is_none() {
            let h = (self.size.1 * 30).min(unsafe { GetSystemMetrics(SM_CYSCREEN) });
            self.screen = Some(Surface::from_screen(self.origin.0, self.origin.1, self.size.0, h)?);
        }
        let mut text_w = 0.0f32;
        let mut h = MENU_PAD * 2.0;
        for i in &items {
            h += row_height(i);
            text_w = text_w.max(match i {
                Item::Sep => 0.0,
                Item::Head(t) => self.gfx.measure(t, FONT, true),
                Item::Note(t) => self.gfx.measure(t, FONT, false),
                Item::Cmd { label, keys, .. } => {
                    let k = if keys.is_empty() { 0.0 } else { 36.0 + self.gfx.measure(keys, FONT, false) };
                    self.gfx.measure(label, FONT, false) + k
                }
            });
        }
        let w = (text_w + 2.0 * (MENU_PAD + 14.0)).ceil().max(180.0);
        let (w, h) = ui.as_ref().map_or((w, h), |u| u.size());
        let bar_w = self.size.0 as f32 / s;
        let anchor = self.slots.iter().find(|x| x.0 == slot).map_or(at, |x| x.1.x);
        let x = anchor.min(bar_w - w - EDGE).max(EDGE);
        // The window starts at the lower edge of the bar, so no shadow falls on the bar.
        let head = if above.is_some() { SHADOW } else { 1.0 };
        let panel = Rect::new(SHADOW, head, w, h);
        let win = (((w + 2.0 * SHADOW) * s) as i32, ((h + head + SHADOW * 1.3) * s) as i32);
        let left = ((x - SHADOW) * s).round() as i32;
        let pos = match above {
            Some((cx, bottom)) => {
                let edge = ((EDGE - SHADOW) * s) as i32;
                let x = (cx - win.0 / 2).min(self.origin.0 + self.size.0 - win.0 - edge);
                (x.max(self.origin.0 + edge), bottom - ((h + head) * s) as i32)
            }
            None => (self.origin.0 + left, self.origin.1 + self.size.1),
        };
        let geo = backdrop::Panel {
            win,
            x: panel.x * s,
            y: panel.y * s,
            w: panel.w * s,
            h: panel.h * s,
            radius: if ui.is_some() { PANEL_RADIUS } else { MENU_RADIUS } * s,
            scale: s,
        };
        if above.is_some() {
            self.screen = Some(Surface::from_screen(pos.0, pos.1, win.0, win.1)?);
        }
        let Some(screen) = &self.screen else { return Ok(()) };
        let (sx, sy) = if above.is_some() { (0, 0) } else { (left, self.size.1) };
        let backdrop = backdrop::panel(&geo, screen, sx, sy, self.dark);
        if ui.is_none() && self.open.as_ref().is_some_and(|o| o.ui.is_some()) {
            controls::send(controls::Order::Rest);
        }
        self.open = Some(Open {
            slot,
            items,
            ui,
            hot: None,
            panel,
            pos,
            surface: Surface::new(win.0, win.1)?,
            backdrop,
            pressed: true,
        });
        self.draw()?;
        self.draw_menu()?;
        unsafe {
            let _ = ShowWindow(self.menu, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                self.menu,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            if self.hooks.is_empty() {
                let me = GetModuleHandleW(None)?.into();
                self.hooks.push(SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), Some(me), 0)?);
                self.hooks.push(SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), Some(me), 0)?);
            }
        }
        MENU.store(self.menu.0 as isize, Relaxed);
        Ok(())
    }

    fn close_menu(&mut self) {
        MENU.store(0, Relaxed);
        for h in self.hooks.drain(..) {
            let _ = unsafe { UnhookWindowsHookEx(h) };
        }
        self.screen = None;
        if let Some(o) = self.open.take() {
            if o.ui.is_some() {
                controls::send(controls::Order::Rest);
            }
            let _ = unsafe { ShowWindow(self.menu, SW_HIDE) };
            let _ = self.draw();
        }
    }

    fn draw_menu(&self) -> Result<()> {
        let Some(o) = &self.open else { return Ok(()) };
        let base = if self.dark { rgba(1.0, 1.0, 1.0, 0.92) } else { rgba(0.0, 0.0, 0.0, 0.88) };
        let fade = |k: f32| Color { a: base.a * k, ..base };
        self.gfx.paint(&o.surface, self.scale, &o.backdrop, |p| {
            if let Some(ui) = &o.ui {
                return ui.draw(p, o.panel.x, o.panel.y, self.dark);
            }
            let mut y = o.panel.y + MENU_PAD;
            let x = o.panel.x + MENU_PAD;
            let w = o.panel.w - 2.0 * MENU_PAD;
            for (i, item) in o.items.iter().enumerate() {
                let h = row_height(item);
                let tx = x + 14.0;
                match item {
                    Item::Sep => {
                        p.fill(Rect::new(x + 10.0, y + h / 2.0 - 0.5, w - 20.0, 1.0), 0.0, fade(0.14))
                    }
                    Item::Head(t) => p.text(t, tx, y - 0.5, h, FONT, true, base)?,
                    Item::Note(t) => p.text(t, tx, y - 0.5, h, FONT, false, fade(0.55))?,
                    Item::Cmd { label, keys, on, .. } => {
                        let hot = o.hot == Some(i);
                        if hot {
                            p.fill(Rect::new(x, y, w, h), 5.0, ACCENT);
                        }
                        let white = rgba(1.0, 1.0, 1.0, 1.0);
                        let ink = if hot { white } else { fade(if *on { 1.0 } else { 0.3 }) };
                        p.text(label, tx, y - 0.5, h, FONT, false, ink)?;
                        if !keys.is_empty() {
                            let kw = p.gfx.measure(keys, FONT, false);
                            let ink = if hot { white } else { fade(if *on { 0.45 } else { 0.25 }) };
                            p.text(keys, x + w - 14.0 - kw, y - 0.5, h, FONT, false, ink)?;
                        }
                    }
                }
                y += h;
            }
            Ok(())
        })?;
        o.surface.present(self.menu, o.pos.0, o.pos.1)
    }

    fn hover_menu(&mut self, x: i32, y: i32) {
        let s = self.scale;
        let Some(o) = &mut self.open else { return };
        if let Some(ui) = &mut o.ui {
            if ui.hover(x as f32 / s - o.panel.x, y as f32 / s - o.panel.y) {
                self.panel_news();
            }
            return;
        }
        let hot = row_at(&o.items, o.panel, x as f32 / s, y as f32 / s).filter(|i| o.items[*i].selectable());
        if hot != o.hot {
            o.hot = hot;
            let _ = self.draw_menu();
        }
    }

    /// Closes the menu and returns the highlighted command, if there is one.
    fn choose(&mut self) -> Option<(Action, Target)> {
        let o = self.open.as_ref()?;
        let Item::Cmd { act, on: true, .. } = &o.items[o.hot?] else { return None };
        let act = *act;
        self.close_menu();
        Some((act, self.target.clone()))
    }

    /// The mouse button on a panel. Returns what to do, and whether there is a panel.
    fn press_panel(&mut self, x: i32, y: i32, down: bool) -> (Option<(Action, Target)>, bool) {
        let s = self.scale;
        let Some(o) = &mut self.open else { return (None, false) };
        let (x, y) = (x as f32 / s - o.panel.x, y as f32 / s - o.panel.y);
        let Some(ui) = &mut o.ui else { return (None, false) };
        let act = if down {
            ui.press(x, y);
            None
        } else {
            ui.release(x, y)
        };
        match act {
            Some(_) => self.close_menu(),
            None => self.panel_news(),
        }
        (act.map(|a| (a, self.target.clone())), true)
    }

    fn press_bar(&mut self, x: i32, y: i32) -> Option<(Action, Target)> {
        let slot = self.slot_at(x, y);
        let same = self.open.as_ref().is_some_and(|o| Some(o.slot) == slot);
        let direct = (slot == Some(Slot::Search)).then_some(Action::Search);
        match slot {
            Some(slot) if !same && direct.is_none() => {
                let _ = self.open_menu(slot, 0.0);
            }
            _ => self.close_menu(),
        }
        direct.map(|a| (a, self.target.clone()))
    }

    /// While a menu is open, pointing at another title switches to it.
    fn hover_bar(&mut self, x: i32, y: i32) {
        let Some(o) = &mut self.open else { return };
        if o.hot.take().is_some() {
            let _ = self.draw_menu();
        }
        let Some(o) = &self.open else { return };
        if let Some(slot) = self.slot_at(x, y)
            && slot != o.slot
            && !matches!(o.slot, Slot::Context | Slot::Dock)
        {
            let pressed = o.pressed;
            let _ = self.open_menu(slot, 0.0);
            if let Some(o) = &mut self.open {
                o.pressed = pressed;
            }
        }
    }

    fn key(&mut self, vk: u16) -> Option<(Action, Target)> {
        let o = self.open.as_mut()?;
        let current = o.slot;
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE => self.close_menu(),
            VK_RETURN => return self.choose(),
            k @ (VK_UP | VK_DOWN) if o.ui.is_none() => {
                o.hot = step(&o.items, o.hot, k == VK_DOWN);
                let _ = self.draw_menu();
            }
            k @ (VK_LEFT | VK_RIGHT) if !matches!(current, Slot::Context | Slot::Dock) => {
                // Slots run left to right first, then right to left; order them by position.
                let mut all: Vec<_> =
                    self.slots.iter().filter(|s| s.0 != Slot::Search).copied().collect();
                all.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
                let i = all.iter().position(|s| s.0 == current)?;
                let n = all.len();
                let j = if k == VK_RIGHT { (i + 1) % n } else { (i + n - 1) % n };
                let _ = self.open_menu(all[j].0, 0.0);
            }
            _ => {}
        }
        None
    }
}

fn row_height(i: &Item) -> f32 {
    if matches!(i, Item::Sep) { SEP_H } else { ROW_H }
}

fn row_at(items: &[Item], panel: Rect, x: f32, y: f32) -> Option<usize> {
    if !panel.contains(x, y) {
        return None;
    }
    let mut top = panel.y + MENU_PAD;
    items.iter().position(|i| {
        let hit = y >= top && y < top + row_height(i);
        top += row_height(i);
        hit
    })
}

/// The next selectable row in a direction, wrapping around.
fn step(items: &[Item], from: Option<usize>, down: bool) -> Option<usize> {
    let n = items.len();
    let start = from.unwrap_or(if down { n - 1 } else { 0 });
    (1..=n).map(|d| if down { (start + d) % n } else { (start + n - d) % n }).find(|i| items[*i].selectable())
}

fn appbar_data(hwnd: HWND) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: MSG_APPBAR,
        ..Default::default()
    }
}

/// A strip of `h` pixels along a screen edge, clear of the Windows taskbar when that is shown.
fn strip(hwnd: HWND, edge: u32, monitor: RECT, h: i32) -> APPBARDATA {
    let mut d = appbar_data(hwnd);
    d.uEdge = edge;
    d.rc = monitor;
    let fit = |r: &mut RECT| {
        if edge == ABE_TOP { r.bottom = r.top + h } else { r.top = r.bottom - h }
    };
    fit(&mut d.rc);
    // Windows keeps the space of a hidden taskbar, so go by the screen edges instead.
    if !sys::taskbar_hidden() {
        unsafe { SHAppBarMessage(ABM_QUERYPOS, &mut d) };
        fit(&mut d.rc);
    }
    d
}

/// Claims a strip along a screen edge, so that windows stay out of it. Windows tells every other bar
/// about each claim, so repeating an unchanged one would make them answer each other forever.
fn reserve(hwnd: HWND, edge: u32, monitor: RECT, h: i32, current: &mut RECT) {
    let mut d = strip(hwnd, edge, monitor, h);
    if d.rc != *current {
        *current = d.rc;
        unsafe { SHAppBarMessage(ABM_SETPOS, &mut d) };
    }
}

/// Fits the bar and Dock again after the Windows taskbar came or went.
fn lay_out_again() {
    with(|a| a.reserved = RECT::default());
    post(BAR.load(Relaxed), MSG_LAYOUT, 0, 0);
    dock::lay_out_again();
}

fn post(h: isize, msg: u32, wp: usize, lp: isize) {
    if h != 0 {
        let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(wp), LPARAM(lp)) };
    }
}

/// Runs `f` on the app; skipped when Windows re-enters us during another call.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

fn perform(cmd: Option<(Action, Target)>) {
    match cmd {
        Some((Action::QuitBar, _)) => post(BAR.load(Relaxed), WM_CLOSE, 0, 0),
        Some((a, t)) => sys::run(a, &t),
        None => {}
    }
}

/// While a menu is open: a click elsewhere only closes it, as on the Mac.
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let menu = MENU.load(Relaxed);
            match wp.0 as u32 {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN if menu != 0 => {
                    let pt = (*(lp.0 as *const MSLLHOOKSTRUCT)).pt;
                    let bar = BAR.load(Relaxed);
                    let inside = [menu, bar].into_iter().any(|h| {
                        let mut r = RECT::default();
                        let _ = GetWindowRect(HWND(h as *mut _), &mut r);
                        pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
                    });
                    if !inside {
                        SWALLOW_UP.store(true, Relaxed);
                        post(bar, MSG_DISMISS, 0, 0);
                        return LRESULT(1);
                    }
                }
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP if SWALLOW_UP.swap(false, Relaxed) => {
                    return LRESULT(1);
                }
                _ => {}
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

/// Menu navigation keys. Every other key goes on to the focused app untouched.
unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 && MENU.load(Relaxed) != 0 && wp.0 as u32 == WM_KEYDOWN {
            let vk = (*(lp.0 as *const KBDLLHOOKSTRUCT)).vkCode as u16;
            if matches!(VIRTUAL_KEY(vk), VK_ESCAPE | VK_RETURN | VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT) {
                post(BAR.load(Relaxed), MSG_KEY, vk as usize, 0);
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

unsafe extern "system" fn on_focus(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) {
    post(BAR.load(Relaxed), MSG_FOCUS, h.0 as usize, 0);
    post(dock::HWND_DOCK.load(Relaxed), dock::MSG_REFRESH, 0, 0);
}

unsafe extern "system" fn bar_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = point(lp);
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => perform(with(|a| a.press_bar(x, y)).flatten()),
        WM_LBUTTONUP => {
            with(|a| {
                if let Some(o) = &mut a.open {
                    o.pressed = false;
                }
            });
        }
        WM_RBUTTONUP => {
            with(|a| {
                a.close_menu();
                let _ = a.open_menu(Slot::Context, x as f32 / a.scale);
            });
        }
        WM_MOUSEMOVE => {
            with(|a| a.hover_bar(x, y));
        }
        WM_TIMER | MSG_REFRESH => {
            with(|a| a.tick());
        }
        MSG_TASKBAR => sys::set_taskbar_hidden(wp.0 != 0),
        MSG_PANEL => {
            with(|a| a.panel_news());
        }
        MSG_FOCUS => {
            with(|a| {
                if let Some(t) = sys::target(wp.0 as isize)
                    && t != a.target
                {
                    a.close_menu();
                    a.target = t;
                    let _ = a.draw();
                }
            });
        }
        MSG_KEY => perform(with(|a| a.key(wp.0 as u16)).flatten()),
        finder::MSG_LET_EXPLORER => takeover::let_explorer(),
        MSG_DISMISS => {
            with(|a| a.close_menu());
        }
        MSG_APPBAR => match wp.0 as u32 {
            // A window entered or left full screen.
            ABN_FULLSCREENAPP => dock::step_aside(),
            ABN_POSCHANGED => post(h.0 as isize, MSG_LAYOUT, 0, 0),
            _ => {}
        },
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => post(h.0 as isize, MSG_REFRESH, 0, 0),
        MSG_LAYOUT => {
            with(|a| a.place(false));
        }
        WM_CLOSE => {
            with(|a| a.close_menu());
            lights::stop();
            notify::stop();
            takeover::stop();
            finder::leave();
            dock::stop();
            let _ = unsafe { DestroyWindow(h) };
        }
        WM_DESTROY => unsafe {
            SHAppBarMessage(ABM_REMOVE, &mut appbar_data(h));
            PostQuitMessage(0);
        },
        _ if msg == TASKBAR_CREATED.load(Relaxed) as u32 && msg != 0 => {
            // Explorer restarted and forgot the reserved space.
            unsafe { SHAppBarMessage(ABM_NEW, &mut appbar_data(h)) };
            with(|a| a.reserved = RECT::default());
            post(h.0 as isize, MSG_LAYOUT, 0, 0);
            dock::explorer_restarted();
        }
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    if msg == WM_DISPLAYCHANGE || msg == WM_DPICHANGED {
        post(h.0 as isize, MSG_LAYOUT, 0, 0);
    }
    LRESULT(0)
}

unsafe extern "system" fn menu_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = point(lp);
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            with(|a| a.hover_menu(x, y));
        }
        WM_LBUTTONDOWN => {
            // The shadow around the panel counts as outside.
            with(|a| {
                let s = a.scale;
                if a.open.as_ref().is_some_and(|o| !o.panel.contains(x as f32 / s, y as f32 / s)) {
                    a.close_menu();
                } else if a.press_panel(x, y, true).1 {
                    // Keeps a slider moving when the pointer leaves it.
                    unsafe { SetCapture(h) };
                }
            });
        }
        WM_LBUTTONUP => perform(
            with(|a| {
                let _ = unsafe { ReleaseCapture() };
                if let (act, true) = a.press_panel(x, y, false) {
                    return act;
                }
                a.hover_menu(x, y);
                a.choose()
            })
            .flatten(),
        ),
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    LRESULT(0)
}

fn window(class: PCWSTR, title: PCWSTR, proc: WNDPROC) -> Result<HWND> {
    unsafe {
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: proc,
            hInstance: me,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            title,
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(me),
            None,
        )
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [what, place, rest @ ..] = args.as_slice()
        && what == "--finder"
    {
        return finder::main(place, rest.iter().any(|a| a == "--quiet"));
    }
    if let [what, page, rest @ ..] = args.as_slice()
        && what == "--settings"
    {
        return settings::main(page, rest.iter().any(|a| a == "--quiet"));
    }
    if args.first().is_some_and(|a| a == "--notes") {
        return notes::main(args.iter().any(|a| a == "--quiet"));
    }
    unsafe {
        let _once = CreateMutexW(None, false, w!("Local\\MacMenuBarForWindows"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let bar = window(w!("MacMenuBar"), w!("Menu Bar"), Some(bar_proc))?;
        let menu = window(w!("MacMenuBarMenu"), w!("Menu"), Some(menu_proc))?;
        BAR.store(bar.0 as isize, Relaxed);
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")) as i32, Relaxed);
        SHAppBarMessage(ABM_NEW, &mut appbar_data(bar));
        let app = App::new(bar, menu).inspect_err(|_| {
            SHAppBarMessage(ABM_REMOVE, &mut appbar_data(bar));
        })?;
        APP.with(|a| *a.borrow_mut() = Some(app));
        let _ = ShowWindow(bar, SW_SHOWNOACTIVATE);
        SetTimer(Some(bar), TIMER, 1000, None);
        // Its first look at the radios takes a moment; have it done before a panel opens.
        controls::send(controls::Order::Rest);
        dock::start(window(w!("MacDock"), w!("Dock"), Some(dock::dock_proc))?)?;
        lights::start();
        notify::start();
        takeover::start();
        finder::get_ready();
        sys::watch_network(bar.0 as isize, MSG_REFRESH);
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_focus),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        let _ = UnhookWinEvent(hook);
        // Release Direct2D here: during thread teardown the graphics driver may be gone already.
        drop(APP.with(|a| a.take()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(on: bool) -> Item {
        Item::Cmd { label: "x".into(), keys: "", act: Action::Lock, on }
    }

    #[test]
    fn arrows_skip_separators_and_disabled_rows() {
        let m = [cmd(true), Item::Sep, cmd(false), cmd(true)];
        assert_eq!(step(&m, None, true), Some(0));
        assert_eq!(step(&m, Some(0), true), Some(3));
        assert_eq!(step(&m, Some(3), true), Some(0));
        assert_eq!(step(&m, None, false), Some(3));
        assert_eq!(step(&[Item::Sep], None, true), None);
    }

    #[test]
    fn rows_are_found_by_position() {
        let m = [cmd(true), Item::Sep, cmd(true)];
        let p = Rect::new(24.0, 1.0, 200.0, 65.0);
        assert_eq!(row_at(&m, p, 50.0, 1.0 + MENU_PAD + 1.0), Some(0));
        assert_eq!(row_at(&m, p, 50.0, 1.0 + MENU_PAD + ROW_H + 1.0), Some(1));
        assert_eq!(row_at(&m, p, 50.0, 1.0 + MENU_PAD + ROW_H + SEP_H + 1.0), Some(2));
        assert_eq!(row_at(&m, p, 10.0, 10.0), None);
    }
}
