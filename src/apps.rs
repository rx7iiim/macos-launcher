//! The Apps window: every installed app on a sheet of glass, with a search field, as on the Mac.
//! It lives in the Finder's process, which keeps the list and the icons ready.

use crate::art::{self, Style};
use crate::files::{self, Entry};
use crate::gfx::*;
use crate::{backdrop, sys};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("MacApps");
const W: f32 = 720.0;
const H: f32 = 620.0;
const SHADOW: f32 = 30.0;
const RADIUS: f32 = 26.0;
const COLUMNS: usize = 7;
const CELL_H: f32 = 104.0;
const ICON: f32 = 60.0;
const EDGE: f32 = 16.0;
/// Search field, then the row of categories.
const FIELD: f32 = 58.0;
const TOP: f32 = 104.0;
const CHIP_H: f32 = 28.0;

/// The search field alone, with a list below it once something is typed.
const ROW: f32 = 46.0;
const ROWS: usize = 7;
/// Rows after the apps found.
const FILES: usize = usize::MAX - 1;
const WEB: usize = usize::MAX;

const MSG_NEWS: u32 = WM_APP + 1;
const BLINK: usize = 1;

/// Words that give a category away, looked for in this order.
const KINDS: [(&str, &[&str]); 7] = [
    (
        "Games",
        &[
            "game", "steam", "roblox", "riot", "valorant", "league of", "fifa", "counter-strike", "stronghold", "assassin", "xbox",
            "minecraft", "gog", "solitaire", "ds4windows",
        ],
    ),
    (
        "Developer",
        &[
            "visual studio", "vscode", "git", "docker", "python", "idle", "node", "android", "postgres", "pgadmin", "psql",
            "sql", "terminal", "powershell", "command prompt", "xampp", "tableplus", "antigravity", "cursor", "oracle",
            "packet tracer", "postman", "developer", "debug", "wsl", "ubuntu", "sdk", "zcode", "lightning.local",
        ],
    ),
    (
        "Social",
        &["discord", "teams", "whatsapp", "telegram", "slack", "zoom", "messenger", "instagram", "mail", "outlook", "phone link"],
    ),
    (
        "Creativity",
        &["figma", "photo", "paint", "capcut", "clipchamp", "blender", "obs", "canva", "premiere", "camera", "illustrator"],
    ),
    (
        "Entertainment",
        &["spotify", "stremio", "vlc", "media player", "netflix", "music", "movies", "youtube", "sound recorder"],
    ),
    (
        "Productivity",
        &[
            "microsoft.office", "word", "excel", "powerpoint", "onenote", "notion", "notepad", "@notes", "calendar", "chatgpt", "claude",
            "to do", "todo", "sticky", "acrobat", "pdf", "drive", "office",
        ],
    ),
    (
        "Utilities",
        &[
            "settings", "calculator", "clock", "snipping", "task manager", "control panel", "nvidia", "zip", "tool",
            "explorer", "disk", "monitor", "registry", "system", "event viewer", "services", "magnifier", "keyboard", "winrar",
        ],
    ),
];

fn kind_of(name: &str, id: &str) -> Option<usize> {
    let text = format!("{name} {id}").to_lowercase();
    // Only at the start of a word: "MSTeams" is not Steam.
    let begins = |w: &str| text.match_indices(w).any(|(i, _)| !text[..i].ends_with(char::is_alphanumeric));
    KINDS.iter().position(|(_, words)| words.iter().any(|w| begins(w)))
}

#[derive(Clone)]
struct App {
    name: String,
    path: String,
    kind: Option<usize>,
    /// When it was last opened, as a FILETIME; 0 when unknown.
    used: u64,
    icon: Option<Arc<(sys::Icon, Style)>>,
}

/// Every app by name. Filled in the background and kept between openings.
static APPS: Mutex<Vec<App>> = Mutex::new(Vec::new());
static WINDOW: AtomicIsize = AtomicIsize::new(0);

fn tell() {
    let h = WINDOW.load(Relaxed);
    if h != 0 {
        let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), MSG_NEWS, WPARAM(0), LPARAM(0)) };
    }
}

