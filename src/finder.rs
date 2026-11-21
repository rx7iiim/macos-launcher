//! The Finder: folder windows in the style of the Mac. It runs as a process of its own, so
//! that nothing in it can take the menu bar down; one process holds every window.

use crate::apps;
use crate::chrome::{self, Light, come_forward};
use crate::art::{self, Style};
use crate::files::{self, Entry, Kind, Place};
use crate::gfx::*;
use crate::popup::{self, Row, row};
use crate::sys;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const CLASS: PCWSTR = w!("MacFinder");
/// Asks for the Apps window instead of a folder.
const APPS: &str = "@apps";
const SEARCH: &str = "@search";
const HOST: PCWSTR = w!("MacFinderHost");

const SIDE: f32 = 200.0;
const BAR: f32 = 52.0;
const FOOT: f32 = 26.0;
const HEAD: f32 = 26.0;
const LINE: f32 = 24.0;
const CELL: (f32, f32) = (112.0, 116.0);
const PICTURE: f32 = 64.0;
const SIDE_ROW: f32 = 28.0;

const MSG_DATA: u32 = WM_APP + 1;
const MSG_EDITED: u32 = WM_APP + 2;
const MSG_DROPPED: u32 = WM_APP + 3;
/// Tells the menu bar program to leave the next Explorer window alone.
pub const MSG_LET_EXPLORER: u32 = WM_APP + 9;
/// Sent to the host when the menu bar quits.
const MSG_LEAVE: u32 = WM_APP + 4;
const RELOAD: usize = 1;

const RENAME_ID: usize = 1;
const SEARCH_ID: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
enum View {
    Icons,
    List,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Col {
    Name,
    Date,
    Size,
    Kind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    None,
    Light(Light),
    Back,
    Forward,
    Icons,
    List,
    Search,
    Side(usize),
    Item(usize),
    Head(Col),
    Thumb,
    /// Empty space among the files.
    Space,
}

/// Things to do once the window state is released, because they may show dialogs.
#[derive(Clone, Debug)]
enum Do {
    Open(Vec<Entry>),
    Window(Place),
    Trash(Vec<String>),
    Verb(Vec<String>, PCSTR),
    Paste(PathBuf),
    Bring(Vec<String>, PathBuf, bool),
    Rename(String, String),
    NewFolder(PathBuf),
    Drag(Vec<String>),
    Menu(POINT, Option<usize>),
    WindowsMenu(Vec<String>, POINT),
    Explorer(String),
    Focus(HWND),
    Remove(HWND),
    Light(Light),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmd {
    Open,
    Explorer,
    Info,
    Rename,
    Duplicate,
    Cut,
    Copy,
    Paste,
    Trash,
    NewFolder,
    More,
    Icons,
    List,
    Hidden,
    Sort(Col),
}

enum News {
    List(u64, std::result::Result<Vec<Entry>, String>),
    Picture(String, Option<(sys::Icon, Style)>),
    Free(u64, u64),
    Changed(u64),
}

struct Want {
    key: String,
    name: String,
    kind: Kind,
    size: i32,
    visit: u64,
}

enum Picture {
    Asked,
    None,
    Ready(sys::Icon, Style),
}

struct Side {
    name: String,
    symbol: char,
    /// A heading when there is no place.
    place: Option<Place>,
}

struct Window {
    hwnd: HWND,
    gfx: Rc<Gfx>,
    folder: Option<Rc<sys::Icon>>,
    surface: Surface,
    scale: f32,
    size: (f32, f32),
    place: Place,
    back: Vec<Place>,
    forward: Vec<Place>,
    all: Vec<Entry>,
    /// Indexes into `all` in the order shown.
    shown: Vec<usize>,
    trouble: Option<String>,
    loading: bool,
    free: Option<u64>,
    /// Positions in `shown`.
    sel: BTreeSet<usize>,
    cursor: Option<usize>,
    anchor: usize,
    view: View,
    sort: (Col, bool),
    hidden: bool,
    scroll: f32,
    hover: Hit,
    down: Hit,
    tracking: bool,
    active: bool,
    dark: bool,
    side: Vec<Side>,
    pictures: HashMap<String, Picture>,
    wants: Sender<Want>,
    visit: Arc<AtomicU64>,
    news: Arc<Mutex<Vec<News>>>,
    query: String,
    search: HWND,
    /// The field, the thing's position, and its path: positions change when a folder does.
    rename: Option<(HWND, usize, String)>,
    brush: HBRUSH,
    font: HFONT,
    typed: (String, Instant),
    press: Option<(f32, f32)>,
    /// A click on one of several selected things picks just that one when released.
    single: Option<usize>,
    band: Option<((f32, f32), (f32, f32), BTreeSet<usize>)>,
    grab: f32,
    drop: Option<Hit>,
    /// Paths to select after the next load, and whether to start renaming.
    next: (Vec<String>, bool),
}

thread_local! {
    static ALL: RefCell<HashMap<isize, Rc<RefCell<Window>>>> = RefCell::default();
    static GFX: RefCell<Option<Rc<Gfx>>> = const { RefCell::new(None) };
    static FOLDER: RefCell<Option<Rc<sys::Icon>>> = const { RefCell::new(None) };
    static QUIET: Cell<bool> = const { Cell::new(false) };
    static LEAVING: Cell<bool> = const { Cell::new(false) };
    /// File operations and dialogs in progress; the process must outlive them.
    static BUSY: Cell<u32> = const { Cell::new(0) };
    static DRAGGED: RefCell<(isize, Vec<String>)> = RefCell::default();
    static DROPPED: RefCell<Vec<Do>> = RefCell::default();
}

/// Runs `f` on a window; skipped when Windows re-enters us during another call.
fn with<R>(h: HWND, f: impl FnOnce(&mut Window) -> R) -> Option<R> {
    let w = ALL.with(|a| a.try_borrow().ok()?.get(&(h.0 as isize)).cloned())?;
    let mut w = w.try_borrow_mut().ok()?;
    Some(f(&mut w))
}

fn symbol_of(kind: Kind, path: &str) -> char {
    let removable = || unsafe { GetDriveTypeW(&HSTRING::from(path)) } == 2;
    match kind {
        Kind::Drive if removable() => '\u{E88E}',
        Kind::Drive => '\u{EDA2}',
        _ => '\u{E8B7}',
    }
}

fn sidebar() -> Vec<Side> {
    let head = |s: &str| Side { name: s.into(), symbol: ' ', place: None };
    let dir = |id, name: &str, symbol| {
        files::known(id)
            .filter(|p| p.is_dir())
            .map(|p| Side { name: name.into(), symbol, place: Some(Place::Dir(p)) })
    };
    let home = files::home();
    let user = home.file_name().map_or("Home".into(), |n| n.to_string_lossy().into_owned());
    let mut v = vec![
        head("Favorites"),
        Side { name: "Applications".into(), symbol: '\u{ECAA}', place: Some(Place::Apps) },
    ];
    v.extend(dir(&FOLDERID_Desktop, "Desktop", '\u{E7F4}'));
    v.extend(dir(&FOLDERID_Documents, "Documents", '\u{E8A5}'));
    v.extend(dir(&FOLDERID_Downloads, "Downloads", '\u{E896}'));
    v.extend(dir(&FOLDERID_Videos, "Movies", '\u{E714}'));
    v.extend(dir(&FOLDERID_Music, "Music", '\u{E8D6}'));
    v.extend(dir(&FOLDERID_Pictures, "Pictures", '\u{E8B9}'));
    v.push(Side { name: user, symbol: '\u{E80F}', place: Some(Place::Dir(home)) });
    v.push(head("Locations"));
    v.extend(dir(&FOLDERID_SkyDrive, "OneDrive", '\u{E753}'));
    v.push(Side { name: "Computer".into(), symbol: '\u{E977}', place: Some(Place::Computer) });
    v.extend(files::drives().into_iter().map(|d| Side {
        symbol: symbol_of(d.kind, &d.path),
        name: d.name,
        place: Some(Place::Dir(d.path.into())),
    }));
    v
}

/// The sign pressed into some folders.
fn sign(path: &str) -> Option<char> {
    let same = |id| files::known(id).is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(path));
    [
        (&FOLDERID_Desktop, '\u{E7F4}'),
        (&FOLDERID_Documents, '\u{E8A5}'),
        (&FOLDERID_Downloads, '\u{E896}'),
        (&FOLDERID_Videos, '\u{E714}'),
        (&FOLDERID_Music, '\u{E8D6}'),
        (&FOLDERID_Pictures, '\u{E8B9}'),
        (&FOLDERID_SkyDrive, '\u{E753}'),
        (&FOLDERID_Profile, '\u{E80F}'),
        (&FOLDERID_ProgramFiles, '\u{ECAA}'),
        (&FOLDERID_ProgramFilesX86, '\u{ECAA}'),
        (&FOLDERID_UserProfiles, '\u{E716}'),
    ]
    .into_iter()
    .find(|(id, _)| same(id))
    .map(|x| x.1)
}

/// Makes pictures off the UI thread, newest request first.
fn painter(wants: Receiver<Want>, visit: Arc<AtomicU64>, news: Arc<Mutex<Vec<News>>>, hwnd: isize) {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let mut todo = Vec::new();
    loop {
        todo.extend(wants.try_iter());
        let w = match todo.pop() {
            Some(w) => w,
            None => match wants.recv() {
                Ok(w) => w,
                Err(_) => return,
            },
        };
        let icon = if w.visit != visit.load(Relaxed) {
            None
        } else if w.kind == Kind::App {
            art::load_app(&w.name, &w.key, w.size)
        } else {
            sys::preview(&w.key, w.size).ok().map(|i| (i, Style::Own))
        };
        tell(&news, hwnd, News::Picture(w.key, icon));
    }
}

fn tell(news: &Mutex<Vec<News>>, hwnd: isize, n: News) {
    news.lock().unwrap().push(n);
    let _ = unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), MSG_DATA, WPARAM(0), LPARAM(0)) };
}

/// Reports changes in a folder until the window goes elsewhere.
fn watch(dir: PathBuf, n: u64, visit: Arc<AtomicU64>, news: Arc<Mutex<Vec<News>>>, hwnd: isize) {
    let what = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE;
    unsafe {
        let Ok(h) = FindFirstChangeNotificationW(&HSTRING::from(dir.as_path()), false, what) else { return };
        while visit.load(Relaxed) == n {
            if WaitForSingleObject(h, 500) == WAIT_OBJECT_0 {
                tell(&news, hwnd, News::Changed(n));
                std::thread::sleep(std::time::Duration::from_millis(300));
                if FindNextChangeNotification(h).is_err() {
                    break;
                }
            }
        }
        let _ = FindCloseChangeNotification(h);
    }
}

struct Look {
    paper: Color,
    side: Color,
    bar: Color,
    ink: Color,
    rule: Color,
    stripe: Color,
    accent: Color,
}

