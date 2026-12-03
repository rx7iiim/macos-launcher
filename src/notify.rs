//! Notifications in the style of the Mac: banners at the top right, and the list under the clock.
//!
//! Windows still decides what appears and when, so Do Not Disturb and each app's settings keep
//! working. Its own pop-up window is only made invisible. Its text is read, and clicks are passed on
//! to it, through UI Automation. That happens on a thread of its own, and another one draws the
//! banners. A third keeps the list of past notifications, for which Windows can take seconds.

use crate::art::{self, Style};
use crate::backdrop;
use crate::gfx::*;
use crate::sys;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{NotificationKinds, UserNotification};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// One notification, on screen or past.
#[derive(Clone, Default)]
pub struct Note {
    /// Ours, for one that is on screen.
    key: u64,
    /// Windows' number for it, once known.
    pub id: Option<u32>,
    /// When it came, in 100 ns since 1601.
    when: i64,
    app: String,
    /// What Windows calls the app, for its picture and for opening it.
    app_id: String,
    title: String,
    body: String,
    actions: Vec<String>,
    icon: Icon,
}

/// For the thread that reads the pop-ups of Windows.
enum Order {
    Open(u64),
    Press(u64, usize),
    /// Off the screen, but still in the list.
    Hide(u64),
}

/// For the thread that keeps the list. What is on screen goes by our key, the rest by number.
enum Task {
    Look,
    /// Find out what Windows knows about this one.
    Identify(Note),
    Open(Which),
    /// Gone for good.
    Remove(Which),
    RemoveAll,
}

#[derive(Clone, Copy)]
enum Which {
    Key(u64),
    Id(u32),
}

enum News {
    Show(Note),
    /// Other text or buttons.
    Text(u64, String, Vec<String>),
    Icon(u64, Icon),
    /// Windows took its own pop-up away.
    Ended(u64),
}

type Icon = Option<Arc<(sys::Icon, Style)>>;

/// Newest first.
static PAST: Mutex<Vec<Note>> = Mutex::new(Vec::new());
static ORDERS: Mutex<Option<Sender<Order>>> = Mutex::new(None);
static TASKS: Mutex<Option<Sender<Task>>> = Mutex::new(None);
static INBOX: Mutex<Vec<News>> = Mutex::new(Vec::new());
static HOST: AtomicIsize = AtomicIsize::new(0);
static THREADS: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());
static ON: AtomicBool = AtomicBool::new(true);

/// Present when the user prefers the pop-ups of Windows.
fn switch() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("use-windows-notifications.txt")
}

pub fn wanted() -> bool {
    !switch().exists()
}

pub fn set_wanted(on: bool) {
    let _ = if on {
        std::fs::remove_file(switch())
    } else {
        std::fs::write(switch(), "Delete this file to see Mac-style notifications again.\n")
    };
}

fn send(o: Order) {
    if let Some(to) = &*ORDERS.lock().unwrap() {
        let _ = to.send(o);
    }
}

fn ask(t: Task) {
    if let Some(to) = &*TASKS.lock().unwrap() {
        let _ = to.send(t);
    }
}

fn tell(n: News) {
    INBOX.lock().unwrap().push(n);
    crate::post(HOST.load(Relaxed), MSG_NEWS, 0, 0);
}

pub fn past() -> Vec<Note> {
    PAST.lock().unwrap().clone()
}

/// Brings the list up to date soon; the bar hears of it when something changed.
pub fn look() {
    ask(Task::Look);
}

pub fn open_past(id: u32) {
    ask(Task::Open(Which::Id(id)));
}

pub fn remove(id: u32) {
    PAST.lock().unwrap().retain(|n| n.id != Some(id));
    ask(Task::Remove(Which::Id(id)));
}

pub fn remove_all() {
    PAST.lock().unwrap().clear();
    ask(Task::RemoveAll);
}

pub fn start() {
    let (tx, rx) = channel();
    *ORDERS.lock().unwrap() = Some(tx);
    let (tx, tasks) = channel();
    *TASKS.lock().unwrap() = Some(tx);
    // Not waited for at the end: it changes nothing that must be put back.
    std::thread::spawn(move || drop(Keeper::run(tasks)));
    let mut t = THREADS.lock().unwrap();
    t.push(std::thread::spawn(|| drop(banners())));
    t.push(std::thread::spawn(move || drop(Reader::run(rx))));
}

/// Gives the pop-ups of Windows back.
pub fn stop() {
    // The reader ends when nobody can send it orders any more.
    drop(ORDERS.lock().unwrap().take());
    ON.store(false, Relaxed);
    let threads = std::mem::take(&mut *THREADS.lock().unwrap());
    while !threads.iter().all(|t| t.is_finished()) {
        crate::post(HOST.load(Relaxed), WM_CLOSE, 0, 0);
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---- Reading what Windows shows ----

const POP_UP: PCWSTR = w!("Windows.UI.Core.CoreWindow");
/// How often to look, and how many looks without a readable notification before giving up on it.
const PAUSE: Duration = Duration::from_millis(80);
const PATIENCE: u32 = 20;

struct Live {
    note: Note,
    element: IUIAutomationElement,
    buttons: Vec<IUIAutomationElement>,
}

struct Reader {
    uia: IUIAutomation,
    window: HWND,
    /// Extended style of the pop-up window before we made it invisible.
    before: Option<i32>,
    live: Vec<Live>,
    next: u64,
    /// Looks at a visible pop-up in which nothing could be read.
    blank: u32,
}

/// One notification as found in the pop-up window.
struct Found {
    app: String,
    lines: Vec<String>,
    element: IUIAutomationElement,
    buttons: Vec<(String, IUIAutomationElement)>,
    /// It has a field to type in, which our banner cannot offer.
    typing: bool,
}

fn cloaked(h: HWND) -> bool {
    let mut c = 0u32;
    let _ = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut c).cast(), 4) };
    c != 0
}