/// Windows notes in the user's own settings when each app was last opened, in a simple letter code.
fn last_used() -> HashMap<String, u64> {
    let mut out = HashMap::new();
    let key = w!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\UserAssist\\{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}\\Count"
    );
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, key, None, KEY_READ, &mut k) != ERROR_SUCCESS {
            return out;
        }
        for i in 0.. {
            let (mut name, mut data) = ([0u16; 1024], [0u8; 2048]);
            let (mut n, mut size) = (name.len() as u32, data.len() as u32);
            let r = RegEnumValueW(
                k,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut n,
                None,
                None,
                Some(data.as_mut_ptr()),
                Some(&mut size),
            );
            match r {
                ERROR_SUCCESS if size == 72 => {
                    let time = u64::from_le_bytes(data[60..68].try_into().unwrap());
                    out.insert(decode(&String::from_utf16_lossy(&name[..n as usize])), time);
                }
                ERROR_NO_MORE_ITEMS => break,
                ERROR_SUCCESS | ERROR_MORE_DATA => {}
                _ => break,
            }
        }
        let _ = RegCloseKey(k);
    }
    out
}

/// Turns each letter by 13 places, and makes it lower case.
fn decode(s: &str) -> String {
    let turn = |c: char| match c.to_ascii_lowercase() {
        l @ 'a'..='z' => ((l as u8 - b'a' + 13) % 26 + b'a') as char,
        other => other,
    };
    s.chars().map(turn).collect()
}

/// Reads the list again and loads icons that are missing, off the UI thread.
pub fn refresh(scale: f32) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if let Ok(list) = files::list(&files::Place::Apps, || false) {
            let used = last_used();
            let old: HashMap<String, _> =
                APPS.lock().unwrap().iter().map(|a| (a.path.clone(), a.icon.clone())).collect();
            let mut v: Vec<App> = list.into_iter().map(|e| app(e, &used, &old)).collect();
            v.push(App {
                name: "Notes".into(),
                path: crate::notes::NAME.into(),
                kind: kind_of("Notes", crate::notes::NAME),
                used: 0,
                icon: old.get(crate::notes::NAME).cloned().flatten(),
            });
            v.sort_by(|a, b| files::natural(&a.name, &b.name));
            v.dedup_by(|a, b| a.name == b.name && a.path == b.path);
            // Icons that are seen first come first.
            let mut order: Vec<(u64, String, String)> = v
                .iter()
                .filter(|a| a.icon.is_none())
                .map(|a| (a.used, a.name.clone(), a.path.clone()))
                .collect();
            order.sort_by_key(|o| std::cmp::Reverse(o.0));
            let (recent, rest) = order.split_at(COLUMNS.min(order.len()));
            let mut rest = rest.to_vec();
            rest.sort_by(|a, b| files::natural(&a.1, &b.1));
            *APPS.lock().unwrap() = v;
            tell();
            let mut told = Instant::now();
            for (_, name, path) in recent.iter().chain(&rest) {
                let Some(i) = art::load_app(name, path, (ICON * scale).round() as i32) else { continue };
                if let Some(a) = APPS.lock().unwrap().iter_mut().find(|a| a.path == *path) {
                    a.icon = Some(Arc::new(i));
                }
                if told.elapsed() > Duration::from_millis(60) {
                    told = Instant::now();
                    tell();
                }
            }
            tell();
        }
        unsafe { CoUninitialize() };
        BUSY.store(false, Relaxed);
    });
}

type Icons = HashMap<String, Option<Arc<(sys::Icon, Style)>>>;

fn app(e: Entry, used: &HashMap<String, u64>, old: &Icons) -> App {
    let id = e.path.trim_start_matches("shell:AppsFolder\\").to_string();
    App {
        kind: kind_of(&e.name, &id),
        used: used.get(&id.to_lowercase()).copied().unwrap_or(0),
        icon: old.get(&e.path).cloned().flatten(),
        name: e.name,
        path: e.path,
    }
}