fn look(dark: bool) -> Look {
    let g = |v: f32| rgba(v, v, v, 1.0);
    if dark {
        Look {
            paper: g(0.118),
            side: rgba(0.165, 0.168, 0.176, 1.0),
            bar: g(0.150),
            ink: rgba(1.0, 1.0, 1.0, 0.87),
            rule: rgba(1.0, 1.0, 1.0, 0.09),
            stripe: rgba(1.0, 1.0, 1.0, 0.035),
            accent: rgba(0.0, 0.345, 0.816, 1.0),
        }
    } else {
        Look {
            paper: g(1.0),
            side: rgba(0.925, 0.927, 0.937, 1.0),
            bar: g(0.975),
            ink: rgba(0.0, 0.0, 0.0, 0.85),
            rule: rgba(0.0, 0.0, 0.0, 0.10),
            stripe: rgba(0.0, 0.0, 0.0, 0.03),
            accent: rgba(0.0, 0.388, 0.882, 1.0),
        }
    }
}

fn faded(c: Color, k: f32) -> Color {
    Color { a: c.a * k, ..c }
}

/// Columns and the width of each, for icons in a space `w` wide.
fn grid(w: f32) -> (usize, f32) {
    let n = ((w - 24.0) / CELL.0).floor().max(1.0);
    (n as usize, (w - 24.0) / n)
}

/// Left edge and width of each column of the list.
fn columns(w: f32) -> [(Col, f32, f32); 4] {
    let (kind, size, date) = (w * 0.18, 84.0, 176.0);
    let name = (w - 16.0 - kind - size - date).max(120.0);
    let x = 8.0;
    [
        (Col::Name, x, name),
        (Col::Date, x + name, date),
        (Col::Size, x + name + date, size),
        (Col::Kind, x + name + date + size, kind),
    ]
}

fn compare(a: &Entry, b: &Entry, (col, down): (Col, bool)) -> std::cmp::Ordering {
    let name = || files::natural(&a.name, &b.name);
    let o = match col {
        Col::Name => name(),
        Col::Date => a.time.cmp(&b.time).then_with(name),
        Col::Size => a.size.cmp(&b.size).then_with(name),
        Col::Kind => a.describe().cmp(&b.describe()).then_with(name),
    };
    b.is_dir().cmp(&a.is_dir()).then(if down { o.reverse() } else { o })
}

impl Window {
    fn new(hwnd: HWND, place: Place) -> Result<Self> {
        let gfx = match GFX.with(|g| g.borrow().clone()) {
            Some(g) => g,
            None => {
                let g = Rc::new(Gfx::new()?);
                GFX.with(|c| *c.borrow_mut() = Some(g.clone()));
                g
            }
        };
        let folder = FOLDER.with(|f| {
            let mut f = f.borrow_mut();
            if f.is_none() {
                *f = sys::own_picture("Folder").and_then(|p| sys::picture(&p, 128).ok()).map(Rc::new);
            }
            f.clone()
        });
        let (wants, rx) = channel();
        let visit = Arc::new(AtomicU64::new(0));
        let news = Arc::new(Mutex::new(Vec::new()));
        let (v, n, h) = (visit.clone(), news.clone(), hwnd.0 as isize);
        std::thread::spawn(move || painter(rx, v, n, h));
        let note = std::fs::read_to_string(note()).unwrap_or_default();
        let mut w = Self {
            hwnd,
            gfx,
            folder,
            surface: Surface::new(1, 1)?,
            scale: unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0,
            size: (1.0, 1.0),
            place,
            back: Vec::new(),
            forward: Vec::new(),
            all: Vec::new(),
            shown: Vec::new(),
            trouble: None,
            loading: false,
            free: None,
            sel: BTreeSet::new(),
            cursor: None,
            anchor: 0,
            view: if note.contains("list") { View::List } else { View::Icons },
            sort: (Col::Name, false),
            hidden: note.contains("hidden"),
            scroll: 0.0,
            hover: Hit::None,
            down: Hit::None,
            tracking: false,
            active: false,
            dark: sys::dark_mode(),
            side: sidebar(),
            pictures: HashMap::new(),
            wants,
            visit,
            news,
            query: String::new(),
            search: HWND::default(),
            rename: None,
            brush: HBRUSH::default(),
            font: HFONT::default(),
            typed: (String::new(), Instant::now()),
            press: None,
            single: None,
            band: None,
            grab: 0.0,
            drop: None,
            next: (Vec::new(), false),
        };
        w.dress();
        Ok(w)
    }

    /// Makes the font and colours for the text fields.
    fn dress(&mut self) {
        unsafe {
            for o in [HGDIOBJ::from(self.brush), HGDIOBJ::from(self.font)] {
                if !o.is_invalid() {
                    let _ = DeleteObject(o);
                }
            }
            self.brush = CreateSolidBrush(self.field_colour());
            self.font = CreateFontW(
                -(12.0 * self.scale).round() as i32,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI Variable Text"),
            );
            if !self.search.is_invalid() {
                SendMessageW(self.search, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            }
        }
    }

    fn field_colour(&self) -> COLORREF {
        COLORREF(if self.dark { 0x2f2f2f } else { 0xffffff })
    }

    fn save_note(&self) {
        let view = if self.view == View::List { "list" } else { "icons" };
        let _ = std::fs::write(note(), format!("{view}{}", if self.hidden { " hidden" } else { "" }));
    }

    fn redraw(&self) {
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    // ---- Places -------------------------------------------------------------------------

    fn go(&mut self, place: Place) {
        if place == self.place {
            return self.load();
        }
        self.back.push(std::mem::replace(&mut self.place, place));
        self.forward.clear();
        self.arrive();
    }

    fn step(&mut self, back: bool) {
        let from = if back { &mut self.back } else { &mut self.forward };
        let Some(p) = from.pop() else { return };
        // Going back shows where one came from.
        let left = std::mem::replace(&mut self.place, p);
        if let (true, Place::Dir(p)) = (back, &left) {
            self.next = (vec![p.to_string_lossy().into()], false);
        }
        if back { self.forward.push(left) } else { self.back.push(left) }
        self.arrive();
    }

    fn up(&mut self) {
        if let Some(p) = self.place.up() {
            let from = self.place.text();
            self.go(p);
            self.next = (vec![from], false);
        }
    }

    fn arrive(&mut self) {
        self.clear_search();
        self.drop_rename();
        self.all.clear();
        self.shown.clear();
        self.sel.clear();
        self.cursor = None;
        self.scroll = 0.0;
        self.free = None;
        self.hover = Hit::None;
        if self.pictures.len() > 3000 {
            self.pictures.clear();
        }
        self.pictures.retain(|_, p| !matches!(p, Picture::Asked));
        self.load();
    }

    fn load(&mut self) {
        let n = self.visit.fetch_add(1, Relaxed) + 1;
        self.loading = true;
        // Requests of the earlier visit are dropped, so ask again.
        self.pictures.retain(|_, p| !matches!(p, Picture::Asked));
        let title = HSTRING::from(self.place.title());
        let _ = unsafe { SetWindowTextW(self.hwnd, &title) };
        let (place, visit, news, h) = (self.place.clone(), self.visit.clone(), self.news.clone(), self.hwnd.0 as isize);
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            // Start watching first, so nothing slips in between.
            if let Place::Dir(d) = &place {
                let (d, visit, news) = (d.clone(), visit.clone(), news.clone());
                std::thread::spawn(move || watch(d, n, visit, news, h));
            }
            let all = files::list(&place, || visit.load(Relaxed) != n);
            tell(&news, h, News::List(n, all));
            if let Place::Dir(d) | Place::Found(d, _) = &place
                && let Some((free, _)) = files::space(d)
            {
                tell(&news, h, News::Free(n, free));
            }
        });
        self.redraw();
    }

    fn read_news(&mut self) -> Option<Do> {
        let mut then = None;
        let news = std::mem::take(&mut *self.news.lock().unwrap());
        let now = self.visit.load(Relaxed);
        for n in news {
            match n {
                News::List(v, all) if v == now => {
                    self.loading = false;
                    let keep = self.chosen().into_iter().map(|e| e.path).collect::<Vec<_>>();
                    (self.all, self.trouble) = match all {
                        Ok(a) => (a, None),
                        Err(e) => (Vec::new(), Some(e)),
                    };
                    let (next, edit) = std::mem::take(&mut self.next);
                    self.arrange(if next.is_empty() { &keep } else { &next });
                    if !next.is_empty()
                        && let Some(i) = self.sel.first().copied()
                    {
                        self.reveal(i);
                        if edit {
                            then = self.start_rename();
                        }
                    }
                }
                News::Picture(key, icon) => {
                    let p = icon.map_or(Picture::None, |i| Picture::Ready(i.0, i.1));
                    self.pictures.insert(key, p);
                }
                News::Free(v, free) if v == now => self.free = Some(free),
                News::Changed(v) if v == now => unsafe {
                    // Pictures of files that changed are made again.
                    SetTimer(Some(self.hwnd), RELOAD, 200, None);
                },
                _ => {}
            }
        }
        self.redraw();
        then
    }

    /// Sorts and filters, keeping the things at these paths selected.
    fn arrange(&mut self, keep: &[String]) {
        self.drop_rename();
        let q = self.query.to_lowercase();
        let mut v: Vec<usize> = (0..self.all.len())
            .filter(|i| (self.hidden || !self.all[*i].hidden) && (q.is_empty() || self.all[*i].name.to_lowercase().contains(&q)))
            .collect();
        v.sort_by(|a, b| compare(&self.all[*a], &self.all[*b], self.sort));
        self.shown = v;
        let wanted = |i: &usize| keep.iter().any(|k| k.eq_ignore_ascii_case(&self.all[self.shown[*i]].path));
        self.sel = if keep.is_empty() { BTreeSet::new() } else { (0..self.shown.len()).filter(wanted).collect() };
        self.cursor = self.sel.first().copied();
        self.anchor = self.cursor.unwrap_or(0);
        self.set_scroll(self.scroll);
        self.redraw();
    }

    fn rearrange(&mut self) {
        let keep: Vec<String> = self.chosen().into_iter().map(|e| e.path).collect();
        self.arrange(&keep);
    }

    fn entry(&self, i: usize) -> &Entry {
        &self.all[self.shown[i]]
    }

    fn chosen(&self) -> Vec<Entry> {
        self.sel.iter().filter(|i| **i < self.shown.len()).map(|i| self.entry(*i).clone()).collect()
    }

    /// Paths of the selected files; apps in the Applications list are not files.
    fn chosen_files(&self) -> Vec<String> {
        if matches!(self.place, Place::Apps | Place::Computer) {
            return Vec::new();
        }
        self.chosen().into_iter().map(|e| e.path).collect()
    }

    // ---- Geometry -----------------------------------------------------------------------

    /// The space the files are drawn in.
    fn area(&self) -> Rect {
        let top = BAR + if self.view == View::List { HEAD } else { 0.0 };
        Rect::new(SIDE, top, (self.size.0 - SIDE).max(1.0), (self.size.1 - top - FOOT).max(1.0))
    }

    fn content(&self) -> f32 {
        let n = self.shown.len();
        match self.view {
            View::Icons => n.div_ceil(grid(self.area().w).0) as f32 * CELL.1 + 24.0,
            View::List => n as f32 * LINE + 8.0,
        }
    }