fn now() -> i64 {
    let t = unsafe { GetSystemTimeAsFileTime() };
    (t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64
}

/// How long ago, in the words of the Mac.
fn ago(when: i64, now: i64) -> String {
    match (now - when).max(0) / 10_000_000 / 60 {
        0 => "now".into(),
        m @ 1..60 => format!("{m}m ago"),
        m @ 60..1440 => format!("{}h ago", m / 60),
        m if m < 2880 => "Yesterday".into(),
        m => format!("{}d ago", m / 1440),
    }
}

impl Reader {
    fn run(orders: Receiver<Order>) -> Result<()> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        let mut r = Self {
            uia: unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }?,
            window: HWND::default(),
            before: None,
            live: Vec::new(),
            next: 1,
            blank: 0,
        };
        r.window = unsafe { FindWindowW(POP_UP, w!("New notification")) }.unwrap_or_default();
        let mut round = 0u32;
        loop {
            match orders.recv_timeout(PAUSE) {
                Ok(o) => r.carry_out(o),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if round % 12 == 0 {
                ON.store(wanted(), Relaxed);
            }
            r.watch(round);
            round = round.wrapping_add(1);
        }
        r.reveal();
        Ok(())
    }

    /// Makes the pop-up window of Windows invisible and lets clicks through it.
    fn conceal(&mut self) {
        unsafe {
            let ex = GetWindowLongW(self.window, GWL_EXSTYLE);
            let clear = (WS_EX_LAYERED | WS_EX_TRANSPARENT).0 as i32;
            if ex & clear != clear {
                self.before = Some(ex & !clear);
                SetWindowLongW(self.window, GWL_EXSTYLE, ex | clear);
                let _ = SetLayeredWindowAttributes(self.window, COLORREF(0), 0, LWA_ALPHA);
            } else if self.before.is_none() {
                // Left so by an earlier run that was ended by force.
                self.before = Some(ex & !clear);
            }
        }
    }

    fn reveal(&mut self) {
        if let Some(ex) = self.before.take()
            && unsafe { IsWindow(Some(self.window)) }.as_bool()
        {
            unsafe {
                let _ = SetLayeredWindowAttributes(self.window, COLORREF(0), 255, LWA_ALPHA);
                SetWindowLongW(self.window, GWL_EXSTYLE, ex);
            }
        }
    }

    /// The pop-up window has another title in other languages, so go by what is in it.
    fn find(&self) -> Option<HWND> {
        let mut h = HWND::default();
        loop {
            h = unsafe { FindWindowExW(None, Some(h), POP_UP, None) }.ok().filter(|h| !h.is_invalid())?;
            if !cloaked(h) && sys::program_of(h).ends_with("\\shellexperiencehost.exe") && self.is_pop_up(h) {
                return Some(h);
            }
        }
    }

    fn is_pop_up(&self, h: HWND) -> bool {
        unsafe {
            let id = VARIANT::from("ToastCenterScrollViewer");
            self.uia
                .CreatePropertyCondition(UIA_AutomationIdPropertyId, &id)
                .and_then(|c| self.uia.ElementFromHandle(h)?.FindFirst(TreeScope_Descendants, &c))
                .is_ok()
        }
    }

    fn watch(&mut self, round: u32) {
        if !unsafe { IsWindow(Some(self.window)) }.as_bool() {
            self.before = None;
            self.window = HWND::default();
            if round % 3 == 0 {
                self.window = self.find().unwrap_or_default();
            }
        }
        if self.window.is_invalid() {
            return self.end_missing(&[]);
        }
        if !ON.load(Relaxed) {
            self.reveal();
            return self.end_missing(&[]);
        }
        if cloaked(self.window) {
            self.blank = 0;
            self.conceal();
            return self.end_missing(&[]);
        }
        if self.blank < PATIENCE {
            self.conceal();
        }
        let found = self.read().unwrap_or_default();
        if found.is_empty() && self.live.is_empty() {
            // Something we do not understand: better a Windows pop-up than none.
            self.blank += 1;
            if self.blank == PATIENCE {
                self.reveal();
            }
            return;
        }
        self.blank = 0;
        let mut here = Vec::new();
        for f in found {
            here.push(self.meet(f));
        }
        self.end_missing(&here);
    }

    fn end_missing(&mut self, here: &[u64]) {
        self.live.retain(|l| {
            let stays = here.contains(&l.note.key);
            if !stays {
                tell(News::Ended(l.note.key));
            }
            stays
        });
    }

    fn read(&self) -> Result<Vec<Found>> {
        let mut out: Vec<Found> = Vec::new();
        unsafe {
            let cache = self.uia.CreateCacheRequest()?;
            for p in [UIA_AutomationIdPropertyId, UIA_NamePropertyId, UIA_ControlTypePropertyId, UIA_ClassNamePropertyId] {
                cache.AddProperty(p)?;
            }
            let root = self.uia.ElementFromHandle(self.window)?;
            let all = root.FindAllBuildCache(TreeScope_Descendants, &self.uia.CreateTrueCondition()?, &cache)?;
            for i in 0..all.Length()? {
                let e = all.GetElement(i)?;
                let text = |s: Result<BSTR>| String::from_utf16_lossy(&s.unwrap_or_default());
                let (id, name, class) =
                    (text(e.CachedAutomationId()), text(e.CachedName()), text(e.CachedClassName()));
                if class == "FlexibleToastView" || id.ends_with("ToastView") {
                    let (app, lines, buttons) = Default::default();
                    out.push(Found { app, lines, element: e, buttons, typing: false });
                    continue;
                }
                let Some(f) = out.last_mut() else { continue };
                let kind = e.CachedControlType()?;
                match id.as_str() {
                    "SenderName" => f.app = name,
                    "VerbButton" => f.buttons.push((name, e)),
                    "VerbText" => {}
                    _ if kind == UIA_EditControlTypeId => f.typing = true,
                    _ if kind == UIA_TextControlTypeId && !name.trim().is_empty() => f.lines.push(name),
                    _ => {}
                }
            }
        }
        // While it is being built, the text is missing.
        out.retain(|f| !f.lines.is_empty());
        Ok(out)
    }

    /// Matches a notification to the ones already on screen, or shows it. Returns its key.
    fn meet(&mut self, f: Found) -> u64 {
        let mut lines = f.lines.into_iter();
        let title = lines.next().unwrap_or_default();
        let body = lines.collect::<Vec<_>>().join("\n");
        let (actions, buttons): (Vec<_>, Vec<_>) =
            if f.typing { Default::default() } else { f.buttons.into_iter().filter(|b| !b.0.is_empty()).unzip() };
        let same = |l: &&mut Live| {
            l.note.title == title
                && l.note.app == f.app
                && unsafe { self.uia.CompareElements(&l.element, &f.element) }.is_ok_and(|b| b.as_bool())
        };
        if let Some(l) = self.live.iter_mut().find(same) {
            l.buttons = buttons;
            if l.note.body != body || l.note.actions != actions {
                (l.note.body, l.note.actions) = (body, actions);
                tell(News::Text(l.note.key, l.note.body.clone(), l.note.actions.clone()));
            }
            return l.note.key;
        }
        let mut note = Note { key: self.next, when: now(), app: f.app, title, body, actions, ..Default::default() };
        self.next += 1;
        // Another one from the same app has its picture.
        let past = PAST.lock().unwrap().iter().find(|p| p.app == note.app).map(|p| p.icon.clone());
        note.icon = past.unwrap_or_else(|| {
            let path = APPS.lock().unwrap().get(&note.app).cloned()?;
            art::load_app(&note.app, &path, PICTURE).map(Arc::new)
        });
        tell(News::Show(note.clone()));
        ask(Task::Identify(note.clone()));
        let key = note.key;
        self.live.push(Live { note, element: f.element, buttons });
        key
    }

    fn carry_out(&mut self, o: Order) {
        let live = |k: u64| self.live.iter().find(|l| l.note.key == k);
        match o {
            Order::Open(k) => {
                if !live(k).is_some_and(|l| invoke(&l.element).is_ok()) {
                    // Windows' own pop-up is gone; open the app itself.
                    ask(Task::Open(Which::Key(k)));
                }
            }
            Order::Press(k, i) => {
                let _ = live(k).and_then(|l| l.buttons.get(i)).map(invoke);
            }
            Order::Hide(k) => {
                let _ = live(k).map(|l| self.press_part(&l.element, "DismissButton"));
            }
        }
    }

    fn press_part(&self, e: &IUIAutomationElement, id: &str) -> Result<()> {
        unsafe {
            let c = self.uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id))?;
            invoke(&e.FindFirst(TreeScope_Descendants, &c)?)
        }
    }
}