/// How well a name fits what was typed; smaller is better.
fn rank(name: &str, query: &str) -> Option<u8> {
    let name = name.to_lowercase();
    if name.starts_with(query) {
        Some(0)
    } else if name.split([' ', '-', '.', '(']).any(|w| w.starts_with(query)) {
        Some(1)
    } else {
        name.contains(query).then_some(2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    None,
    Chip(usize),
    /// Position in `items`.
    App(usize),
}

struct Sheet {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    pos: (i32, i32),
    height: f32,
    /// The screen behind, kept while the glass can still change its height.
    behind: Option<Surface>,
    surface: Surface,
    back: Vec<u32>,
    dark: bool,
    apps: Vec<App>,
    query: String,
    /// 0 is all of them, the rest are `KINDS` that have apps.
    chips: Vec<(String, Option<usize>, Rect)>,
    chip: usize,
    /// What is shown: an app and its cell, before scrolling.
    items: Vec<(usize, Rect)>,
    /// How many of them are suggestions.
    recent: usize,
    content: f32,
    scroll: f32,
    chosen: Option<usize>,
    hover: Hit,
    caret: bool,
    tracking: bool,
}

thread_local!(static SHEET: RefCell<Option<Sheet>> = const { RefCell::new(None) });

fn with<R>(f: impl FnOnce(&mut Sheet) -> R) -> Option<R> {
    SHEET.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

impl Sheet {
    fn new(hwnd: HWND, scale: f32, height: f32, screen: Surface, pos: (i32, i32), search: bool) -> Result<Self> {
        let win = (screen.w, screen.h);
        let dark = sys::dark_mode();
        let height = if search { FIELD } else { height };
        let back = Self::glass(&screen, scale, height, dark);
        let mut s = Self {
            hwnd,
            gfx: Gfx::new()?,
            scale,
            pos,
            height,
            surface: Surface::new(win.0, win.1)?,
            back,
            behind: search.then_some(screen),
            dark,
            apps: Vec::new(),
            query: String::new(),
            chips: Vec::new(),
            chip: 0,
            items: Vec::new(),
            recent: 0,
            content: 0.0,
            scroll: 0.0,
            chosen: None,
            hover: Hit::None,
            caret: true,
            tracking: false,
        };
        s.take_apps();
        Ok(s)
    }

    fn glass(screen: &Surface, scale: f32, height: f32, dark: bool) -> Vec<u32> {
        let geo = backdrop::Panel {
            win: (screen.w, screen.h),
            x: SHADOW * scale,
            y: SHADOW * scale,
            w: W * scale,
            h: height * scale,
            radius: RADIUS * scale,
            scale,
        };
        backdrop::panel(&geo, screen, 0, 0, dark)
    }

    /// The list below the search field: the best apps, then where else to look.
    fn arrange_search(&mut self, found: &[(u8, usize)]) {
        let q = !self.query.trim().is_empty();
        let best = found.iter().map(|f| f.1).take(if q { ROWS } else { 0 });
        let all: Vec<usize> = best.chain(q.then_some([FILES, WEB]).into_iter().flatten()).collect();
        let row = |n: usize| Rect::new(8.0, FIELD + 7.0 + n as f32 * ROW, W - 16.0, ROW);
        self.items = all.into_iter().enumerate().map(|(n, i)| (i, row(n))).collect();
        self.chosen = q.then_some(0);
        let height = FIELD + if q { 14.0 + self.items.len() as f32 * ROW } else { 0.0 };
        if height != self.height
            && let Some(b) = &self.behind
        {
            self.height = height;
            self.back = Self::glass(b, self.scale, height, self.dark);
        }
    }

    fn draw_search(&self, p: &Painter, ink: Color) -> Result<()> {
        let fade = |k: f32| Color { a: ink.a * k, ..ink };
        for (n, (i, r)) in self.items.iter().enumerate() {
            let r = Rect::new(r.x + SHADOW, r.y + SHADOW, r.w, r.h);
            let on = self.chosen == Some(n);
            if on || self.hover == Hit::App(n) {
                p.fill(r, 12.0, if on { rgba(0.0, 0.478, 1.0, 1.0) } else { fade(0.08) });
            }
            let ink = if on { rgba(1.0, 1.0, 1.0, 1.0) } else { ink };
            let b = Rect::new(r.x + 10.0, r.y + 6.0, 34.0, 34.0);
            let q = self.query.trim();
            let (name, note) = match *i {
                FILES => {
                    p.symbol('\u{E8B7}', b, 21.0, ink)?;
                    (format!("Find files named “{q}”"), "Finder")
                }
                WEB => {
                    p.symbol('\u{E774}', b, 21.0, ink)?;
                    (format!("Search Google for “{q}”"), "Web")
                }
                i => {
                    match &self.apps[i].icon {
                        Some(c) => art::app(p, &c.0, c.1, b)?,
                        None => art::white_tile(p, b)?,
                    }
                    (self.apps[i].name.clone(), "Application")
                }
            };
            let t = Rect::new(r.x + 56.0, r.y - 0.5, r.w - 170.0, r.h);
            p.put(&p.fit(&name, t, 14.5, 400, Align::Left, 1)?, ink);
            let t = Rect::new(r.x + r.w - 114.0, r.y - 0.5, 100.0, r.h);
            p.put(&p.fit(note, t, 12.0, 400, Align::Right, 1)?, Color { a: ink.a * 0.55, ..ink });
        }
        Ok(())
    }

    fn take_apps(&mut self) {
        self.apps = APPS.lock().unwrap().clone();
        let kind = self.chips.get(self.chip).and_then(|c| c.1);
        let mut x = EDGE;
        let mut chips = vec![("All".to_string(), None)];
        let has = |k: usize| self.apps.iter().any(|a| a.kind == Some(k));
        chips.extend((0..KINDS.len()).filter(|k| has(*k)).map(|k| (KINDS[k].0.to_string(), Some(k))));
        self.chips = chips
            .into_iter()
            .map(|(name, k)| {
                let w = self.gfx.measure(&name, 12.5, false).ceil() + 24.0;
                let r = Rect::new(x, FIELD + 8.0, w, CHIP_H);
                x += w + 6.0;
                (name, k, r)
            })
            .collect();
        self.chip = self.chips.iter().position(|c| c.1 == kind).unwrap_or(0);
        self.arrange();
    }

    fn arrange(&mut self) {
        let q = self.query.trim().to_lowercase();
        let kind = self.chips[self.chip].1;
        let mut found: Vec<(u8, usize)> = (0..self.apps.len())
            .filter(|i| kind.is_none() || self.apps[*i].kind == kind)
            .filter_map(|i| if q.is_empty() { Some((0, i)) } else { rank(&self.apps[i].name, &q).map(|r| (r, i)) })
            .collect();
        found.sort_by_key(|f| f.0);
        if self.behind.is_some() {
            // Among equal matches, what is used most lately comes first.
            found.sort_by_key(|f| (f.0, std::cmp::Reverse(self.apps[f.1].used)));
            return self.arrange_search(&found);
        }
        let mut recent = Vec::new();
        if q.is_empty() && kind.is_none() {
            recent = (0..self.apps.len()).filter(|i| self.apps[*i].used > 0).collect();
            recent.sort_by_key(|i| std::cmp::Reverse(self.apps[*i].used));
            recent.truncate(COLUMNS);
        }
        self.recent = recent.len();
        let w = (W - 2.0 * EDGE) / COLUMNS as f32;
        let place = |n: usize, top: f32| {
            Rect::new(EDGE + (n % COLUMNS) as f32 * w, top + (n / COLUMNS) as f32 * CELL_H, w, CELL_H)
        };
        let below = if recent.is_empty() { 4.0 } else { CELL_H + 18.0 };
        self.items = recent.into_iter().enumerate().map(|(n, i)| (i, place(n, 4.0))).collect();
        self.items.extend(found.iter().enumerate().map(|(n, f)| (f.1, place(n, below))));
        self.content = self.items.last().map_or(0.0, |i| i.1.y + i.1.h + 10.0);
        self.chosen = (!q.is_empty() && !self.items.is_empty()).then_some(0);
        self.scroll_to(self.scroll);
    }

    fn scroll_to(&mut self, y: f32) {
        self.scroll = y.min(self.content - (self.height - TOP)).max(0.0);
    }

    fn change(&mut self, query: String) {
        self.query = query;
        self.scroll = 0.0;
        self.caret = true;
        self.arrange();
        self.show();
    }

    fn pick_chip(&mut self, n: usize) {
        self.chip = n;
        self.scroll = 0.0;
        self.arrange();
        self.show();
    }

    fn show(&self) {
        let _ = self.draw();
        if !self.hwnd.is_invalid() {
            let _ = self.surface.present(self.hwnd, self.pos.0, self.pos.1);
        }
    }

    fn draw(&self) -> Result<()> {
        let ink = if self.dark { rgba(1.0, 1.0, 1.0, 0.92) } else { rgba(0.0, 0.0, 0.0, 0.86) };
        let fade = |k: f32| Color { a: ink.a * k, ..ink };
        let at = |r: Rect| Rect::new(r.x + SHADOW, r.y + SHADOW, r.w, r.h);
        self.gfx.paint(&self.surface, self.scale, &self.back, |p| {
            // The search field.
            p.symbol('\u{E721}', at(Rect::new(18.0, 0.0, 26.0, FIELD)), 19.0, fade(0.6))?;
            let field = at(Rect::new(54.0, 0.0, W - 80.0, FIELD));
            let width = self.gfx.measure(&self.query, 21.0, false);
            if self.query.is_empty() {
                let field = Rect { x: field.x + 4.0, ..field };
                p.put(&p.fit(if self.behind.is_some() { "Search" } else { "Search Apps" }, field, 21.0, 400, Align::Left, 1)?, fade(0.38));
            } else {
                p.put(&p.fit(&self.query, field, 21.0, 400, Align::Left, 1)?, ink);
            }
            if self.caret {
                let x = field.x + width.min(field.w) + 1.0;
                p.fill(Rect::new(x, field.y + 17.0, 1.6, 25.0), 0.8, rgba(0.04, 0.52, 1.0, 1.0));
            }
            if self.height > FIELD {
                p.fill(at(Rect::new(0.0, FIELD, W, 1.0)), 0.0, fade(0.10));
            }
            if self.behind.is_some() {
                return self.draw_search(p, ink);
            }
            for (n, (name, _, r)) in self.chips.iter().enumerate() {
                let k = if n == self.chip { 0.20 } else if self.hover == Hit::Chip(n) { 0.13 } else { 0.07 };
                p.fill(at(*r), CHIP_H / 2.0, fade(k));
                let strong = if n == self.chip { 1.0 } else { 0.75 };
                p.put(&p.fit(name, at(*r), 12.5, 400, Align::Center, 1)?, fade(strong));
            }
            let view = Rect::new(0.0, TOP, W, self.height - TOP);
            p.clipped(at(view), || {
                let mv = |r: Rect| at(Rect::new(r.x, r.y + TOP - self.scroll, r.w, r.h));
                if self.recent > 0 {
                    p.fill(mv(Rect::new(EDGE + 8.0, CELL_H + 10.0, W - 2.0 * EDGE - 16.0, 1.0)), 0.0, fade(0.10));
                }
                if self.items.is_empty() {
                    let text = if self.apps.is_empty() { "Loading…" } else { "No Results" };
                    p.put(&p.fit(text, at(view), 16.0, 600, Align::Center, 1)?, fade(0.45));
                }
                for (n, (i, cell)) in self.items.iter().enumerate() {
                    if cell.y + cell.h < self.scroll || cell.y > self.scroll + view.h {
                        continue;
                    }
                    let (a, r) = (&self.apps[*i], mv(*cell));
                    let k = if self.chosen == Some(n) { 0.17 } else if self.hover == Hit::App(n) { 0.08 } else { 0.0 };
                    if k > 0.0 {
                        p.fill(Rect::new(r.x + 3.0, r.y + 2.0, r.w - 6.0, r.h - 5.0), 14.0, fade(k));
                    }
                    let b = Rect::new(r.x + (r.w - ICON) / 2.0, r.y + 9.0, ICON, ICON);
                    match &a.icon {
                        Some(i) => art::app(p, &i.0, i.1, b)?,
                        None => art::white_tile(p, b)?,
                    }
                    let label = Rect::new(r.x + 6.0, b.y + ICON + 6.0, r.w - 12.0, 18.0);
                    p.put(&p.fit(&a.name, label, 12.0, 400, Align::Center, 1)?, ink);
                }
                Ok(())
            })?;
            if self.content > view.h {
                let track = view.h - RADIUS - 8.0;
                let h = (track * view.h / self.content).max(30.0);
                let y = TOP + 2.0 + (track - h) * self.scroll / (self.content - view.h);
                p.fill(at(Rect::new(W - 11.0, y, 6.0, h)), 3.0, fade(0.28));
            }
            Ok(())
        })
    }

    fn hit(&self, x: f32, y: f32) -> Hit {
        let (x, y) = (x - SHADOW, y - SHADOW);
        if self.behind.is_some() {
            return self.items.iter().position(|i| i.1.contains(x, y)).map_or(Hit::None, Hit::App);
        }
        if let Some(n) = self.chips.iter().position(|c| c.2.contains(x, y)) {
            return Hit::Chip(n);
        }
        if y < TOP || y > self.height {
            return Hit::None;
        }
        let y = y - TOP + self.scroll;
        self.items.iter().position(|i| i.1.contains(x, y)).map_or(Hit::None, Hit::App)
    }

    fn outside(&self, x: f32, y: f32) -> bool {
        !Rect::new(SHADOW, SHADOW, W, self.height).contains(x, y)
    }

    /// The nearest thing in a direction, for the arrow keys.
    fn step(&self, dx: i32, dy: i32) -> Option<usize> {
        let Some(c) = self.chosen else { return (!self.items.is_empty()).then_some(0) };
        if dx != 0 {
            return Some((c as i32 + dx).clamp(0, self.items.len() as i32 - 1) as usize);
        }
        let from = self.items[c].1;
        let beyond = |r: &Rect| (r.y - from.y) * dy as f32 > 1.0;
        let far = |r: &Rect| (r.y - from.y).abs() * 100.0 + (r.x - from.x).abs();
        let next = (0..self.items.len())
            .filter(|i| beyond(&self.items[*i].1))
            .min_by(|a, b| far(&self.items[*a].1).total_cmp(&far(&self.items[*b].1)));
        next.or(Some(c))
    }

    fn choose(&mut self, n: Option<usize>) {
        self.chosen = n;
        if let Some(n) = n
            && self.behind.is_none()
        {
            let r = self.items[n].1;
            let view = self.height - TOP;
            if r.y < self.scroll {
                self.scroll_to(r.y - 4.0);
            } else if r.y + r.h > self.scroll + view {
                self.scroll_to(r.y + r.h - view + 10.0);
            }
        }
        self.show();
    }

    fn open(&self, n: usize) -> Then {
        let q = self.query.trim().to_string();
        match self.items[n].0 {
            FILES => Then::Files(q),
            WEB => Then::Web(q),
            i => Then::Open(self.apps[i].path.clone()),
        }
    }
}

enum Then {
    Nothing,
    Close,
    Open(String),
    Files(String),
    Web(String),
}

/// Makes text safe for a web address.
fn escape(s: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    s.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn act(h: HWND, t: Option<Then>) {
    match t {
        Some(Then::Close) => close(h),
        Some(Then::Open(path)) => {
            match crate::settings::page_for(&path) {
                Some(page) => crate::settings::show(page),
                None if path == crate::notes::NAME => crate::notes::show(),
                None => files::open(h, &path),
            }
            close(h);
        }
        Some(Then::Files(q)) => {
            crate::finder::search_files(&q);
            close(h);
        }
        Some(Then::Web(q)) => {
            files::open(h, &format!("https://www.google.com/search?q={}", escape(&q)));
            close(h);
        }
        _ => {}
    }
}

fn close(h: HWND) {
    let _ = unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

fn key(k: VIRTUAL_KEY, shift: bool) -> Then {
    let done = with(|s| {
        match k {
            VK_ESCAPE if s.query.is_empty() => return Then::Close,
            VK_ESCAPE => s.change(String::new()),
            VK_RETURN => return s.chosen.map_or(Then::Nothing, |n| s.open(n)),
            VK_LEFT => s.choose(s.step(-1, 0)),
            VK_RIGHT => s.choose(s.step(1, 0)),
            VK_UP => s.choose(s.step(0, -1)),
            VK_DOWN => s.choose(s.step(0, 1)),
            VK_TAB if s.behind.is_none() => {
                let n = s.chips.len();
                s.pick_chip((s.chip + if shift { n - 1 } else { 1 }) % n);
            }
            _ => {}
        }
        Then::Nothing
    });
    done.unwrap_or(Then::Nothing)
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = |s: &Sheet| (lp.0 as i16 as f32 / s.scale, (lp.0 >> 16) as i16 as f32 / s.scale);
    match msg {
        WM_KEYDOWN => {
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
            act(h, Some(key(VIRTUAL_KEY(wp.0 as u16), shift)));
        }
        WM_CHAR => {
            with(|s| {
                let mut q = s.query.clone();
                match char::from_u32(wp.0 as u32) {
                    Some('\u{8}') => drop(q.pop()),
                    // Ctrl+Backspace takes the last word.
                    Some('\u{7f}') => q.truncate(q.trim_end().rfind(' ').map_or(0, |i| i + 1)),
                    Some(c) if !c.is_control() => q.push(c),
                    _ => return,
                }
                s.change(q);
            });
        }
        WM_MOUSEMOVE => {
            with(|s| {
                let (x, y) = at(s);
                if !s.tracking {
                    s.tracking = true;
                    let _ = unsafe {
                        TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: h,
                            dwHoverTime: 0,
                        })
                    };
                }
                let hit = s.hit(x, y);
                if hit != s.hover {
                    s.hover = hit;
                    s.show();
                }
            });
        }
        WM_MOUSELEAVE => {
            with(|s| {
                s.tracking = false;
                s.hover = Hit::None;
                s.show();
            });
        }
        WM_LBUTTONUP => {
            let t = with(|s| {
                let (x, y) = at(s);
                match s.hit(x, y) {
                    Hit::Chip(n) => s.pick_chip(n),
                    Hit::App(n) => return s.open(n),
                    // The shadow around the sheet counts as outside.
                    Hit::None if s.outside(x, y) => return Then::Close,
                    Hit::None => {}
                }
                Then::Nothing
            });
            act(h, t);
        }
        WM_MOUSEWHEEL => {
            with(|s| {
                let turn = (wp.0 >> 16) as i16 as f32 / 120.0;
                s.scroll_to(s.scroll - turn * 90.0);
                s.show();
            });
        }
        WM_TIMER => {
            with(|s| {
                s.caret = !s.caret;
                s.show();
            });
        }
        MSG_NEWS => {
            with(|s| {
                let chosen = s.chosen;
                s.take_apps();
                s.chosen = chosen.filter(|c| *c < s.items.len());
                s.show();
            });
        }
        WM_ACTIVATE if wp.0 & 0xffff == 0 => close(h),
        WM_DESTROY => {
            WINDOW.store(0, Relaxed);
            SHEET.with(|s| s.take());
        }
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    LRESULT(0)
}

pub fn is_open() -> bool {
    WINDOW.load(Relaxed) != 0
}

/// Opens the window, or closes it when it is open already. Returns it when it opened.
pub fn toggle(search: bool) -> Result<Option<HWND>> {
    let open = WINDOW.load(Relaxed);
    if open != 0 {
        close(HWND(open as *mut _));
        return Ok(None);
    }
    unsafe {
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: me,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        });
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let a = mi.rcWork;
        let style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        let h = CreateWindowExW(style, CLASS, w!("Apps"), WS_POPUP, a.left, a.top, 1, 1, None, None, Some(me), None)?;
        let scale = GetDpiForWindow(h).max(96) as f32 / 96.0;
        let room = (a.bottom - a.top) as f32 / scale;
        let full = if search { FIELD + 14.0 + (ROWS + 2) as f32 * ROW } else { H };
        let height = full.min(room - 40.0);
        let win = (((W + 2.0 * SHADOW) * scale) as i32, ((height + 2.0 * SHADOW) * scale) as i32);
        let left = a.left + (a.right - a.left - win.0) / 2;
        let pos = (left, a.top + (a.bottom - a.top - win.1) / if search { 3 } else { 2 });
        let sheet = Surface::from_screen(pos.0, pos.1, win.0, win.1).and_then(|s| Sheet::new(h, scale, height, s, pos, search));
        let sheet = sheet.inspect_err(|_| drop(DestroyWindow(h)))?;
        sheet.show();
        SHEET.with(|s| *s.borrow_mut() = Some(sheet));
        WINDOW.store(h.0 as isize, Relaxed);
        refresh(scale);
        SetTimer(Some(h), BLINK, 530, None);
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        Ok(Some(h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_letter_code_is_undone() {
        assert_eq!(decode("Zvpebfbsg.Cnvag_8jrxlo3q8oojr!Ncc"), "microsoft.paint_8wekyb3d8bbwe!app");
    }

    #[test]
    fn typed_text_is_safe_in_an_address() {
        assert_eq!(escape("a b&c=é"), "a%20b%26c%3D%C3%A9");
    }

    #[test]
    fn better_matches_come_first() {
        assert_eq!(rank("Visual Studio Code", "vis"), Some(0));
        assert_eq!(rank("Visual Studio Code", "code"), Some(1));
        assert_eq!(rank("Visual Studio Code", "tudio"), Some(2));
        assert_eq!(rank("Visual Studio Code", "word"), None);
    }

    #[test]
    fn apps_find_their_category() {
        let kind = |n, id| kind_of(n, id).map(|k| KINDS[k].0);
        assert_eq!(kind("Microsoft Teams", "MSTeams_8wekyb3d8bbwe!MSTeams"), Some("Social"));
        assert_eq!(kind("Terminal", "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"), Some("Developer"));
        assert_eq!(kind("Qwxyz", "a"), None);
    }

    /// Draws the window to files named after APPS_PREVIEW: `cargo test apps_preview -- --ignored`
    #[test]
    #[ignore = "writes pictures for a person to look at"]
    fn apps_preview() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let out = std::env::var("APPS_PREVIEW").unwrap();
        let screen = Surface::new(1170, 1020).unwrap();
        let g = Gfx::new().unwrap();
        let (a, b) = (rgba(0.95, 0.55, 0.35, 1.0), rgba(0.15, 0.25, 0.65, 1.0));
        g.paint(&screen, 1.5, &[], |p| p.fill_gradient(Rect::new(0.0, 0.0, 780.0, 680.0), 0.0, a, b)).unwrap();
        let t = Instant::now();
        refresh(1.5);
        while t.elapsed().as_secs() < 30 {
            std::thread::sleep(Duration::from_millis(100));
            let v = APPS.lock().unwrap();
            if !v.is_empty() && v.iter().filter(|a| a.icon.is_some()).count() * 10 > v.len() * 9 {
                break;
            }
        }
        println!("{} apps ready after {:?}", APPS.lock().unwrap().len(), t.elapsed());
        let mut sheets = [false, true].map(|search| {
            let copy = Surface::new(1170, 1020).unwrap();
            g.paint(&copy, 1.0, screen.pixels(), |_| Ok(())).unwrap();
            Sheet::new(HWND::default(), 1.5, H, copy, (0, 0), search).unwrap()
        });
        for (name, query, n) in [("all", "", 0), ("search", "s", 0), ("spot", "not", 1)] {
            let s = &mut sheets[n];
            s.change(query.into());
            let t = Instant::now();
            s.draw().unwrap();
            println!("{name}: {} shown, drawn in {:?}", s.items.len(), t.elapsed());
            let mut raw = format!("{} {}\n", s.surface.w, s.surface.h).into_bytes();
            raw.extend(s.surface.pixels().iter().flat_map(|p| p.to_le_bytes()));
            std::fs::write(format!("{out}-{name}.raw"), raw).unwrap();
        }
    }
}