    /// Where a thing is drawn, scrolled.
    fn cell(&self, i: usize) -> Rect {
        let a = self.area();
        match self.view {
            View::Icons => {
                let (n, w) = grid(a.w);
                let (c, r) = ((i % n) as f32, (i / n) as f32);
                Rect::new(a.x + 12.0 + c * w, a.y + 12.0 + r * CELL.1 - self.scroll, w, CELL.1)
            }
            View::List => Rect::new(a.x + 8.0, a.y + 2.0 + i as f32 * LINE - self.scroll, a.w - 16.0, LINE),
        }
    }

    fn icon_box(&self, i: usize) -> Rect {
        let c = self.cell(i);
        match self.view {
            View::Icons => Rect::new(c.x + (c.w - PICTURE) / 2.0, c.y + 6.0, PICTURE, PICTURE),
            View::List => Rect::new(c.x + 8.0, c.y + 3.0, 18.0, 18.0),
        }
    }

    fn label_box(&self, i: usize) -> Rect {
        let c = self.cell(i);
        match self.view {
            View::Icons => Rect::new(c.x + 5.0, c.y + PICTURE + 14.0, c.w - 10.0, 33.0),
            View::List => {
                let (_, _, w) = columns(self.area().w)[0];
                Rect::new(c.x + 32.0, c.y, w - 40.0, LINE)
            }
        }
    }

    /// The things that can be seen now.
    fn seen(&self) -> std::ops::Range<usize> {
        let (a, n) = (self.area(), self.shown.len());
        let (per, h, pad) = match self.view {
            View::Icons => (grid(a.w).0, CELL.1, 12.0),
            View::List => (1, LINE, 2.0),
        };
        let first = ((self.scroll - pad) / h).floor().max(0.0) as usize * per;
        let last = (((self.scroll + a.h - pad) / h).ceil().max(0.0) as usize * per).min(n);
        first.min(last)..last
    }

    fn set_scroll(&mut self, y: f32) {
        self.scroll = y.min(self.content() - self.area().h).max(0.0);
    }

    fn reveal(&mut self, i: usize) {
        let (c, a) = (self.cell(i), self.area());
        if c.y < a.y {
            self.set_scroll(self.scroll + c.y - a.y - 8.0);
        } else if c.y + c.h > a.y + a.h {
            self.set_scroll(self.scroll + c.y + c.h - a.y - a.h + 8.0);
        }
    }

    fn thumb(&self) -> Option<Rect> {
        let (a, all) = (self.area(), self.content());
        if all <= a.h {
            return None;
        }
        let h = (a.h * a.h / all).max(30.0);
        let y = a.y + (a.h - h) * self.scroll / (all - a.h);
        Some(Rect::new(a.x + a.w - 11.0, y + 2.0, 8.0, h - 4.0))
    }

    fn side_box(&self, i: usize) -> Rect {
        // The second heading stands a little lower.
        let gap = if self.side[..=i].iter().filter(|s| s.place.is_none()).count() > 1 { 10.0 } else { 0.0 };
        Rect::new(10.0, BAR + i as f32 * SIDE_ROW + gap, SIDE - 20.0, SIDE_ROW)
    }

    fn search_box(&self) -> Rect {
        let w = (self.size.0 - SIDE - 420.0).clamp(110.0, 190.0);
        Rect::new(self.size.0 - w - 14.0, 12.0, w, 28.0)
    }

    fn view_box(&self, list: bool) -> Rect {
        let x = self.search_box().x - 84.0;
        Rect::new(if list { x + 35.0 } else { x }, 12.0, 35.0, 28.0)
    }

    fn hit(&self, x: f32, y: f32) -> Hit {
        if let Some(l) = chrome::light_at(x, y) {
            return Hit::Light(l);
        }
        for (r, h) in [
            (Rect::new(SIDE + 12.0, 12.0, 28.0, 28.0), Hit::Back),
            (Rect::new(SIDE + 40.0, 12.0, 28.0, 28.0), Hit::Forward),
            (self.view_box(false), Hit::Icons),
            (self.view_box(true), Hit::List),
            (self.search_box(), Hit::Search),
        ] {
            if r.contains(x, y) {
                return h;
            }
        }
        if x < SIDE {
            let found = (0..self.side.len()).find(|i| self.side[*i].place.is_some() && self.side_box(*i).contains(x, y));
            return found.map_or(Hit::None, Hit::Side);
        }
        if self.view == View::List && (BAR..BAR + HEAD).contains(&y) {
            let c = columns(self.area().w);
            return c.iter().find(|c| (c.1..c.1 + c.2).contains(&(x - SIDE))).map_or(Hit::None, |c| Hit::Head(c.0));
        }
        let a = self.area();
        if !a.contains(x, y) {
            return Hit::None;
        }
        if self.thumb().is_some() && x >= a.x + a.w - 13.0 {
            return Hit::Thumb;
        }
        self.seen().find(|i| self.touches(*i, Rect::new(x, y, 0.1, 0.1))).map_or(Hit::Space, Hit::Item)
    }

    /// Whether a thing's picture or name, not the space around them, meets `r`.
    fn touches(&self, i: usize, r: Rect) -> bool {
        let meets = |b: Rect| r.x < b.x + b.w && b.x < r.x + r.w && r.y < b.y + b.h && b.y < r.y + r.h;
        match self.view {
            View::List => meets(self.cell(i)),
            View::Icons => {
                let l = self.label_box(i);
                let w = (self.gfx.measure(&self.entry(i).name, 12.0, false) + 12.0).min(l.w);
                let b = self.icon_box(i);
                meets(Rect::new(b.x - 4.0, b.y - 4.0, b.w + 8.0, b.h + 12.0))
                    || meets(Rect::new(l.x + (l.w - w) / 2.0, l.y, w, if w >= l.w { l.h } else { 17.0 }))
            }
        }
    }

    /// The folder that something dropped here would go into.
    fn folder_at(&self, h: Hit) -> Option<PathBuf> {
        match h {
            Hit::Item(i) if self.entry(i).is_dir() => Some(self.entry(i).path.clone().into()),
            Hit::Side(i) => match &self.side[i].place {
                Some(Place::Dir(p)) => Some(p.clone()),
                _ => None,
            },
            Hit::Item(_) | Hit::Space => self.place.dir().map(Path::to_path_buf),
            _ => None,
        }
    }

    // ---- Drawing ------------------------------------------------------------------------

    fn ask(&mut self) {
        // One size serves both views, so switching does not flicker.
        let size = (PICTURE * self.scale).round() as i32;
        let visit = self.visit.load(Relaxed);
        for i in self.seen() {
            let e = &self.all[self.shown[i]];
            if matches!(e.kind, Kind::App | Kind::Picture) && !self.pictures.contains_key(&e.path) {
                self.pictures.insert(e.path.clone(), Picture::Asked);
                let _ = self.wants.send(Want { key: e.path.clone(), name: e.name.clone(), kind: e.kind, size, visit });
            }
        }
    }