fn invoke(e: &IUIAutomationElement) -> Result<()> {
    unsafe {
        // The user clicked us, so we may pass on the right to come to the front.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)?.Invoke()
    }
}

fn read_past(n: &UserNotification) -> Result<Note> {
    let app = n.AppInfo()?;
    let mut lines = Vec::new();
    for b in n.Notification()?.Visual()?.Bindings()? {
        for t in b.GetTextElements()? {
            lines.push(t.Text()?.to_string_lossy());
        }
        if !lines.is_empty() {
            break;
        }
    }
    lines.retain(|l| !l.trim().is_empty());
    let name = app.DisplayInfo()?.DisplayName()?.to_string_lossy();
    let title = if lines.is_empty() { name.clone() } else { lines.remove(0) };
    Ok(Note {
        id: Some(n.Id()?),
        when: n.CreationTime()?.universal_time,
        app: name,
        app_id: app.AppUserModelId()?.to_string_lossy(),
        title,
        body: lines.join("\n"),
        ..Default::default()
    })
}

// ---- The list ----

/// Size to load pictures of apps in, in pixels.
const PICTURE: i32 = 72;

/// Installed apps: how to open them, by name.
static APPS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

struct Keeper {
    listener: UserNotificationListener,
    icons: HashMap<String, Icon>,
    /// Past notifications already read, by number.
    known: HashMap<u32, Note>,
    /// Windows' numbers for those shown as banners.
    numbers: HashMap<u64, u32>,
}