    fn picture(&self, p: &Painter, e: &Entry, r: Rect) -> Result<()> {
        let k = r.w / 64.0;
        match (e.kind, self.pictures.get(&e.path)) {
            (Kind::Folder, _) => {
                match &self.folder {
                    Some(f) => p.image(&f.px, f.w, f.h, r, if e.hidden { 0.5 } else { 1.0 })?,
                    None => p.fill(Rect::new(r.x, r.y + 8.0 * k, r.w, r.h - 16.0 * k), 6.0 * k, rgba(0.36, 0.67, 0.93, 1.0)),
                }
                if let Some(s) = sign(&e.path) {
                    let at = Rect::new(r.x, r.y + 7.0 * k, r.w, r.h);
                    p.symbol(s, at, 23.0 * k, rgba(0.09, 0.38, 0.67, 0.85))?;
                }
                Ok(())
            }
            (Kind::Drive, _) => {
                let b = Rect::new(r.x + 5.0 * k, r.y + 9.0 * k, 54.0 * k, 46.0 * k);
                p.fill_gradient(b, 7.0 * k, rgba(0.90, 0.91, 0.93, 1.0), rgba(0.62, 0.64, 0.68, 1.0))?;
                let front = Rect::new(b.x, b.y + 32.0 * k, b.w, 14.0 * k);
                p.fill_gradient(front, 6.0 * k, rgba(0.42, 0.44, 0.48, 1.0), rgba(0.28, 0.29, 0.33, 1.0))?;
                p.dot(b.x + b.w - 8.0 * k, front.y + 7.0 * k, 1.8 * k, rgba(0.35, 0.85, 0.45, 1.0));
                Ok(())
            }
            (Kind::App, Some(Picture::Ready(c, style))) => art::app(p, c, *style, r),
            (Kind::App, _) => art::white_tile(p, r),
            (_, Some(Picture::Ready(c, _))) => {
                let f = (r.w / c.w as f32).min(r.h / c.h as f32);
                let (w, h) = (c.w as f32 * f, c.h as f32 * f);
                let b = Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h);
                p.image_rounded(&c.px, c.w, c.h, b, 2.5 * k)?;
                p.stroke(b, 2.5 * k, 0.6, rgba(0.5, 0.5, 0.5, 0.45));
                Ok(())
            }
            _ => paper(p, r, &files::extension(&e.name).to_uppercase()),
        }
    }

    fn paint(&mut self) -> Result<()> {
        self.ask();
        let l = look(self.dark);
        let (w, h) = self.size;
        let a = self.area();
        let live = if self.active { 1.0 } else { 0.5 };
        self.gfx.paint(&self.surface, self.scale, &[], |p| {
            p.fill(Rect::new(0.0, 0.0, w, h), 0.0, l.paper);
            p.clipped(a, || self.paint_files(p, &l))?;
            if let Some(t) = self.thumb() {
                let k = if matches!(self.hover, Hit::Thumb) || self.down == Hit::Thumb { 0.5 } else { 0.28 };
                p.fill(t, 4.0, faded(l.ink, k));
            }
            // Toolbar.
            p.fill(Rect::new(SIDE, 0.0, w - SIDE, BAR), 0.0, l.bar);
            p.fill(Rect::new(SIDE, BAR - 1.0, w - SIDE, 1.0), 0.0, l.rule);
            for (r, s, hit, on) in [
                (Rect::new(SIDE + 12.0, 12.0, 28.0, 28.0), '\u{E76B}', Hit::Back, !self.back.is_empty()),
                (Rect::new(SIDE + 40.0, 12.0, 28.0, 28.0), '\u{E76C}', Hit::Forward, !self.forward.is_empty()),
            ] {
                if on && self.hover == hit {
                    p.fill(r, 6.0, faded(l.ink, 0.08));
                }
                p.symbol(s, r, 14.0, faded(l.ink, if on { 0.8 * live } else { 0.25 }))?;
            }
            let (icons, list, search) = (self.view_box(false), self.view_box(true), self.search_box());
            let title = Rect::new(SIDE + 80.0, 0.0, icons.x - SIDE - 90.0, BAR);
            p.put(&p.fit(&self.place.title(), title, 15.0, 700, Align::Left, 1)?, faded(l.ink, live));
            p.fill(Rect::new(icons.x, icons.y, 70.0, 28.0), 7.0, faded(l.ink, 0.06));
            for (r, s, v) in [(icons, '\u{F0E2}', View::Icons), (list, '\u{E8FD}', View::List)] {
                if self.view == v {
                    p.fill(r, 7.0, faded(l.ink, 0.13));
                }
                p.symbol(s, r, 14.0, faded(l.ink, 0.8 * live))?;
            }
            let field = if self.dark { rgba(0.184, 0.184, 0.184, 1.0) } else { rgba(1.0, 1.0, 1.0, 1.0) };
            p.fill(search, 7.0, field);
            p.stroke(search, 7.0, 1.0, faded(l.ink, 0.14));
            p.symbol('\u{E721}', Rect::new(search.x + 5.0, search.y, 20.0, search.h), 12.0, faded(l.ink, 0.6))?;
            if self.query.is_empty() {
                let r = Rect::new(search.x + 28.0, search.y - 0.5, search.w - 32.0, search.h);
                p.put(&p.fit("Search", r, 12.5, 400, Align::Left, 1)?, faded(l.ink, 0.42));
            }
            // Status line.
            p.fill(Rect::new(SIDE, h - FOOT, w - SIDE, FOOT), 0.0, l.bar);
            p.fill(Rect::new(SIDE, h - FOOT, w - SIDE, 1.0), 0.0, l.rule);
            let r = Rect::new(SIDE + 10.0, h - FOOT, w - SIDE - 20.0, FOOT);
            p.put(&p.fit(&self.status(), r, 11.0, 400, Align::Center, 1)?, faded(l.ink, 0.65));
            if self.view == View::List {
                self.paint_head(p, &l)?;
            }
            self.paint_side(p, &l, h)
        })
    }

    fn status(&self) -> String {
        if self.loading && self.all.is_empty() {
            return if matches!(self.place, Place::Found(..)) { "Searching…" } else { "Loading…" }.into();
        }
        let n = self.shown.len();
        let mut s = match self.sel.len() {
            0 if n == 1 => "1 item".into(),
            0 => format!("{n} items"),
            k => format!("{k} of {n} selected"),
        };
        if let Some(f) = self.free {
            s += &format!(", {} available", files::size_text(f));
        }
        s
    }

    fn paint_side(&self, p: &Painter, l: &Look, h: f32) -> Result<()> {
        p.fill(Rect::new(0.0, 0.0, SIDE, h), 0.0, l.side);
        p.fill(Rect::new(SIDE - 1.0, 0.0, 1.0, h), 0.0, l.rule);
        let light = |h: Hit| if let Hit::Light(l) = h { Some(l) } else { None };
        chrome::draw_lights(p, self.active, light(self.hover).is_some(), light(self.down), faded(l.ink, 0.22))?;
        let blue = if self.dark { rgba(0.04, 0.52, 1.0, 1.0) } else { rgba(0.0, 0.478, 1.0, 1.0) };
        let live = if self.active { 1.0 } else { 0.6 };
        for (i, s) in self.side.iter().enumerate() {
            let r = self.side_box(i);
            let Some(place) = &s.place else {
                let r = Rect::new(r.x + 8.0, r.y + 4.0, r.w - 8.0, r.h - 4.0);
                p.put(&p.fit(&s.name, r, 11.0, 700, Align::Left, 1)?, faded(l.ink, 0.45));
                continue;
            };
            if self.drop == Some(Hit::Side(i)) {
                p.fill(r, 6.0, l.accent);
            } else if *place == self.place {
                p.fill(r, 6.0, faded(l.ink, 0.12));
            }
            p.symbol(s.symbol, Rect::new(r.x + 6.0, r.y, 22.0, r.h), 15.0, faded(blue, live))?;
            let t = Rect::new(r.x + 34.0, r.y - 0.5, r.w - 38.0, r.h);
            p.put(&p.fit(&s.name, t, 13.0, 400, Align::Left, 1)?, faded(l.ink, live));
        }
        Ok(())
    }

    fn paint_files(&self, p: &Painter, l: &Look) -> Result<()> {
        let a = self.area();
        if matches!(self.drop, Some(Hit::Space)) {
            p.stroke(Rect::new(a.x + 1.5, a.y + 1.5, a.w - 3.0, a.h - 3.0), 4.0, 3.0, l.accent);
        }
        if self.shown.is_empty() && !self.loading {
            let text = match &self.trouble {
                Some(t) => t.as_str(),
                None if self.query.is_empty() && !matches!(self.place, Place::Found(..)) => "",
                None => "No Results",
            };
            p.put(&p.fit(text, a, 15.0, 600, Align::Center, 1)?, faded(l.ink, 0.45));
            return Ok(());
        }
        let white = rgba(1.0, 1.0, 1.0, 1.0);
        let editing = self.rename.as_ref().map(|r| r.1);
        for i in self.seen() {
            let e = self.entry(i);
            let on = self.sel.contains(&i) || self.drop == Some(Hit::Item(i));
            let (b, t) = (self.icon_box(i), self.label_box(i));
            let strong = if self.active { l.accent } else { faded(l.ink, 0.18) };
            let ink = if on && self.active { white } else { faded(l.ink, if e.hidden { 0.55 } else { 1.0 }) };
            match self.view {
                View::Icons => {
                    if on {
                        p.fill(Rect::new(b.x - 6.0, b.y - 5.0, b.w + 12.0, b.h + 10.0), 7.0, faded(l.ink, 0.12));
                    }
                    self.picture(p, e, b)?;
                    if editing != Some(i) {
                        let f = p.fit(&e.name, t, 12.0, 400, Align::Center, 2)?;
                        if on {
                            let g = f.bounds;
                            p.fill(Rect::new(g.x - 5.0, g.y - 0.5, g.w + 10.0, g.h + 1.5), 4.0, strong);
                        }
                        p.put(&f, ink);
                    }
                }
                View::List => {
                    let c = self.cell(i);
                    if on {
                        p.fill(c, 5.0, strong);
                    } else if i % 2 == 1 {
                        p.fill(c, 5.0, l.stripe);
                    }
                    self.picture(p, e, b)?;
                    if editing != Some(i) {
                        p.put(&p.fit(&e.name, t, 12.5, 400, Align::Left, 1)?, ink);
                    }
                    let faint = if on && self.active { faded(white, 0.85) } else { faded(l.ink, 0.6) };
                    for (col, x, w) in &columns(a.w)[1..] {
                        let r = Rect::new(a.x + x + 6.0, c.y, w - 12.0, LINE);
                        let (s, align) = match col {
                            Col::Date => (files::time_text(e.time), Align::Left),
                            Col::Size if e.kind == Kind::Folder || matches!(self.place, Place::Apps) => ("--".into(), Align::Right),
                            Col::Size => (files::size_text(e.size), Align::Right),
                            _ => (e.describe(), Align::Left),
                        };
                        p.put(&p.fit(&s, r, 12.0, 400, align, 1)?, faint);
                    }
                }
            }
        }
        if let Some((from, to, _)) = &self.band {
            let r = band(*from, *to);
            p.fill(r, 0.0, faded(l.ink, 0.08));
            p.stroke(r, 0.0, 1.0, faded(l.ink, 0.35));
        }
        Ok(())
    }

    fn paint_head(&self, p: &Painter, l: &Look) -> Result<()> {
        let w = self.area().w;
        p.fill(Rect::new(SIDE, BAR, w, HEAD), 0.0, l.paper);
        p.fill(Rect::new(SIDE, BAR + HEAD - 1.0, w, 1.0), 0.0, l.rule);
        for (col, x, w) in columns(w) {
            let name = match col {
                Col::Name => "Name",
                Col::Date => "Date Modified",
                Col::Size => "Size",
                Col::Kind => "Kind",
            };
            let mine = self.sort.0 == col;
            if col != Col::Name {
                p.fill(Rect::new(SIDE + x, BAR + 6.0, 1.0, HEAD - 12.0), 0.0, l.rule);
            }
            let r = Rect::new(SIDE + x + 6.0, BAR, w - 22.0, HEAD);
            let weight = if mine { 700 } else { 400 };
            p.put(&p.fit(name, r, 11.5, weight, Align::Left, 1)?, faded(l.ink, if mine { 0.9 } else { 0.65 }));
            if mine {
                let s = if self.sort.1 { '\u{E70D}' } else { '\u{E70E}' };
                p.symbol(s, Rect::new(SIDE + x + w - 18.0, BAR, 14.0, HEAD), 8.0, faded(l.ink, 0.6))?;
            }
        }
        Ok(())
    }

    // ---- Text fields --------------------------------------------------------------------

    fn field(&self, id: usize, r: Rect, style: u32, text: &str) -> Result<HWND> {
        let s = |v: f32| (v * self.scale).round() as i32;
        unsafe {
            let me: HINSTANCE = GetModuleHandleW(None)?.into();
            let h = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                &HSTRING::from(text),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32 | style),
                s(r.x),
                s(r.y),
                s(r.w),
                s(r.h),
                Some(self.hwnd),
                Some(HMENU(id as *mut _)),
                Some(me),
                None,
            )?;
            SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            let _ = SetWindowSubclass(h, Some(field_proc), id, 0);
            Ok(h)
        }
    }

    fn start_rename(&mut self) -> Option<Do> {
        let i = self.sel.first().copied().filter(|_| self.sel.len() == 1)?;
        if self.rename.is_some() || self.chosen_files().is_empty() {
            return None;
        }
        self.reveal(i);
        let (name, folder) = (self.entry(i).name.clone(), self.entry(i).is_dir());
        let mut r = self.label_box(i);
        if self.view == View::Icons {
            r.h = 18.0;
        } else {
            r = Rect::new(r.x - 3.0, r.y + 3.0, r.w, 18.0);
        }
        let style = if self.view == View::Icons { ES_CENTER as u32 } else { 0 };
        let h = self.field(RENAME_ID, r, style | WS_BORDER.0, &name).ok()?;
        // Leave the ending alone, as the Mac does.
        let ending = files::extension(&name).len();
        let stem = if folder || ending == 0 { name.as_str() } else { &name[..name.len() - ending - 1] };
        let n = stem.encode_utf16().count();
        unsafe { SendMessageW(h, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(n as isize))) };
        self.rename = Some((h, i, self.entry(i).path.clone()));
        self.redraw();
        Some(Do::Focus(h))
    }

    fn end_rename(&mut self, keep: bool) -> Vec<Do> {
        let Some((h, _, path)) = self.rename.take() else { return Vec::new() };
        let text = text_of(h);
        self.redraw();
        let mut v = vec![Do::Remove(h)];
        let new = text.trim();
        let old = Path::new(&path).file_name().unwrap_or_default().to_string_lossy();
        if keep && !new.is_empty() && new != old {
            v.push(Do::Rename(path, new.into()));
        }
        v
    }

    fn drop_rename(&mut self) {
        if let Some((h, ..)) = self.rename.take() {
            self.remove_soon(h);
        }
    }

    /// Destroying a field right here would call back into this window.
    fn remove_soon(&self, field: HWND) {
        let _ = unsafe { PostMessageW(Some(self.hwnd), MSG_EDITED, WPARAM(3), LPARAM(field.0 as isize)) };
    }

    fn start_search(&mut self) -> Option<Do> {
        if self.search.is_invalid() {
            let b = self.search_box();
            self.search = self.field(SEARCH_ID, Rect::new(b.x + 27.0, b.y + 6.0, b.w - 34.0, 17.0), 0, "").ok()?;
        }
        Some(Do::Focus(self.search))
    }

    fn clear_search(&mut self) {
        self.query.clear();
        let h = std::mem::take(&mut self.search);
        if !h.is_invalid() {
            self.remove_soon(h);
        }
    }

    // ---- Commands -----------------------------------------------------------------------

    fn open(&mut self) -> Option<Do> {
        let v = self.chosen();
        match v.as_slice() {
            [] => None,
            [e] if e.is_dir() => {
                self.go(Place::Dir(e.path.clone().into()));
                None
            }
            _ => Some(Do::Open(v)),
        }
    }

    fn set_view(&mut self, v: View) {
        self.view = v;
        self.scroll = 0.0;
        if let Some(i) = self.cursor {
            self.reveal(i);
        }
        self.save_note();
        self.redraw();
    }

    fn sort_by(&mut self, c: Col) {
        // Newest and largest come first.
        self.sort = if self.sort.0 == c { (c, !self.sort.1) } else { (c, matches!(c, Col::Date | Col::Size)) };
        self.rearrange();
    }

    fn command(&mut self, c: Cmd, at: POINT) -> Option<Do> {
        let files = self.chosen_files();
        let some = |d: Do| (!files.is_empty()).then_some(d);
        let here = self.place.dir().map(Path::to_path_buf);
        match c {
            Cmd::Open => return self.open(),
            Cmd::Explorer => {
                let one = self.chosen().into_iter().find(|e| e.is_dir()).map(|e| e.path);
                return Some(Do::Explorer(one.unwrap_or_else(|| self.place.text())));
            }
            Cmd::Info if files.is_empty() => return here.map(|p| Do::Verb(vec![p.to_string_lossy().into()], s!("properties"))),
            Cmd::Info => return some(Do::Verb(files.clone(), s!("properties"))),
            Cmd::Copy => return some(Do::Verb(files.clone(), s!("copy"))),
            Cmd::Cut => return some(Do::Verb(files.clone(), s!("cut"))),
            Cmd::Trash => return some(Do::Trash(files.clone())),
            Cmd::Duplicate => return here.and_then(|h| some(Do::Bring(files.clone(), h, false))),
            Cmd::Paste => return here.map(Do::Paste),
            Cmd::NewFolder => return here.map(Do::NewFolder),
            Cmd::Rename => return self.start_rename(),
            Cmd::More => return some(Do::WindowsMenu(files.clone(), at)),
            Cmd::Icons => self.set_view(View::Icons),
            Cmd::List => self.set_view(View::List),
            Cmd::Sort(c) => self.sort_by(c),
            Cmd::Hidden => {
                self.hidden = !self.hidden;
                self.save_note();
                self.rearrange();
            }
        }
        None
    }

    fn menu(&self, on: Option<usize>, clip: bool) -> Vec<Row<Cmd>> {
        let dir = self.place.dir().is_some();
        if on.is_some() {
            let v = self.chosen();
            let one = v.len() == 1;
            let files = !self.chosen_files().is_empty();
            if !files {
                return vec![row("Open", "↩", true, Cmd::Open)];
            }
            let mut m = vec![row("Open", "↩", true, Cmd::Open)];
            if one && v[0].is_dir() {
                m.push(row("Open in File Explorer", "", true, Cmd::Explorer));
            }
            m.extend([
                Row::Sep,
                row("Move to Trash", "⌦", true, Cmd::Trash),
                Row::Sep,
                row("Get Info", "⌥↩", true, Cmd::Info),
                row("Rename", "F2", one, Cmd::Rename),
                row("Duplicate", "", dir, Cmd::Duplicate),
                Row::Sep,
                row("Cut", "⌃X", true, Cmd::Cut),
                row("Copy", "⌃C", true, Cmd::Copy),
                Row::Sep,
                row("More Options…", "", true, Cmd::More),
            ]);
            return m;
        }
        let tick = |on: bool, s: &str| if on { format!("✓ {s}") } else { s.to_string() };
        let sort = |c, s: &str| row(tick(self.sort.0 == c, &format!("Sort by {s}")), "", true, Cmd::Sort(c));
        vec![
            row("New Folder", "⌃⇧N", dir, Cmd::NewFolder),
            row("Paste", "⌃V", dir && clip, Cmd::Paste),
            Row::Sep,
            row("Get Info", "", dir, Cmd::Info),
            Row::Sep,
            row(tick(self.view == View::Icons, "as Icons"), "⌃⇧2", true, Cmd::Icons),
            row(tick(self.view == View::List, "as List"), "⌃⇧6", true, Cmd::List),
            Row::Sep,
            sort(Col::Name, "Name"),
            sort(Col::Date, "Date Modified"),
            sort(Col::Size, "Size"),
            sort(Col::Kind, "Kind"),
            Row::Sep,
            row(tick(self.hidden, "Show Hidden Files"), "⌃H", true, Cmd::Hidden),
            row("Open in File Explorer", "", !matches!(self.place, Place::Found(..)), Cmd::Explorer),
        ]
    }

    // ---- Input --------------------------------------------------------------------------

    fn pick(&mut self, i: usize, ctrl: bool, shift: bool) {
        if shift && !self.shown.is_empty() {
            let (a, b) = (self.anchor.min(i), self.anchor.max(i));
            self.sel = (a..=b.min(self.shown.len() - 1)).collect();
        } else if ctrl {
            if !self.sel.remove(&i) {
                self.sel.insert(i);
            }
            self.anchor = i;
        } else {
            self.sel = BTreeSet::from([i]);
            self.anchor = i;
        }
        self.cursor = Some(i);
        self.redraw();
    }

    fn press(&mut self, x: f32, y: f32, ctrl: bool, shift: bool) -> Option<Do> {
        self.down = self.hit(x, y);
        self.single = None;
        self.press = Some((x, y));
        match self.down {
            Hit::Item(i) if self.sel.contains(&i) && !ctrl && !shift => self.single = Some(i),
            Hit::Item(i) => self.pick(i, ctrl, shift),
            Hit::Space => {
                if !ctrl && !shift {
                    self.sel.clear();
                }
            }
            Hit::Thumb => {
                let t = self.thumb()?;
                if !(t.y..t.y + t.h).contains(&y) {
                    let a = self.area();
                    let k = (y - a.y - t.h / 2.0) / (a.h - t.h).max(1.0);
                    self.set_scroll(k * (self.content() - a.h));
                }
                self.grab = y - self.thumb()?.y;
            }
            Hit::Search => return self.start_search(),
            _ => {}
        }
        self.redraw();
        None
    }

    fn drag(&mut self, x: f32, y: f32, held: bool) -> Option<Do> {
        let hover = self.hit(x, y);
        if hover != self.hover {
            self.hover = hover;
            self.redraw();
        }
        let Some((px, py)) = self.press.filter(|_| held) else { return None };
        match self.down {
            Hit::Thumb => {
                let (a, t) = (self.area(), self.thumb()?);
                let k = (y - self.grab - a.y) / (a.h - t.h).max(1.0);
                self.set_scroll(k * (self.content() - a.h));
                self.redraw();
            }
            Hit::Item(_) if (x - px).hypot(y - py) > 5.0 => {
                let f = self.chosen_files();
                self.release();
                return (!f.is_empty()).then_some(Do::Drag(f));
            }
            Hit::Space if self.band.is_some() || (x - px).hypot(y - py) > 4.0 => {
                let a = self.area();
                if y < a.y || y > a.y + a.h {
                    let old = self.scroll;
                    self.set_scroll(old + if y < a.y { -14.0 } else { 14.0 });
                    let moved = self.scroll - old;
                    self.press = Some((px, py - moved));
                }
                let base = self.band.take().map_or_else(|| self.sel.clone(), |b| b.2);
                let from = self.press?;
                let r = band(from, (x, y));
                self.sel = &base | &(0..self.shown.len()).filter(|i| self.in_reach(*i, r) && self.touches(*i, r)).collect();
                self.cursor = self.sel.last().copied();
                self.band = Some((from, (x, y), base));
                self.redraw();
            }
            _ => {}
        }
        None
    }

    /// A quick check that saves measuring names far from `r`.
    fn in_reach(&self, i: usize, r: Rect) -> bool {
        let c = self.cell(i);
        c.y < r.y + r.h && c.y + c.h > r.y
    }

    fn release(&mut self) {
        self.down = Hit::None;
        self.press = None;
        self.band = None;
        self.redraw();
    }

    fn click(&mut self, x: f32, y: f32) -> Option<Do> {
        let (down, dragged) = (self.down, self.band.is_some());
        self.release();
        if dragged || self.hit(x, y) != down {
            return None;
        }
        match down {
            Hit::Light(l) => return Some(Do::Light(l)),
            Hit::Back => self.step(true),
            Hit::Forward => self.step(false),
            Hit::Icons => self.set_view(View::Icons),
            Hit::List => self.set_view(View::List),
            Hit::Head(c) => self.sort_by(c),
            Hit::Side(i) => {
                if let Some(p) = self.side[i].place.clone() {
                    self.go(p);
                }
            }
            Hit::Item(_) => {
                if let Some(i) = self.single.take() {
                    self.pick(i, false, false);
                }
            }
            _ => {}
        }
        None
    }

    fn key(&mut self, k: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool) -> Option<Do> {
        let n = self.shown.len();
        let per = if self.view == View::Icons { grid(self.area().w).0 } else { 1 };
        let none = POINT::default();
        const A: u16 = b'A' as u16;
        match (k, ctrl, shift, alt) {
            (VK_RETURN, _, _, true) => return self.command(Cmd::Info, none),
            (VK_RETURN, ..) | (VK_DOWN, true, ..) => return self.open(),
            (VK_BACK, ..) | (VK_LEFT, _, _, true) => self.step(true),
            (VK_RIGHT, _, _, true) => self.step(false),
            (VK_UP, true, ..) | (VK_UP, _, _, true) => self.up(),
            (VK_F2, ..) => return self.start_rename(),
            (VK_F5, ..) => {
                self.pictures.clear();
                self.side = sidebar();
                self.load();
            }
            (VK_F11, ..) => return Some(Do::Light(Light::Zoom)),
            (VK_DELETE, false, false, false) => return self.command(Cmd::Trash, none),
            (VK_ESCAPE, ..) => {
                if !self.query.is_empty() {
                    self.clear_search();
                    self.rearrange();
                } else {
                    self.sel.clear();
                }
                self.redraw();
            }
            (VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT, ..) if n > 0 => {
                let page = ((self.area().h / if self.view == View::Icons { CELL.1 } else { LINE }) as usize).max(1) * per;
                let to = match (self.cursor, k) {
                    (_, VK_HOME) => 0,
                    (_, VK_END) => n - 1,
                    (None, _) => 0,
                    (Some(c), VK_LEFT) if per > 1 => c.saturating_sub(1),
                    (Some(c), VK_RIGHT) if per > 1 => (c + 1).min(n - 1),
                    (Some(c), VK_UP) => if c >= per { c - per } else { c },
                    (Some(c), VK_DOWN) => if c + per < n { c + per } else if c / per < (n - 1) / per { n - 1 } else { c },
                    (Some(c), VK_PRIOR) => c.saturating_sub(page),
                    (Some(c), VK_NEXT) => (c + page).min(n - 1),
                    (Some(c), _) => c,
                };
                self.pick(to, false, shift);
                self.reveal(to);
            }
            (VIRTUAL_KEY(c), true, shift, false) => {
                const LETTERS: [(u8, bool, Cmd); 7] = [
                    (b'C', false, Cmd::Copy),
                    (b'X', false, Cmd::Cut),
                    (b'V', false, Cmd::Paste),
                    (b'N', true, Cmd::NewFolder),
                    (b'2', true, Cmd::Icons),
                    (b'6', true, Cmd::List),
                    (b'H', false, Cmd::Hidden),
                ];
                if let Some(l) = LETTERS.iter().find(|l| u16::from(l.0) == c && l.1 == shift) {
                    return self.command(l.2, none);
                }
                match c {
                    A => {
                        self.sel = (0..n).collect();
                        self.redraw();
                    }
                    0x57 => return Some(Do::Light(Light::Close)),
                    0x4e => return Some(Do::Window(Place::Dir(files::home()))),
                    0x46 => return self.start_search(),
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }

    /// Typing goes to the thing that starts with those letters.
    fn type_ahead(&mut self, c: char) {
        if self.typed.1.elapsed().as_millis() > 900 {
            self.typed.0.clear();
        }
        self.typed.0.extend(c.to_lowercase());
        self.typed.1 = Instant::now();
        let t = self.typed.0.clone();
        if let Some(i) = (0..self.shown.len()).find(|i| self.entry(*i).name.to_lowercase().starts_with(&t)) {
            self.pick(i, false, false);
            self.reveal(i);
        }
    }

    fn resize(&mut self) {
        let mut r = RECT::default();
        let _ = unsafe { GetClientRect(self.hwnd, &mut r) };
        if r.right < 1 || r.bottom < 1 {
            return;
        }
        self.size = (r.right as f32 / self.scale, r.bottom as f32 / self.scale);
        if let Ok(s) = Surface::new(r.right, r.bottom) {
            self.surface = s;
        }
        self.set_scroll(self.scroll);
        if !self.search.is_invalid() {
            let b = self.search_box();
            let s = |v: f32| (v * self.scale).round() as i32;
            let (x, y, w, h) = (s(b.x + 27.0), s(b.y + 6.0), s(b.w - 34.0), s(17.0));
            let _ = unsafe { SetWindowPos(self.search, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
        }
        self.redraw();
    }
}

fn band(a: (f32, f32), b: (f32, f32)) -> Rect {
    Rect::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs().max(0.1), (a.1 - b.1).abs().max(0.1))
}

/// A sheet of paper with a folded corner.
fn paper(p: &Painter, r: Rect, ending: &str) -> Result<()> {
    let k = r.w / 64.0;
    let at = |x: f32, y: f32| v(r.x + x * k, r.y + y * k);
    let sheet = [
        Op::Move(at(38.0, 4.0)),
        Op::Line(at(53.0, 19.0)),
        Op::Line(at(53.0, 57.0)),
        Op::Curve(at(53.0, 59.0), at(52.0, 60.0), at(50.0, 60.0)),
        Op::Line(at(14.0, 60.0)),
        Op::Curve(at(12.0, 60.0), at(11.0, 59.0), at(11.0, 57.0)),
        Op::Line(at(11.0, 7.0)),
        Op::Curve(at(11.0, 5.0), at(12.0, 4.0), at(14.0, 4.0)),
        Op::Close,
    ];
    p.path_gradient(&sheet, r.y, r.y + r.h, rgba(1.0, 1.0, 1.0, 1.0), rgba(0.93, 0.94, 0.95, 1.0))?;
    let fold = [Op::Move(at(38.0, 4.0)), Op::Line(at(38.0, 19.0)), Op::Line(at(53.0, 19.0)), Op::Close];
    p.path(&fold, rgba(0.80, 0.82, 0.85, 1.0), None)?;
    let edge = rgba(0.45, 0.47, 0.50, 0.5);
    p.path(&sheet, edge, Some(0.7))?;
    if !ending.is_empty() && r.w > 30.0 {
        let b = Rect::new(r.x + 12.0 * k, r.y + 40.0 * k, 40.0 * k, 14.0 * k);
        p.put(&p.fit(ending, b, (if ending.len() > 4 { 8.0 } else { 10.5 }) * k, 700, Align::Center, 1)?, rgba(0.45, 0.47, 0.50, 1.0));
    }
    Ok(())
}

fn text_of(h: HWND) -> String {
    let mut b = vec![0u16; unsafe { GetWindowTextLengthW(h) } as usize + 1];
    let n = unsafe { GetWindowTextW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// Remembers the view between runs.
fn note() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("finder-view.txt")
}

/// Marks a file operation or dialog, so the process does not end under it.
fn busy<R>(f: impl FnOnce() -> R) -> R {
    BUSY.set(BUSY.get() + 1);
    let r = f();
    BUSY.set(BUSY.get() - 1);
    r
}

fn perform(h: HWND, all: impl IntoIterator<Item = Do>) {
    for d in all {
        busy(|| run(h, d));
    }
    leave_if_done();
}

fn run(h: HWND, d: Do) {
    let show = |paths: Vec<String>, edit| {
        with(h, |w| {
            w.next = (paths, edit);
            w.load();
        });
    };
    // The shell has already told the user what went wrong.
    let _ = match d {
        Do::Open(v) => {
            for e in v.iter().take(20) {
                if e.is_dir() { drop(create(Place::Dir(e.path.clone().into()), None)) } else { files::open(h, &e.path) }
            }
            Ok(())
        }
        Do::Window(p) => create(p, None).map(drop),
        Do::Trash(p) => files::trash(h, &p),
        Do::Verb(p, v) => files::verb(h, &p, v),
        Do::Paste(p) => files::paste(h, &p),
        Do::Bring(p, to, moving) => files::bring(h, &p, &to, moving),
        Do::Rename(p, name) => files::rename(h, &p, &name).map(|_| {
            let new = Path::new(&p).with_file_name(&name).to_string_lossy().into_owned();
            show(vec![new], false);
        }),
        Do::NewFolder(p) => {
            match files::new_folder(&p) {
                Ok(name) => show(vec![p.join(name).to_string_lossy().into()], true),
                Err(e) => {
                    let text = HSTRING::from(format!("The folder could not be made. {e}"));
                    unsafe { MessageBoxW(Some(h), &text, w!("Finder"), MB_ICONWARNING) };
                }
            }
            Ok(())
        }
        Do::Drag(p) => files::data(&p).and_then(|d| unsafe {
            DRAGGED.with(|x| *x.borrow_mut() = (h.0 as isize, p));
            let r = SHDoDragDrop(Some(h), &d, None, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK);
            DRAGGED.with(|x| *x.borrow_mut() = Default::default());
            r.map(drop)
        }),
        Do::Menu(at, on) => {
            let clip = on.is_none() && files::clipboard_has_files();
            let m = with(h, |w| (w.gfx.clone(), w.scale, w.dark, w.menu(on, clip)));
            if let Some((gfx, scale, dark, rows)) = m
                && let Some(c) = popup::show(&gfx, scale, dark, at, &rows)
            {
                // The menu let messages through, so the window may be gone.
                if let Some(Some(d)) = with(h, |w| w.command(c, at)) {
                    run(h, d);
                }
            }
            Ok(())
        }
        Do::WindowsMenu(p, at) => files::windows_menu(h, &p, at.x, at.y),
        Do::Explorer(p) => {
            unsafe {
                if let Ok(bar) = FindWindowW(w!("MacMenuBar"), None) {
                    let _ = SendMessageTimeoutW(bar, MSG_LET_EXPLORER, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 500, None);
                }
                let arg = HSTRING::from(if p.contains(' ') { format!("\"{p}\"") } else { p });
                ShellExecuteW(Some(h), None, &HSTRING::from(sys::explorer_path()), &arg, None, SW_SHOWNORMAL);
            }
            Ok(())
        }
        Do::Focus(e) => {
            let _ = unsafe { SetFocus(Some(e)) };
            Ok(())
        }
        Do::Remove(e) => unsafe { DestroyWindow(e) },
        Do::Light(l) => {
            chrome::press(h, l);
            Ok(())
        }
    };
}

unsafe extern "system" fn field_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, _: usize) -> LRESULT {
    unsafe {
        let tell = |what| {
            if let Ok(p) = GetParent(h) {
                let _ = PostMessageW(Some(p), MSG_EDITED, WPARAM(what), LPARAM(h.0 as isize));
            }
        };
        match msg {
            WM_KEYDOWN if wp.0 as u16 == VK_RETURN.0 => {
                tell(if id == RENAME_ID { 1 } else { 2 });
                return LRESULT(0);
            }
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
                tell(if id == RENAME_ID { 0 } else { 4 });
                return LRESULT(0);
            }
            // These would only beep.
            WM_CHAR if wp.0 == 13 || wp.0 == 27 => return LRESULT(0),
            WM_KILLFOCUS if id == RENAME_ID => tell(1),
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

fn held(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (px, py) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    let dips = |s: f32| (px as f32 / s, py as f32 / s);
    unsafe {
        match msg {
            WM_NCCALCSIZE if wp.0 != 0 => chrome::fill_frame(h, lp),
            WM_NCHITTEST => {
                return chrome::hit_test(h, px, py, |x, y| {
                    let bar = with(h, |w| {
                        let (x, y) = (x as f32 / w.scale, y as f32 / w.scale);
                        y < BAR && w.hit(x, y) == Hit::None
                    });
                    bar == Some(true)
                });
            }
            // The frame is never drawn, so its active state changes nothing.
            WM_NCACTIVATE => return LRESULT(1),
            WM_ACTIVATE => {
                let on = wp.0 & 0xffff != 0;
                let naming = with(h, |w| {
                    w.active = on;
                    w.redraw();
                    w.rename.is_some()
                });
                // Leave the focus to a name that is being typed.
                if on && naming == Some(false) {
                    let _ = SetFocus(Some(h));
                }
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                with(h, |w| {
                    let _ = w.paint();
                    let _ = BitBlt(dc, 0, 0, w.surface.w, w.surface.h, Some(w.surface.dc), 0, 0, SRCCOPY);
                });
                let _ = EndPaint(h, &ps);
            }
            WM_SIZE => {
                with(h, Window::resize);
            }
            WM_GETMINMAXINFO => {
                let s = GetDpiForWindow(h) as f32 / 96.0;
                (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: (620.0 * s) as i32, y: (360.0 * s) as i32 };
            }
            WM_DPICHANGED => {
                let r = *(lp.0 as *const RECT);
                with(h, |w| {
                    w.scale = (wp.0 & 0xffff) as f32 / 96.0;
                    w.pictures.clear();
                    w.dress();
                });
                let (w, t) = (r.right - r.left, r.bottom - r.top);
                let _ = SetWindowPos(h, None, r.left, r.top, w, t, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_SETTINGCHANGE => {
                with(h, |w| {
                    let dark = sys::dark_mode();
                    if dark != w.dark {
                        w.dark = dark;
                        w.dress();
                        w.redraw();
                    }
                });
            }
            // A drive came or went.
            WM_DEVICECHANGE => {
                with(h, |w| {
                    w.side = sidebar();
                    w.redraw();
                });
                return LRESULT(1);
            }
            WM_LBUTTONDOWN => {
                SetCapture(h);
                let _ = SetFocus(Some(h));
                let d = with(h, |w| {
                    let (x, y) = dips(w.scale);
                    w.press(x, y, wp.0 & 8 != 0, wp.0 & 4 != 0)
                });
                perform(h, d.flatten());
            }
            WM_MOUSEMOVE => {
                let d = with(h, |w| {
                    if !w.tracking {
                        w.tracking = true;
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: h,
                            dwHoverTime: 0,
                        });
                    }
                    let (x, y) = dips(w.scale);
                    w.drag(x, y, wp.0 & 1 != 0)
                });
                if let Some(Some(d)) = d {
                    let _ = ReleaseCapture();
                    perform(h, [d]);
                }
            }
            WM_MOUSELEAVE => {
                with(h, |w| {
                    w.tracking = false;
                    w.hover = Hit::None;
                    w.redraw();
                });
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let d = with(h, |w| {
                    let (x, y) = dips(w.scale);
                    w.click(x, y)
                });
                perform(h, d.flatten());
            }
            WM_CAPTURECHANGED => {
                with(h, |w| {
                    if w.band.is_some() {
                        w.release();
                    }
                });
            }
            WM_LBUTTONDBLCLK => {
                let d = with(h, |w| {
                    let (x, y) = dips(w.scale);
                    match w.hit(x, y) {
                        Hit::Item(i) => {
                            w.pick(i, false, false);
                            w.open()
                        }
                        // Two quick clicks on a button are still two clicks.
                        _ => w.press(x, y, false, false),
                    }
                });
                perform(h, d.flatten());
            }
            WM_RBUTTONUP => {
                let mut at = POINT { x: px, y: py };
                let _ = ClientToScreen(h, &mut at);
                let _ = SetFocus(Some(h));
                let d = with(h, |w| {
                    let (x, y) = dips(w.scale);
                    match w.hit(x, y) {
                        Hit::Item(i) => {
                            if !w.sel.contains(&i) {
                                w.pick(i, false, false);
                            }
                            Some(Do::Menu(at, Some(i)))
                        }
                        Hit::Space => {
                            w.sel.clear();
                            w.redraw();
                            Some(Do::Menu(at, None))
                        }
                        _ => None,
                    }
                });
                // Show the new selection before the menu covers it.
                let _ = UpdateWindow(h);
                perform(h, d.flatten());
            }
            // The side buttons of a mouse.
            WM_XBUTTONUP => {
                with(h, |w| w.step(wp.0 >> 16 == 1));
                return LRESULT(1);
            }
            WM_MOUSEWHEEL => {
                with(h, |w| {
                    let turn = (wp.0 >> 16) as i16 as f32 / 120.0;
                    w.set_scroll(w.scroll - turn * 90.0);
                    w.redraw();
                });
                perform(h, with(h, |w| w.end_rename(true)).unwrap_or_default());
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let k = VIRTUAL_KEY(wp.0 as u16);
                let alt = msg == WM_SYSKEYDOWN;
                if alt && !matches!(k, VK_LEFT | VK_RIGHT | VK_UP | VK_RETURN) {
                    return DefWindowProcW(h, msg, wp, lp);
                }
                let d = with(h, |w| w.key(k, held(VK_CONTROL), held(VK_SHIFT), alt));
                perform(h, d.flatten());
            }
            WM_CHAR => {
                if let Some(c) = char::from_u32(wp.0 as u32).filter(|c| !c.is_control()) {
                    with(h, |w| w.type_ahead(c));
                }
            }
            // No beep for Alt with an arrow or Enter.
            WM_SYSCHAR if wp.0 == 13 => {}
            WM_COMMAND if wp.0 & 0xffff == SEARCH_ID && (wp.0 >> 16) as u32 == EN_CHANGE => {
                let text = text_of(HWND(lp.0 as *mut _));
                with(h, |w| {
                    if w.search.0 as isize == lp.0 {
                        w.query = text;
                        w.rearrange();
                    }
                });
            }
            MSG_EDITED => {
                let e = HWND(lp.0 as *mut _);
                let d = with(h, |w| match wp.0 {
                    0 | 1 if w.rename.as_ref().is_some_and(|r| r.0 == e) => w.end_rename(wp.0 == 1),
                    // Enter in the search field looks through the folders below, too.
                    2 if !w.query.trim().is_empty() => {
                        let q = w.query.trim().to_string();
                        if let Place::Dir(p) | Place::Found(p, _) = w.place.clone() {
                            w.go(Place::Found(p, q));
                        }
                        Vec::new()
                    }
                    3 => vec![Do::Remove(e)],
                    4 => {
                        w.clear_search();
                        w.rearrange();
                        vec![Do::Focus(h)]
                    }
                    _ => Vec::new(),
                });
                perform(h, d.unwrap_or_default());
            }
            WM_CTLCOLOREDIT => {
                let c = with(h, |w| (w.dark, w.field_colour(), w.brush));
                if let Some((dark, paper, brush)) = c {
                    let dc = HDC(wp.0 as *mut _);
                    SetTextColor(dc, COLORREF(if dark { 0xe6e6e6 } else { 0x202020 }));
                    SetBkColor(dc, paper);
                    return LRESULT(brush.0 as isize);
                }
            }
            MSG_DATA => {
                match with(h, Window::read_news) {
                    Some(d) => perform(h, d),
                    // Busy: look again shortly.
                    None => drop(SetTimer(Some(h), RELOAD, 200, None)),
                }
            }
            WM_TIMER if wp.0 == RELOAD => {
                let _ = KillTimer(Some(h), RELOAD);
                let d = with(h, |w| {
                    let d = w.read_news();
                    // Do not pull the list away from under a name being typed.
                    if w.rename.is_none() && w.band.is_none() {
                        w.load();
                    }
                    d
                });
                perform(h, d.flatten());
            }
            MSG_DROPPED => {
                let v = DROPPED.with(|d| std::mem::take(&mut *d.borrow_mut()));
                perform(h, v);
            }
            WM_DESTROY => {
                let _ = RevokeDragDrop(h);
                let w = ALL.with(|a| a.borrow_mut().remove(&(h.0 as isize)));
                if let Some(w) = w
                    && let Ok(w) = w.try_borrow()
                {
                    // Ends the threads that work for this window.
                    w.visit.fetch_add(1, Relaxed);
                    let _ = DeleteObject(w.brush.into());
                    let _ = DeleteObject(w.font.into());
                }
                leave_if_done();
            }
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
    }
    LRESULT(0)
}

// ---- Dropping files on a window ---------------------------------------------------------

#[implement(IDropTarget)]
struct Drops {
    /// The window, as a plain number, since the shell may hold this object on any thread.
    window: isize,
    paths: Mutex<Vec<String>>,
}

impl Drops {
    fn hwnd(&self) -> HWND {
        HWND(self.window as *mut _)
    }

    /// Where the files would go and what would happen to them.
    fn plan(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL) -> Option<(PathBuf, bool)> {
        let paths = self.paths.lock().unwrap();
        let first = Path::new(paths.first()?);
        let mut p = POINT { x: pt.x, y: pt.y };
        let _ = unsafe { ScreenToClient(self.hwnd(), &mut p) };
        let to = with(self.hwnd(), |w| {
            let h = w.hit(p.x as f32 / w.scale, p.y as f32 / w.scale);
            let to = w.folder_at(h);
            let same = |p: &String| to.as_ref().is_some_and(|t| t.as_os_str().eq_ignore_ascii_case(p));
            // A folder cannot go into itself.
            let to = if paths.iter().any(same) { None } else { to };
            let lit = to.as_ref().map(|t| if w.place.dir() == Some(t) && !matches!(h, Hit::Side(_)) { Hit::Space } else { h });
            if w.drop != lit {
                w.drop = lit;
                w.redraw();
            }
            to
        })??;
        let disk = |p: &Path| p.components().next().map(|c| c.as_os_str().to_ascii_lowercase());
        let moving = match (keys.contains(MK_CONTROL), keys.contains(MK_SHIFT)) {
            (true, _) => false,
            (_, true) => true,
            _ => disk(first) == disk(&to),
        };
        let own = DRAGGED.with(|d| d.borrow().0 == self.window);
        if own && moving && first.parent() == Some(&to) {
            return None;
        }
        Some((to, moving))
    }

    fn clear(&self) {
        with(self.hwnd(), |w| {
            w.drop = None;
            w.redraw();
        });
    }
}

fn effect(plan: &Option<(PathBuf, bool)>) -> DROPEFFECT {
    match plan {
        None => DROPEFFECT_NONE,
        Some((_, true)) => DROPEFFECT_MOVE,
        Some((_, false)) => DROPEFFECT_COPY,
    }
}

impl IDropTarget_Impl for Drops_Impl {
    fn DragEnter(&self, d: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        *self.paths.lock().unwrap() = d.as_ref().map(files::paths_in).unwrap_or_default();
        self.DragOver(keys, pt, out)
    }

    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        unsafe { *out &= effect(&self.plan(keys, pt)) };
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.clear();
        Ok(())
    }

    fn Drop(&self, _: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        let plan = self.plan(keys, pt);
        self.clear();
        // We move the files ourselves, so the source must not delete its own.
        unsafe { *out = if matches!(plan, Some((_, false))) { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        if let Some((to, moving)) = plan {
            let paths = std::mem::take(&mut *self.paths.lock().unwrap());
            DROPPED.with(|d| d.borrow_mut().push(Do::Bring(paths, to, moving)));
            // Copy after the program that the files come from has been released.
            let _ = unsafe { PostMessageW(Some(self.hwnd()), MSG_DROPPED, WPARAM(0), LPARAM(0)) };
        }
        Ok(())
    }
}

// ---- Windows and the process ------------------------------------------------------------

fn create(place: Place, select: Option<String>) -> Result<HWND> {
    unsafe {
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        let quiet = QUIET.get();
        let title = HSTRING::from(place.title());
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let h = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, &title, style, CW_USEDEFAULT, 0, 10, 10, None, None, Some(me), None)?;
        let w = Window::new(h, place).inspect_err(|_| {
            let _ = DestroyWindow(h);
        })?;
        ALL.with(|a| a.borrow_mut().insert(h.0 as isize, Rc::new(RefCell::new(w))));
        chrome::dress(h);
        let target: IDropTarget = Drops { window: h.0 as isize, paths: Mutex::default() }.into();
        let _ = RegisterDragDrop(h, &target);
        // In the middle, each further window a little lower to the right.
        let n = (ALL.with(|x| x.borrow().len()) - 1) % 6;
        chrome::centre(h, 920.0, 560.0, n as f32 * 26.0);
        with(h, |w| {
            w.resize();
            w.next.0.extend(select);
            w.load();
        });
        if !cfg!(test) {
            let _ = ShowWindow(h, if quiet { SW_SHOWNOACTIVATE } else { SW_SHOW });
        }
        if !quiet {
            come_forward(h);
        }
        Ok(h)
    }
}

fn leave_if_done() {
    let bar = || unsafe { FindWindowW(w!("MacMenuBar"), None) }.is_ok();
    let empty = ALL.with(|a| a.try_borrow().is_ok_and(|a| a.is_empty()));
    // While the menu bar runs, staying ready makes the next window open at once.
    if empty && !apps::is_open() && BUSY.get() == 0 && (LEAVING.get() || !bar()) {
        unsafe { PostQuitMessage(0) };
    }
}

unsafe extern "system" fn host_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            let d = unsafe { &*(lp.0 as *const COPYDATASTRUCT) };
            // SAFETY: Windows copied `cbData` bytes for us; read them without assuming alignment.
            let b = unsafe { std::slice::from_raw_parts(d.lpData.cast::<u8>(), d.cbData as usize) };
            let text = String::from_utf8_lossy(b).into_owned();
            // Answer the sender before opening anything.
            QUEUE.with(|q| q.borrow_mut().push(text));
            let _ = unsafe { PostMessageW(Some(h), WM_APP, WPARAM(0), LPARAM(0)) };
            LRESULT(1)
        }
        WM_APP => {
            for t in QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut())) {
                obey(&t);
            }
            LRESULT(0)
        }
        // In case the menu bar ended without saying so.
        WM_TIMER => {
            leave_if_done();
            LRESULT(0)
        }
        MSG_LEAVE => {
            LEAVING.set(true);
            leave_if_done();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
}

thread_local!(static QUEUE: RefCell<Vec<String>> = RefCell::default());

/// Opens "place\nthing to select". An open window of that place comes forward instead.
fn obey(text: &str) {
    if text == APPS || text == SEARCH {
        LEAVING.set(false);
        if let Ok(Some(h)) = apps::toggle(text == SEARCH)
            && !QUIET.get()
        {
            come_forward(h);
        }
        return;
    }
    let (place, select) = text.split_once('\n').unwrap_or((text, ""));
    let Some(place) = Place::parse(place) else { return };
    LEAVING.set(false);
    let open = ALL.with(|a| {
        let a = a.borrow();
        a.values().find_map(|w| w.try_borrow().ok().filter(|w| w.place == place).map(|w| w.hwnd))
    });
    let select = (!select.is_empty()).then(|| select.to_string());
    match open {
        Some(h) => {
            if let Some(s) = select {
                with(h, |w| {
                    w.next = (vec![s], false);
                    w.load();
                });
            }
            if !QUIET.get() {
                come_forward(h);
            }
        }
        None => drop(create(place, select)),
    }
}

/// Hands a request to the running Finder, if there is one.
fn ask_host(text: &str) -> bool {
    unsafe {
        let Ok(host) = FindWindowW(HOST, None) else { return false };
        let mut pid = 0;
        GetWindowThreadProcessId(host, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        let d = COPYDATASTRUCT { dwData: 1, cbData: text.len() as u32, lpData: text.as_ptr() as *mut _ };
        let mut r = 0;
        let sent = SendMessageTimeoutW(
            host,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&raw const d as isize),
            SMTO_ABORTIFHUNG,
            2000,
            Some(&mut r),
        );
        sent.0 != 0 && r == 1
    }
}

/// Shows a place in a Finder window; called by the menu bar program.
/// Returns whether it is on its way.
pub fn show(place: &Place, select: &str) -> bool {
    let text = format!("{}\n{select}", place.text());
    ask_host(&text) || spawn(&text)
}

fn spawn(text: &str) -> bool {
    let Ok(me) = std::env::current_exe() else { return false };
    let Ok(child) = std::process::Command::new(me).arg("--finder").arg(text).spawn() else { return false };
    let _ = unsafe { AllowSetForegroundWindow(child.id()) };
    true
}

/// Starts the Finder without a window, so the first folder opens at once.
pub fn get_ready() {
    if crate::takeover::wanted() && unsafe { FindWindowW(HOST, None) }.is_err() {
        spawn("");
    }
}

/// Opens the Apps window, or closes it.
pub fn show_apps() {
    if !ask_host(APPS) {
        spawn(APPS);
    }
}

/// Opens the search field, or closes it.
pub fn show_search() {
    if !ask_host(SEARCH) {
        spawn(SEARCH);
    }
}

/// Looks for files by name in the user's folder, in a new window.
pub fn search_files(text: &str) {
    let _ = create(Place::Found(files::home(), text.into()), None);
}

/// The menu bar is quitting: the Finder stays only until its last window closes.
pub fn leave() {
    if let Ok(h) = unsafe { FindWindowW(HOST, None) } {
        let _ = unsafe { PostMessageW(Some(h), MSG_LEAVE, WPARAM(0), LPARAM(0)) };
    }
}

fn register() -> Result<()> {
    unsafe {
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        for (name, proc) in [(CLASS, window_proc as unsafe extern "system" fn(_, _, _, _) -> _), (HOST, host_proc)] {
            RegisterClassW(&WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(proc),
                hInstance: me,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: name,
                ..Default::default()
            });
        }
    }
    Ok(())
}

/// The Finder process. `quiet` opens windows without making them active.
pub fn main(text: &str, quiet: bool) -> Result<()> {
    unsafe {
        let _once = CreateMutexW(None, false, w!("Local\\MacFinderForWindows"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Another one is starting or running.
            for _ in 0..40 {
                if ask_host(text) {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        OleInitialize(None)?;
        QUIET.set(quiet);
        register()?;
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        let host = CreateWindowExW(WS_EX_TOOLWINDOW, HOST, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(me), None)?;
        SetTimer(Some(host), 1, 30_000, None);
        apps::refresh(GetDpiForSystem().max(96) as f32 / 96.0);
        obey(text);
        leave_if_done();
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        let _ = DestroyWindow(host);
        // As in the menu bar: release Direct2D before the thread is torn down.
        ALL.with(|a| a.take());
        GFX.with(|g| g.take());
        OleUninitialize();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: Kind, size: u64) -> Entry {
        Entry { name: name.into(), path: name.into(), kind, size, time: size, hidden: false }
    }

    #[test]
    fn folders_come_first_in_every_order() {
        let (a, b, d) = (entry("a", Kind::File, 5), entry("b10", Kind::File, 9), entry("z", Kind::Folder, 0));
        for col in [Col::Name, Col::Date, Col::Size, Col::Kind] {
            for down in [false, true] {
                assert!(compare(&d, &a, (col, down)).is_lt(), "{col:?} {down}");
            }
        }
        assert!(compare(&a, &b, (Col::Size, true)).is_gt());
        assert!(compare(&entry("b2", Kind::File, 0), &b, (Col::Name, false)).is_lt());
    }

    #[test]
    fn columns_fill_the_width_without_overlap() {
        for w in [420.0, 720.0, 1800.0] {
            let c = columns(w);
            assert!(c.windows(2).all(|p| (p[0].1 + p[0].2 - p[1].1).abs() < 0.01));
            let (n, each) = grid(w);
            assert!(n >= 1 && each >= CELL.0 && (n as f32 * each - (w - 24.0)).abs() < 0.1);
        }
    }

    /// Moves and copies real files in a new folder, through an invisible window.
    #[test]
    fn dropped_files_arrive() {
        unsafe { OleInitialize(None) }.unwrap();
        register().unwrap();
        QUIET.set(true);
        let dir = std::env::temp_dir().join(format!("menubar-drop-{}", std::process::id()));
        let (from, to) = (dir.join("from"), dir.join("to"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(to.join("inner")).unwrap();
        std::fs::write(from.join("a.txt"), "a").unwrap();
        std::fs::write(from.join("b.txt"), "b").unwrap();
        let h = create(Place::Dir(to.clone()), None).unwrap();
        let pump = |done: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !done() && start.elapsed().as_secs() < 10 {
                let mut m = MSG::default();
                while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe { DispatchMessageW(&m) };
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(done());
        };
        pump(&|| with(h, |w| w.shown.len()) == Some(1));
        let drop = |file: &str, keys, x: f32, y: f32| {
            let target: IDropTarget = Drops { window: h.0 as isize, paths: Mutex::default() }.into();
            let data = files::data(&[from.join(file).to_string_lossy().into()]).unwrap();
            let s = with(h, |w| w.scale).unwrap();
            let mut p = POINT { x: (x * s) as i32, y: (y * s) as i32 };
            let _ = unsafe { ClientToScreen(h, &mut p) };
            let at = POINTL { x: p.x, y: p.y };
            let mut e = DROPEFFECT_COPY | DROPEFFECT_MOVE;
            unsafe {
                target.DragEnter(&data, keys, at, &mut e).unwrap();
                target.Drop(&data, keys, at, &mut e).unwrap();
            }
        };
        // On the empty part with Ctrl: a copy into this folder.
        drop("a.txt", MK_CONTROL, 600.0, 400.0);
        pump(&|| to.join("a.txt").exists());
        assert!(from.join("a.txt").exists());
        // On the folder's icon: moved into it.
        drop("b.txt", MODIFIERKEYS_FLAGS(0), 200.0 + 12.0 + 58.0, 102.0);
        pump(&|| to.join("inner\\b.txt").exists() && !from.join("b.txt").exists());
        let _ = unsafe { DestroyWindow(h) };
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Draws a folder to files named after FINDER_PREVIEW, without showing a window:
    /// `cargo test finder_preview -- --ignored`
    #[test]
    #[ignore = "writes pictures for a person to look at"]
    fn finder_preview() {
        unsafe { OleInitialize(None) }.unwrap();
        let out = std::env::var("FINDER_PREVIEW").unwrap();
        let place = Place::parse(&std::env::var("FINDER_PLACE").unwrap()).unwrap();
        for (view, dark) in [(View::Icons, true), (View::List, true), (View::Icons, false)] {
            let mut w = Window::new(HWND::default(), place.clone()).unwrap();
            (w.view, w.dark, w.active) = (view, dark, true);
            w.scale = 1.5;
            w.size = (920.0, 560.0);
            w.surface = Surface::new(1380, 840).unwrap();
            w.load();
            let start = Instant::now();
            while start.elapsed().as_millis() < 2500 {
                w.read_news();
                w.ask();
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            if w.shown.len() > 2 {
                w.pick(2, false, false);
            }
            let t = Instant::now();
            w.paint().unwrap();
            println!("{view:?} dark={dark}: {} things, drawn in {:?}", w.shown.len(), t.elapsed());
            let mut raw = format!("{} {}\n", w.surface.w, w.surface.h).into_bytes();
            raw.extend(w.surface.pixels().iter().flat_map(|p| p.to_le_bytes()));
            std::fs::write(format!("{out}-{view:?}-{dark}.raw"), raw).unwrap();
        }
    }
}