impl Keeper {
    fn run(tasks: Receiver<Task>) -> Result<()> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        let listener = UserNotificationListener::Current()?;
        if listener.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
            return Ok(());
        }
        let mut k = Self { listener, icons: HashMap::new(), known: HashMap::new(), numbers: HashMap::new() };
        k.list();
        if let Ok(all) = crate::files::list(&crate::files::Place::Apps, || false) {
            *APPS.lock().unwrap() = all.into_iter().map(|e| (e.name, e.path)).collect();
        }
        loop {
            match tasks.recv_timeout(Duration::from_secs(10)) {
                Ok(t) => k.carry_out(t),
                Err(RecvTimeoutError::Timeout) => k.list(),
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    fn carry_out(&mut self, t: Task) {
        let number = |w: Which| match w {
            Which::Id(id) => Some(id),
            Which::Key(k) => self.numbers.get(&k).copied(),
        };
        match t {
            Task::Look => {}
            Task::Identify(note) => {
                self.list();
                let past = PAST.lock().unwrap();
                let found = past.iter().find(|p| {
                    p.title == note.title && p.app == note.app && (p.when - note.when).abs() < 300_000_000
                });
                if let Some(p) = found {
                    self.numbers.extend(p.id.map(|id| (note.key, id)));
                    if note.icon.is_none() && p.icon.is_some() {
                        tell(News::Icon(note.key, p.icon.clone()));
                    }
                }
                return;
            }
            Task::Open(w) => {
                let Some(id) = number(w) else { return };
                let note = PAST.lock().unwrap().iter().find(|n| n.id == Some(id)).cloned();
                let Some(n) = note else { return };
                let path = format!("shell:AppsFolder\\{}", n.app_id);
                // Some programs send notifications under a name that cannot be opened.
                if !n.app_id.is_empty() && sys::icon(&path, 32).is_ok() {
                    sys::open(&path);
                }
                let _ = self.listener.RemoveNotification(id);
            }
            Task::Remove(w) => {
                let _ = number(w).map(|id| self.listener.RemoveNotification(id));
            }
            Task::RemoveAll => drop(self.listener.ClearNotifications()),
        }
        self.list();
    }

    /// Reads the notifications Windows keeps.
    fn list(&mut self) {
        let all = self.listener.GetNotificationsAsync(NotificationKinds::Toast).and_then(|a| a.join());
        let Ok(all) = all else { return };
        // Windows takes long to say which app one is from, so ask about each only once.
        let mut known = std::mem::take(&mut self.known);
        let mut notes = Vec::new();
        for n in all {
            let (Ok(id), Ok(time)) = (n.Id(), n.CreationTime()) else { continue };
            let old = known.remove(&id).filter(|o| o.when == time.universal_time);
            if let Some(note) = old.or_else(|| read_past(&n).ok()) {
                self.known.insert(id, note.clone());
                notes.push(note);
            }
        }
        notes.sort_by_key(|n| std::cmp::Reverse(n.when));
        notes.truncate(40);
        for n in &mut notes {
            let load = || {
                let path = format!("shell:AppsFolder\\{}", n.app_id);
                art::load_app(&n.app, &path, PICTURE).map(Arc::new)
            };
            n.icon = self.icons.entry(n.app_id.clone()).or_insert_with(load).clone();
        }
        let ids = |v: &[Note]| v.iter().map(|n| (n.id, n.when)).collect::<Vec<_>>();
        let mut past = PAST.lock().unwrap();
        let changed = ids(&past) != ids(&notes);
        *past = notes;
        drop(past);
        if changed {
            crate::post(crate::BAR.load(Relaxed), crate::MSG_PANEL, 0, 0);
        }
    }
}

// ---- Drawing ----

const W: f32 = 344.0;
const RADIUS: f32 = 20.0;
const ICON: f32 = 38.0;
const TEXT_X: f32 = 61.0;
const LINE: f32 = 17.0;
/// Room for the shadow around a banner.
const SHADOW: f32 = 26.0;
const MARGIN: f32 = 11.0;
const GAP: f32 = 9.0;
const PILL: f32 = 26.0;
const MOST_LINES: u32 = 4;
/// How long a banner stays at least.
const STAY: Duration = Duration::from_secs(5);

fn ink(dark: bool) -> Color {
    if dark { rgba(1.0, 1.0, 1.0, 0.92) } else { rgba(0.0, 0.0, 0.0, 0.86) }
}

impl Note {
    pub fn age(&self) -> String {
        ago(self.when, now())
    }

    /// Picture, title, time and text of a notification inside `r`.
    pub fn draw(&self, p: &Painter, r: Rect, lines: u32, dark: bool) -> Result<()> {
        let c = ink(dark);
        let pic = Rect::new(r.x + 12.0, r.y + 12.0, ICON, ICON);
        match self.icon.as_deref() {
            Some((i, style)) => art::app(p, i, *style, pic)?,
            None => {
                art::draw_tile(p, pic, rgba(1.0, 0.42, 0.38, 1.0), rgba(0.96, 0.20, 0.20, 1.0))?;
                p.symbol('\u{EA8F}', pic, 19.0, rgba(1.0, 1.0, 1.0, 1.0))?;
            }
        }
        let w = r.w - TEXT_X - 14.0;
        // Short text stands in the middle beside the picture.
        let top = r.y + 11.0 + ((ICON - LINE * (1 + lines) as f32) / 2.0).max(0.0);
        let age = p.fit(&self.age(), Rect::new(r.x + TEXT_X, top, w, LINE), 11.5, 400, Align::Right, 1)?;
        p.put(&age, Color { a: c.a * 0.5, ..c });
        let title = Rect::new(r.x + TEXT_X, top, w - age.bounds.w - 8.0, LINE);
        p.put(&p.fit(&self.title, title, 13.0, 600, Align::Left, 1)?, c);
        let text = Rect::new(r.x + TEXT_X, top + LINE, w, LINE * lines as f32 + 2.0);
        p.put(&p.fit(&self.body, text, 13.0, 400, Align::Left, lines.max(2))?, c);
        Ok(())
    }

    /// How many lines the text needs in a banner.
    fn lines(&self, gfx: &Gfx) -> u32 {
        if self.body.trim().is_empty() {
            return 0;
        }
        let tall = Cell::new(LINE);
        let measure = |p: &Painter| {
            let r = Rect::new(0.0, 0.0, W - TEXT_X - 14.0, 400.0);
            tall.set(p.fit(&self.body, r, 13.0, 400, Align::Left, 9)?.bounds.h);
            Ok(())
        };
        let _ = Surface::new(8, 8).and_then(|s| gfx.paint(&s, 1.0, &[], measure));
        ((tall.get() / LINE).round() as u32).clamp(1, MOST_LINES)
    }
}

/// The round button that takes a notification away.
pub fn draw_close(p: &Painter, r: Rect, hot: bool, dark: bool) {
    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let k = if hot { 0.10 } else { 0.0 };
    let back = if dark { rgba(0.33 + k, 0.33 + k, 0.35 + k, 1.0) } else { rgba(0.93 - k, 0.93 - k, 0.94 - k, 1.0) };
    p.dot(x, y, 10.0, back);
    p.ring(x, y, 9.75, 0.5, Color { a: 0.18, ..ink(dark) });
    for d in [1.0, -1.0] {
        p.line(v(x - 3.2, y - 3.2 * d), v(x + 3.2, y + 3.2 * d), 1.4, ink(dark));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Body,
    Close,
    Pill(usize),
}

fn height(lines: u32, pills: bool) -> f32 {
    (24.0 + LINE * (1 + lines) as f32).max(24.0 + ICON) + if pills { PILL + 9.0 } else { 0.0 }
}

/// The parts of a banner that can be clicked, what lies on top first.
fn parts(h: f32, pills: usize) -> Vec<(Rect, Part)> {
    let mut v = vec![(Rect::new(-7.0, -7.0, 21.0, 21.0), Part::Close)];
    let n = pills.min(3);
    let w = (W - TEXT_X - 14.0 - 7.0 * n.saturating_sub(1) as f32) / n.max(1) as f32;
    for i in 0..n {
        v.push((Rect::new(TEXT_X + (w + 7.0) * i as f32, h - PILL - 11.0, w, PILL), Part::Pill(i)));
    }
    v.push((Rect::new(0.0, 0.0, W, h), Part::Body));
    v
}

fn part_at(parts: &[(Rect, Part)], x: f32, y: f32) -> Option<Part> {
    parts.iter().find(|p| p.0.contains(x, y)).map(|p| p.1)
}

/// Draws a banner with its corner at `(ox, oy)`.
fn draw_banner(p: &Painter, n: &Note, at: (f32, f32), lines: u32, pills: usize, hover: Option<Part>, dark: bool) -> Result<()> {
    let h = height(lines, pills > 0);
    n.draw(p, Rect::new(at.0, at.1, W, h), lines, dark)?;
    let c = ink(dark);
    for (r, part) in parts(h, pills) {
        let r = Rect::new(r.x + at.0, r.y + at.1, r.w, r.h);
        let hot = hover == Some(part);
        match part {
            Part::Close if hover.is_some() => draw_close(p, r, hot, dark),
            Part::Pill(i) => {
                p.fill(r, PILL / 2.0, Color { a: if hot { 0.24 } else { 0.13 }, ..c });
                p.put(&p.fit(&n.actions[i], r, 12.5, 500, Align::Center, 1)?, c);
            }
            _ => {}
        }
    }
    Ok(())
}

// ---- Banners on screen ----

const MSG_NEWS: u32 = WM_APP + 1;
const TIMER: usize = 1;
const CLASS: PCWSTR = w!("MacNotification");

thread_local!(static SCREEN: RefCell<Option<Banners>> = const { RefCell::new(None) });

struct Banner {
    hwnd: HWND,
    note: Note,
    born: Instant,
    /// Windows still shows its own, so its buttons work.
    live: bool,
    lines: u32,
    /// Distance from the top of the first banner, now and where it goes.
    y: f32,
    goal: f32,
    /// 1 is beyond the edge of the screen, 0 is in place.
    slide: f32,
    leaving: bool,
    hover: Option<Part>,
    /// Pressed part and where on the screen.
    down: Option<(Part, i32)>,
    drag: f32,
    /// Glass for the shape it was made for: height and top, in pixels.
    glass: (i32, i32, Vec<u32>),
    surface: Surface,
}

struct Banners {
    gfx: Gfx,
    host: HWND,
    scale: f32,
    dark: bool,
    /// Right edge of the screen and top of the first banner, in pixels.
    corner: (i32, i32),
    /// Another screen follows at the right, so nothing may slide out there.
    neighbour: bool,
    /// The screen behind the banners, from before the first one appeared.
    behind: Option<Surface>,
    all: Vec<Banner>,
    last: Instant,
}

impl Banner {
    fn pills(&self) -> usize {
        if self.live && (self.hover.is_some() || self.born.elapsed() > STAY * 2) { self.note.actions.len().min(3) } else { 0 }
    }

    fn height(&self) -> f32 {
        height(self.lines, self.pills() > 0)
    }
}

impl Banners {
    fn news(&mut self) {
        for n in std::mem::take(&mut *INBOX.lock().unwrap()) {
            match n {
                News::Show(note) => drop(self.add(note)),
                News::Text(k, body, actions) => {
                    if let Some(b) = self.all.iter_mut().find(|b| b.note.key == k) {
                        (b.note.body, b.note.actions) = (body, actions);
                        b.lines = b.note.lines(&self.gfx);
                    }
                    self.arrange();
                    self.draw_all();
                }
                News::Icon(k, icon) => {
                    if let Some(b) = self.all.iter_mut().find(|b| b.note.key == k) {
                        b.note.icon = icon;
                    }
                    self.draw_all();
                }
                News::Ended(k) => {
                    if let Some(b) = self.all.iter_mut().find(|b| b.note.key == k) {
                        b.live = false;
                    }
                    self.arrange();
                    self.draw_all();
                }
            }
        }
        self.pace();
    }

    fn add(&mut self, note: Note) -> Result<()> {
        if self.all.is_empty() {
            unsafe {
                let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
                let m = mi.rcMonitor;
                self.scale = GetDpiForWindow(self.host).max(96) as f32 / 96.0;
                self.dark = sys::dark_mode();
                let top = m.top + ((crate::BAR_H + MARGIN) * self.scale) as i32;
                self.corner = (m.right, top);
                self.neighbour = !MonitorFromPoint(POINT { x: m.right + 9, y: top }, MONITOR_DEFAULTTONULL).is_invalid();
                let w = ((W + MARGIN + 2.0 * SHADOW) * self.scale) as i32;
                self.behind = Some(Surface::from_screen(m.right - w, m.top, w, m.bottom - m.top)?);
            }
            self.last = Instant::now();
        }
        let hwnd = window()?;
        let lines = note.lines(&self.gfx);
        self.all.insert(
            0,
            Banner {
                hwnd,
                note,
                born: Instant::now(),
                live: true,
                lines,
                y: 0.0,
                goal: 0.0,
                slide: 1.0,
                leaving: false,
                hover: None,
                down: None,
                drag: 0.0,
                glass: (0, 0, Vec::new()),
                surface: Surface::new(1, 1)?,
            },
        );
        // Only a few fit; the oldest make room, but stay in the list under the clock.
        self.all.iter_mut().filter(|b| !b.leaving).skip(4).for_each(|b| b.leaving = true);
        self.arrange();
        self.draw_all();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }

    fn arrange(&mut self) {
        let mut y = 0.0;
        for b in self.all.iter_mut() {
            b.goal = y;
            if !b.leaving {
                y += b.height() + GAP;
            }
        }
    }

    fn draw_all(&mut self) {
        for i in 0..self.all.len() {
            let _ = self.draw(i);
        }
    }

    fn place(&self, b: &Banner) -> (i32, i32) {
        let out = if self.neighbour { 0.0 } else { b.slide * (W + MARGIN + SHADOW) };
        let x = self.corner.0 as f32 + (out + b.drag - W - MARGIN - SHADOW) * self.scale;
        (x.round() as i32, self.corner.1 + ((b.y - SHADOW) * self.scale).round() as i32)
    }

    fn draw(&mut self, i: usize) -> Result<()> {
        let s = self.scale;
        let b = &self.all[i];
        let h = b.height();
        let win = (((W + 2.0 * SHADOW) * s) as i32, ((h + 2.0 * SHADOW) * s) as i32);
        // Glass shows what is behind the place it goes to.
        let top = self.corner.1 + ((b.goal - SHADOW) * s) as i32;
        if (b.glass.0, b.glass.1) != (win.1, top) {
            let Some(behind) = &self.behind else { return Ok(()) };
            let geo = backdrop::Panel {
                win,
                x: SHADOW * s,
                y: SHADOW * s,
                w: W * s,
                h: h * s,
                radius: RADIUS * s,
                scale: s,
            };
            let px = backdrop::panel(&geo, behind, 0, top, self.dark);
            let surface = Surface::new(win.0, win.1)?;
            let b = &mut self.all[i];
            (b.glass, b.surface) = ((win.1, top, px), surface);
        }
        let b = &self.all[i];
        self.gfx.paint(&b.surface, s, &b.glass.2, |p| {
            draw_banner(p, &b.note, (SHADOW, SHADOW), b.lines, b.pills(), b.hover, self.dark)
        })?;
        self.show(b)
    }

    fn show(&self, b: &Banner) -> Result<()> {
        let (x, y) = self.place(b);
        let gone = if self.neighbour { b.slide } else { 0.0 }.max(b.drag / W);
        b.surface.present_faded(b.hwnd, x, y, 1.0 - gone)
    }

    /// One step of movement; also ends the banners whose time is over.
    fn step(&mut self) {
        let dt = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = Instant::now();
        let mut again = false;
        for b in &mut self.all {
            let busy = b.live || b.hover.is_some() || b.down.is_some();
            if !busy && b.born.elapsed() > STAY && !b.leaving {
                b.leaving = true;
                again = true;
            }
        }
        // Pointing at one, or its time, may change its height.
        let shape = |b: &Banner| ((b.height() + 2.0 * SHADOW) * self.scale) as i32;
        let grown = self.all.iter().any(|b| shape(b) != b.glass.0);
        if again || grown {
            self.arrange();
            self.draw_all();
        }
        for i in 0..self.all.len() {
            let b = &mut self.all[i];
            let before = (b.y, b.slide, b.drag);
            let ease = |from: f32, to: f32, speed: f32, near: f32| {
                let x = from + (to - from) * (1.0 - (-dt * speed).exp());
                if (to - x).abs() < near { to } else { x }
            };
            b.y = ease(b.y, b.goal, 14.0, 0.3);
            b.slide = if b.leaving { (b.slide + dt * (0.8 + 9.0 * b.slide)).min(1.0) } else { ease(b.slide, 0.0, 11.0, 0.002) };
            if b.down.is_none() && !b.leaving {
                b.drag = ease(b.drag, 0.0, 16.0, 0.5);
            }
            if before != (b.y, b.slide, b.drag) {
                let _ = self.show(&self.all[i]);
            }
        }
        self.all.retain(|b| {
            let done = b.leaving && b.slide >= 1.0;
            if done {
                let _ = unsafe { DestroyWindow(b.hwnd) };
            }
            !done
        });
        if self.all.is_empty() {
            self.behind = None;
        }
        self.pace();
    }

    fn pace(&self) {
        let moving = |b: &Banner| b.y != b.goal || b.slide != 0.0 || b.leaving || (b.drag != 0.0 && b.down.is_none());
        unsafe {
            match (self.all.is_empty(), self.all.iter().any(moving)) {
                (true, _) => drop(KillTimer(Some(self.host), TIMER)),
                (_, true) => drop(SetTimer(Some(self.host), TIMER, 10, None)),
                _ => drop(SetTimer(Some(self.host), TIMER, 100, None)),
            }
        }
    }

    fn mouse(&mut self, h: HWND, msg: u32, x: i32, y: i32) {
        let Some(i) = self.all.iter().position(|b| b.hwnd == h) else { return };
        let s = self.scale;
        let across = self.place(&self.all[i]).0 + x;
        let b = &mut self.all[i];
        if b.leaving {
            return;
        }
        let at = part_at(&parts(b.height(), b.pills()), x as f32 / s - SHADOW, y as f32 / s - SHADOW);
        let before = b.hover;
        match msg {
            WM_MOUSEMOVE => {
                if b.hover.is_none() && at.is_some() {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: h,
                        dwHoverTime: 0,
                    };
                    let _ = unsafe { TrackMouseEvent(&mut t) };
                }
                if let Some((_, from)) = b.down {
                    b.drag = ((across - from) as f32 / s).max(0.0);
                    let _ = self.show(&self.all[i]);
                    return;
                }
                b.hover = at;
            }
            WM_MOUSELEAVE => b.hover = None,
            WM_LBUTTONDOWN => {
                b.down = at.map(|p| (p, across));
                unsafe { SetCapture(h) };
            }
            WM_LBUTTONUP => {
                let _ = unsafe { ReleaseCapture() };
                let Some((part, _)) = b.down.take() else { return };
                if b.drag > 70.0 {
                    // Pushed off the screen, as with two fingers on the Mac.
                    b.leaving = true;
                    b.slide = 0.3;
                    send(Order::Hide(b.note.key));
                } else if at == Some(part) && b.drag < 5.0 {
                    b.leaving = true;
                    let k = b.note.key;
                    match part {
                        Part::Body if b.live => send(Order::Open(k)),
                        Part::Body => ask(Task::Open(Which::Key(k))),
                        Part::Close => {
                            send(Order::Hide(k));
                            ask(Task::Remove(Which::Key(k)));
                        }
                        Part::Pill(n) => send(Order::Press(k, n)),
                    }
                }
                self.arrange();
            }
            _ => {}
        }
        if before != self.all[i].hover {
            self.arrange();
            self.draw_all();
        }
        self.pace();
    }
}

fn window() -> Result<HWND> {
    let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    unsafe {
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        CreateWindowExW(ex, CLASS, w!("Notification"), WS_POPUP, 0, 0, 1, 1, None, None, Some(me), None)
    }
}

fn with_banners(f: impl FnOnce(&mut Banners)) {
    SCREEN.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut()
            && let Some(b) = s.as_mut()
        {
            f(b);
        }
    });
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        MSG_NEWS => with_banners(Banners::news),
        WM_TIMER => with_banners(Banners::step),
        WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let (x, y) = crate::point(lp);
            with_banners(|b| b.mouse(h, msg, x, y));
        }
        WM_CLOSE => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    LRESULT(0)
}

fn banners() -> Result<()> {
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: GetModuleHandleW(None)?.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        });
        let host = window()?;
        let b = Banners {
            gfx: Gfx::new()?,
            host,
            scale: 1.0,
            dark: true,
            corner: (0, 0),
            neighbour: false,
            behind: None,
            all: Vec::new(),
            last: Instant::now(),
        };
        SCREEN.with(|s| *s.borrow_mut() = Some(b));
        HOST.store(host.0 as isize, Relaxed);
        crate::post(host.0 as isize, MSG_NEWS, 0, 0);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        HOST.store(0, Relaxed);
        // Release Direct2D before the thread is torn down.
        if let Some(b) = SCREEN.with(|s| s.take()) {
            for h in b.all.iter().map(|b| b.hwnd).chain([host]) {
                let _ = DestroyWindow(h);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn sample(id: u32, app: &str, title: &str, body: &str) -> Note {
        let icon = art::load_app(app, "", 72).map(Arc::new);
        Note {
            key: id as u64,
            id: Some(id),
            when: now() - 4_000_000_000 * (id as i64 - 1),
            app: app.into(),
            title: title.into(),
            body: body.into(),
            icon,
            ..Default::default()
        }
    }

    pub fn fill() {
        *PAST.lock().unwrap() = vec![
            sample(1, "Claude", "Claude", "Your answer is ready."),
            sample(2, "Microsoft Teams", "Sam Lee", "Can you look at the draft before the meeting this afternoon? Thank you!"),
            sample(4, "Nothing", "Battery Low", "Plug in your PC."),
        ];
    }

    #[test]
    fn ages_read_like_the_mac() {
        let m = 600_000_000;
        let at = |n: i64| ago(0, n * m);
        assert_eq!([at(0), at(1), at(59), at(60)], ["now", "1m ago", "59m ago", "1h ago"]);
        assert_eq!([at(1439), at(1440), at(2880)], ["23h ago", "Yesterday", "2d ago"]);
        // A clock that was set back.
        assert_eq!(ago(9 * m, 0), "now");
    }

    #[test]
    fn every_part_of_a_banner_can_be_clicked() {
        for n in 0..5 {
            let h = height(2, n > 0);
            let all = parts(h, n);
            for (r, p) in &all[..all.len() - 1] {
                assert_eq!(part_at(&all, r.x + r.w / 2.0, r.y + r.h / 2.0), Some(*p));
            }
            assert_eq!(part_at(&all, W / 2.0, 30.0), Some(Part::Body));
            assert_eq!(part_at(&all, W + 1.0, 30.0), None);
            assert!(all.iter().all(|(r, _)| r.x + r.w <= W + 0.01 && r.y + r.h <= h));
        }
    }

    #[test]
    fn a_banner_grows_with_its_text() {
        assert_eq!(height(0, false), height(1, false));
        assert!(height(4, false) > height(2, false) && height(2, true) > height(2, false));
        let gfx = Gfx::new().unwrap();
        let lines = |t: &str| sample(1, "x", "t", t).lines(&gfx);
        assert_eq!((lines(""), lines("Short"), lines("a\nb")), (0, 1, 2));
        assert_eq!(lines(&"word ".repeat(200)), MOST_LINES);
    }

    /// Draws banners to NOTIFY_PREVIEW: `cargo test notify_preview -- --ignored`
    #[test]
    #[ignore = "writes a picture for a person to look at"]
    fn notify_preview() {
        use windows::Win32::System::Com::*;
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let gfx = Gfx::new().unwrap();
        let s = Surface::new(1200, 760).unwrap();
        let mut long = sample(2, "Microsoft Teams", "Sam Lee", "Can you look at the draft before the meeting this afternoon? I have moved the second part to the end, so that it is easier to follow.");
        long.actions = vec!["Accept".into(), "Decline".into()];
        let notes = [
            (sample(1, "Claude", "Claude", "Your answer is ready."), 0, None),
            (long.clone(), 0, None),
            (long, 2, Some(Part::Pill(0))),
            (sample(5, "Nothing", "Battery Low", ""), 0, None),
        ];
        gfx.paint(&s, 1.5, &[], |p| {
            for (x, dark) in [(20.0, true), (420.0, false)] {
                let back = if dark { rgba(0.24, 0.30, 0.38, 1.0) } else { rgba(0.65, 0.75, 0.85, 1.0) };
                p.fill(Rect::new(x - 20.0, 0.0, 400.0, 507.0), 0.0, back);
                let mut y = 16.0;
                for (n, pills, hover) in &notes {
                    let lines = n.lines(&gfx);
                    let h = height(lines, *pills > 0);
                    let glass = if dark { rgba(0.17, 0.18, 0.20, 1.0) } else { rgba(0.94, 0.95, 0.96, 1.0) };
                    p.fill(Rect::new(x, y, W, h), RADIUS, glass);
                    draw_banner(p, n, (x, y), lines, *pills, *hover, dark)?;
                    y += h + GAP;
                }
            }
            Ok(())
        })
        .unwrap();
        let mut raw = format!("{} {}\n", s.w, s.h).into_bytes();
        raw.extend(s.pixels().iter().flat_map(|p| p.to_le_bytes()));
        std::fs::write(std::env::var("NOTIFY_PREVIEW").unwrap(), raw).unwrap();
    }
}
