//! The System Settings window. It changes what can be changed safely from here, and links to
//! the matching page of the Windows settings for the rest.

use crate::chrome::{self, Light};
use crate::controls::{Order, STATE, State, send};
use crate::gfx::*;
use crate::{backdrop, files, sys, takeover};
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const CLASS: PCWSTR = w!("MacSettings");
const SIDE: f32 = 224.0;
const BAR: f32 = 52.0;
const SIZE: (f32, f32) = (780.0, 640.0);
const FIELD: Rect = Rect { x: 12.0, y: 52.0, w: SIDE - 24.0, h: 28.0 };
const TOP: f32 = 90.0;
const CARD: f32 = 46.0;
const EDGE: f32 = 20.0;
const MSG_NEWS: u32 = WM_APP + 1;
const BLUE: Color = rgba(0.0, 0.478, 1.0, 1.0);
const WHITE: Color = rgba(1.0, 1.0, 1.0, 1.0);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Page {
    Wifi,
    Bluetooth,
    Network,
    Battery,
    General,
    Accessibility,
    Appearance,
    Dock,
    Displays,
    Wallpaper,
    Notifications,
    Sound,
    Focus,
    LockScreen,
    Privacy,
    Users,
    Keyboard,
    Mouse,
    Printers,
}

const BLUE_T: (f32, f32, f32) = (0.0, 0.48, 1.0);
const GREY_T: (f32, f32, f32) = (0.55, 0.55, 0.58);
const RED_T: (f32, f32, f32) = (1.0, 0.27, 0.23);

/// Page, name, sign, the colour behind it, and whether a gap follows.
type Entry = (Page, &'static str, char, (f32, f32, f32), bool);
const PAGES: [Entry; 19] = [
    (Page::Wifi, "Wi‑Fi", '\u{E701}', BLUE_T, false),
    (Page::Bluetooth, "Bluetooth", '\u{E702}', BLUE_T, false),
    (Page::Network, "Network", '\u{E774}', BLUE_T, false),
    (Page::Battery, "Battery", '\u{E83F}', (0.20, 0.78, 0.35), true),
    (Page::General, "General", '\u{E713}', GREY_T, false),
    (Page::Accessibility, "Accessibility", '\u{E776}', BLUE_T, false),
    (Page::Appearance, "Appearance", '\u{E793}', (0.12, 0.12, 0.14), false),
    (Page::Dock, "Desktop & Dock", '\u{E75B}', (0.12, 0.12, 0.14), false),
    (Page::Displays, "Displays", '\u{E706}', BLUE_T, false),
    (Page::Wallpaper, "Wallpaper", '\u{E91B}', (0.20, 0.68, 0.90), true),
    (Page::Notifications, "Notifications", '\u{EA8F}', RED_T, false),
    (Page::Sound, "Sound", '\u{E767}', (1.0, 0.18, 0.33), false),
    (Page::Focus, "Focus", '\u{E708}', (0.35, 0.34, 0.84), true),
    (Page::LockScreen, "Lock Screen", '\u{E72E}', (0.12, 0.12, 0.14), false),
    (Page::Privacy, "Privacy & Security", '\u{E72E}', BLUE_T, false),
    (Page::Users, "Users & Groups", '\u{E716}', BLUE_T, true),
    (Page::Keyboard, "Keyboard", '\u{E765}', GREY_T, false),
    (Page::Mouse, "Mouse & Trackpad", '\u{E962}', GREY_T, false),
    (Page::Printers, "Printers & Scanners", '\u{E749}', GREY_T, false),
];

/// Words that also lead to a page when searching.
fn words(p: Page) -> &'static str {
    match p {
        Page::Wifi => "wireless internet",
        Page::Network => "ethernet vpn proxy hotspot internet",
        Page::Battery => "power sleep energy",
        Page::General => "about update storage startup login language region date time name memory",
        Page::Accessibility => "text size contrast magnifier captions narrator",
        Page::Appearance => "dark light mode theme colour color",
        Page::Dock => "taskbar finder explorer folders",
        Page::Displays => "brightness resolution scale night light screen monitor",
        Page::Wallpaper => "background picture",
        Page::Sound => "volume speaker microphone mute output input",
        Page::Focus => "do not disturb",
        Page::LockScreen => "password screen saver sign in",
        Page::Privacy => "camera microphone location security antivirus",
        Page::Users => "account family password",
        Page::Keyboard => "repeat typing layout input",
        Page::Mouse => "touchpad pointer speed scroll",
        _ => "",
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Flag {
    Wifi,
    Bluetooth,
    Mute,
    Finder,
    Taskbar,
    Banners,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Level {
    Volume,
    Brightness,
    Mouse,
    KeyRate,
    KeyDelay,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Switch(&'static str, Flag),
    Slider(&'static str, Level, &'static str, &'static str),
    Value(&'static str, String),
    /// A page of the Windows settings, or a file.
    Go(&'static str, String),
    Net(usize),
    /// Light and dark.
    Theme,
    Picture,
    /// Used and whole size of a disk.
    Disk(String, u64, u64),
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Row::Theme => 116.0,
            Row::Picture => 176.0,
            Row::Disk(..) => 58.0,
            _ => 44.0,
        }
    }
}

type Group = (&'static str, Vec<Row>);

fn go(name: &'static str, page: &str) -> Row {
    Row::Go(name, format!("ms-settings:{page}"))
}

/// What a page holds.
fn groups(page: Page, s: &State, about: &About) -> Vec<Group> {
    match page {
        Page::Wifi => {
            let mut g = vec![("", vec![Row::Switch("Wi‑Fi", Flag::Wifi)])];
            if s.wifi == Some(true) {
                let mine = |n: &usize| s.nets[*n].known || s.nets[*n].joined;
                let (known, other): (Vec<_>, Vec<_>) = (0..s.nets.len()).partition(mine);
                g.push(("Known Networks", known.into_iter().map(Row::Net).collect()));
                g.push(("Other Networks", other.into_iter().map(Row::Net).collect()));
            }
            g.push(("", vec![go("Saved Networks", "network-wifisettings"), go("Advanced", "network-wifi")]));
            g
        }
        Page::Bluetooth => vec![
            ("", vec![Row::Switch("Bluetooth", Flag::Bluetooth)]),
            ("", vec![go("My Devices", "bluetooth"), go("Connect a Device", "connecteddevices")]),
        ],
        Page::Network => {
            let n = sys::NETWORK.lock().unwrap().clone();
            let (kind, name) = match (n.name.is_empty(), n.wireless) {
                (true, _) => ("Internet", "Not Connected".to_string()),
                (_, true) => ("Wi‑Fi", n.name),
                _ => ("Ethernet", n.name),
            };
            vec![
                ("", vec![Row::Value(kind, name)]),
                (
                    "",
                    vec![
                        go("Ethernet", "network-ethernet"),
                        go("VPN", "network-vpn"),
                        go("Proxy", "network-proxy"),
                        go("Personal Hotspot", "network-mobilehotspot"),
                    ],
                ),
                ("", vec![go("Other Options", "network-status")]),
            ]
        }
        Page::Battery => {
            let mut v = Vec::new();
            if let Some(b) = sys::battery() {
                let from = if b.plugged { "Power Adapter" } else { "Battery" };
                v.push(Row::Value("Battery Level", format!("{}%", b.percent)));
                v.push(Row::Value("Power Source", if b.charging { format!("{from}, Charging") } else { from.into() }));
            }
            vec![("", v), ("", vec![go("Sleep and Energy Mode", "powersleep"), go("Battery Usage", "batterysaver-usagedetails")])]
        }
        Page::General => vec![
            (
                "About",
                vec![
                    Row::Value("Name", about.name.clone()),
                    Row::Value("Processor", about.processor.clone()),
                    Row::Value("Memory", about.memory.clone()),
                    Row::Value("Windows", about.windows.clone()),
                ],
            ),
            ("Storage", about.disks.iter().map(|d| Row::Disk(d.0.clone(), d.1, d.2)).collect()),
            (
                "",
                vec![
                    go("Software Update", "windowsupdate"),
                    go("Storage", "storagesense"),
                    go("Login Items", "startupapps"),
                    go("Default Apps", "defaultapps"),
                    go("Date & Time", "dateandtime"),
                    go("Language & Region", "regionlanguage"),
                    go("Transfer or Reset", "recovery"),
                ],
            ),
        ],
        Page::Accessibility => vec![
            (
                "Vision",
                vec![
                    go("Text Size", "easeofaccess-display"),
                    go("Zoom", "easeofaccess-magnifier"),
                    go("Contrast", "easeofaccess-highcontrast"),
                    go("Spoken Content", "easeofaccess-narrator"),
                ],
            ),
            ("Hearing", vec![go("Audio", "easeofaccess-audio"), go("Captions", "easeofaccess-closedcaptioning")]),
            ("Motor", vec![go("Voice Control", "easeofaccess-speechrecognition"), go("Keyboard", "easeofaccess-keyboard")]),
        ],
        Page::Appearance => vec![
            ("Appearance", vec![Row::Theme]),
            ("", vec![go("Accent Color", "colors"), go("Themes", "themes"), go("Fonts", "fonts")]),
        ],
        Page::Dock => {
            let mut v = vec![("Folders", vec![Row::Switch("Open Folders in Finder", Flag::Finder)])];
            v.push(("Dock", vec![Row::Switch("Show Windows Taskbar as Well", Flag::Taskbar)]));
            if let Some(f) = sys::dock_list() {
                v[1].1.push(Row::Go("Apps in the Dock", f));
            }
            v.push(("", vec![go("Windows and Desktops", "multitasking")]));
            v
        }
        Page::Displays => {
            let mut v = Vec::new();
            if s.brightness.is_some() {
                v.push(("", vec![Row::Slider("Brightness", Level::Brightness, "", "")]));
            }
            let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
            let scale = unsafe { GetDpiForSystem() } * 100 / 96;
            v.push(("", vec![Row::Value("Resolution", format!("{w} × {h}")), Row::Value("Scale", format!("{scale}%"))]));
            v.push(("", vec![go("Night Shift", "nightlight"), go("Arrangement and Resolution", "display")]));
            v
        }
        Page::Wallpaper => vec![("", vec![Row::Picture]), ("", vec![go("Change Wallpaper", "personalization-background")])],
        Page::Notifications => vec![
            ("", vec![Row::Switch("Mac-Style Notifications", Flag::Banners)]),
            ("", vec![go("Notifications from Apps", "notifications")]),
        ],
        Page::Sound => vec![
            (
                "Output",
                vec![Row::Slider("Output Volume", Level::Volume, "", ""), Row::Switch("Mute", Flag::Mute)],
            ),
            ("", vec![go("Output and Input Devices", "sound"), go("Volume of Each App", "apps-volume")]),
        ],
        Page::Focus => vec![("", vec![go("Do Not Disturb", "quiethours"), go("Focus Sessions", "quiethours")])],
        Page::LockScreen => vec![(
            "",
            vec![
                go("Lock Screen Picture", "lockscreen"),
                go("Turn Display Off When Inactive", "powersleep"),
                go("Password and Touch ID", "signinoptions"),
            ],
        )],
        Page::Privacy => vec![
            (
                "Privacy",
                vec![
                    go("Location Services", "privacy-location"),
                    go("Camera", "privacy-webcam"),
                    go("Microphone", "privacy-microphone"),
                    go("Files and Folders", "privacy-documents"),
                ],
            ),
            ("Security", vec![go("Windows Security", "windowsdefender"), go("Find My Device", "findmydevice")]),
        ],
        Page::Users => vec![(
            "",
            vec![
                go("Your Account", "yourinfo"),
                go("Password", "signinoptions"),
                go("Other Users", "otherusers"),
                go("Email and Accounts", "emailandaccounts"),
            ],
        )],
        Page::Keyboard => vec![
            (
                "",
                vec![
                    Row::Slider("Key Repeat Rate", Level::KeyRate, "Slow", "Fast"),
                    Row::Slider("Delay Until Repeat", Level::KeyDelay, "Long", "Short"),
                ],
            ),
            ("", vec![go("Input Sources", "regionlanguage"), go("Typing", "typing")]),
        ],
        Page::Mouse => vec![
            ("", vec![Row::Slider("Tracking Speed", Level::Mouse, "Slow", "Fast")]),
            ("", vec![go("Mouse", "mousetouchpad"), go("Trackpad", "devices-touchpad")]),
        ],
        Page::Printers => vec![("", vec![go("Printers & Scanners", "printers")])],
    }
}

/// The page that stands in for a page of the Windows settings, for our own menus and icons.
pub fn page_for(what: &str) -> Option<&'static str> {
    if what.to_lowercase().contains("windows.immersivecontrolpanel") {
        return Some("General");
    }
    Some(match what.strip_prefix("ms-settings:")? {
        "" | "about" => "General",
        "network-wifi" => "Wi‑Fi",
        "network" => "Network",
        "powersleep" => "Battery",
        "personalization" => "Appearance",
        _ => return None,
    })
}

struct About {
    name: String,
    processor: String,
    memory: String,
    windows: String,
    /// Name, used and whole size.
    disks: Vec<(String, u64, u64)>,
}

fn registry(key: PCWSTR, value: PCWSTR) -> String {
    let mut b = [0u16; 256];
    let mut n = size_of_val(&b) as u32;
    let out = Some(b.as_mut_ptr().cast());
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key, value, RRF_RT_REG_SZ, None, out, Some(&mut n)) };
    let end = b.iter().position(|c| *c == 0).unwrap_or(0);
    if r == ERROR_SUCCESS { String::from_utf16_lossy(&b[..end]).trim().into() } else { String::new() }
}

impl About {
    fn read() -> Self {
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let _ = unsafe { GlobalMemoryStatusEx(&mut m) };
        let nt = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
        let build = registry(nt, w!("CurrentBuildNumber"));
        // Windows 11 still calls itself 10 here.
        let version = if build.parse::<u32>().unwrap_or(0) >= 22000 { "11" } else { "10" };
        let disks = files::drives()
            .into_iter()
            .filter_map(|d| files::space(d.path.as_ref()).map(|(free, all)| (d.name, all - free, all)))
            .collect();
        Self {
            name: std::env::var("COMPUTERNAME").unwrap_or_default(),
            processor: registry(w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"), w!("ProcessorNameString")),
            // A little is kept by the hardware; round to what was bought.
            memory: format!("{} GB", (m.ullTotalPhys as f64 / 1073741824.0).ceil()),
            windows: format!("{version}, version {} ({build})", registry(nt, w!("DisplayVersion"))),
            disks,
        }
    }
}

fn parameter(what: SYSTEM_PARAMETERS_INFO_ACTION) -> i32 {
    let mut v = 0i32;
    let _ = unsafe { SystemParametersInfoW(what, 0, Some((&raw mut v).cast()), Default::default()) };
    v
}

fn level(l: Level, s: &State) -> f32 {
    match l {
        Level::Volume => s.volume.unwrap_or(0.0),
        Level::Brightness => s.brightness.unwrap_or(0.0),
        Level::Mouse => (parameter(SPI_GETMOUSESPEED) - 1) as f32 / 19.0,
        Level::KeyRate => parameter(SPI_GETKEYBOARDSPEED) as f32 / 31.0,
        Level::KeyDelay => 1.0 - parameter(SPI_GETKEYBOARDDELAY) as f32 / 3.0,
    }
}

fn set_level(l: Level, k: f32) {
    let keep = SPIF_UPDATEINIFILE | SPIF_SENDCHANGE;
    let mut s = STATE.lock().unwrap();
    unsafe {
        let _ = match l {
            Level::Volume => {
                (s.volume, s.muted) = (Some(k), k <= 0.0);
                send(Order::Volume(k));
                Ok(())
            }
            Level::Brightness => {
                s.brightness = Some(k.max(0.03));
                send(Order::Brightness(k));
                Ok(())
            }
            Level::Mouse => {
                let speed = 1 + (k * 19.0).round() as usize;
                SystemParametersInfoW(SPI_SETMOUSESPEED, 0, Some(speed as *mut _), keep)
            }
            Level::KeyRate => SystemParametersInfoW(SPI_SETKEYBOARDSPEED, (k * 31.0).round() as u32, None, keep),
            Level::KeyDelay => SystemParametersInfoW(SPI_SETKEYBOARDDELAY, ((1.0 - k) * 3.0).round() as u32, None, keep),
        };
    }
}

fn flag(f: Flag, s: &State) -> bool {
    match f {
        Flag::Wifi => s.wifi == Some(true),
        Flag::Bluetooth => s.bluetooth == Some(true),
        Flag::Mute => s.muted,
        Flag::Finder => takeover::wanted(),
        Flag::Taskbar => !sys::taskbar_hidden(),
        Flag::Banners => crate::notify::wanted(),
    }
}

fn flip(f: Flag) {
    let mut s = STATE.lock().unwrap();
    let on = !flag(f, &s);
    match f {
        Flag::Wifi if s.wifi.is_some() => {
            s.wifi = Some(on);
            send(Order::Wifi(on));
        }
        Flag::Bluetooth if s.bluetooth.is_some() => {
            s.bluetooth = Some(on);
            send(Order::Bluetooth(on));
        }
        Flag::Mute => {
            s.muted = on;
            send(Order::Mute(on));
        }
        Flag::Finder => takeover::set_wanted(on),
        Flag::Banners => crate::notify::set_wanted(on),
        // The menu bar program owns the taskbar's place.
        Flag::Taskbar => unsafe {
            if let Ok(bar) = FindWindowW(w!("MacMenuBar"), None) {
                let _ = SendMessageTimeoutW(
                    bar,
                    crate::MSG_TASKBAR,
                    WPARAM(usize::from(!on)),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    1000,
                    None,
                );
            }
        },
        _ => {}
    }
}

/// Switches Windows and its apps between light and dark.
fn set_dark(dark: bool) {
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let light = u32::from(!dark);
    unsafe {
        for name in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_DWORD.0, Some((&raw const light).cast()), 4);
        }
        let what = w!("ImmersiveColorSet");
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(what.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            200,
            None,
        );
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    None,
    Light(Light),
    Page(Page),
    /// A row of the page, and whether the right half was hit.
    Row(Row, bool),
}

struct Window {
    hwnd: HWND,
    gfx: Gfx,
    surface: Surface,
    scale: f32,
    size: (f32, f32),
    page: Page,
    about: About,
    query: String,
    scroll: f32,
    side_scroll: f32,
    hover: Hit,
    down: Hit,
    active: bool,
    tracking: bool,
    dark: bool,
    picture: Option<sys::Icon>,
}

thread_local!(static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) });

fn with<R>(f: impl FnOnce(&mut Window) -> R) -> Option<R> {
    WINDOW.with(|w| w.try_borrow_mut().ok()?.as_mut().map(f))
}

impl Window {
    fn new(hwnd: HWND, page: Page) -> Result<Self> {
        Ok(Self {
            hwnd,
            gfx: Gfx::new()?,
            surface: Surface::new(1, 1)?,
            scale: unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0,
            size: SIZE,
            page,
            about: About::read(),
            query: String::new(),
            scroll: 0.0,
            side_scroll: 0.0,
            hover: Hit::None,
            down: Hit::None,
            active: false,
            tracking: false,
            dark: sys::dark_mode(),
            picture: backdrop::wallpaper_picture(744, 444).ok().map(|px| sys::Icon { px, w: 744, h: 444 }),
        })
    }

    fn redraw(&self) {
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    fn open(&mut self, p: Page) {
        self.page = p;
        self.scroll = 0.0;
        self.redraw();
    }

    /// The pages that fit what was typed, with their places before scrolling.
    fn side(&self) -> Vec<(Rect, Entry)> {
        let q = self.query.trim().to_lowercase();
        let mut y = if q.is_empty() { TOP + CARD + 10.0 } else { TOP };
        let fits = |e: &&Entry| q.is_empty() || e.1.to_lowercase().contains(&q) || words(e.0).contains(&q);
        PAGES
            .iter()
            .filter(fits)
            .map(|e| {
                let r = Rect::new(10.0, y, SIDE - 20.0, 30.0);
                y += if e.4 && q.is_empty() { 40.0 } else { 30.0 };
                (r, *e)
            })
            .collect()
    }

    /// Cards with a title, and rows, before scrolling. Also the height of it all.
    #[allow(clippy::type_complexity)]
    fn cards(&self) -> (Vec<(&'static str, Rect, Vec<(Rect, Row)>)>, f32) {
        let s = STATE.lock().unwrap();
        let (x, w) = (SIDE + EDGE, (self.size.0 - SIDE - 2.0 * EDGE).min(640.0));
        let mut y = BAR + 8.0;
        let mut out = Vec::new();
        for (title, rows) in groups(self.page, &s, &self.about) {
            if rows.is_empty() {
                continue;
            }
            if !title.is_empty() {
                y += 24.0;
            }
            let top = y;
            let rows: Vec<(Rect, Row)> = rows
                .into_iter()
                .map(|r| {
                    let at = Rect::new(x, y, w, r.height());
                    y += at.h;
                    (at, r)
                })
                .collect();
            out.push((title, Rect::new(x, top, w, y - top), rows));
            y += 16.0;
        }
        (out, y - BAR)
    }

    fn scroll_by(&mut self, side: bool, d: f32) {
        if side {
            let end = self.side().last().map_or(0.0, |e| e.0.y + e.0.h + 12.0);
            self.side_scroll = (self.side_scroll + d).min(end - self.size.1).max(0.0);
        } else {
            self.scroll = (self.scroll + d).min(self.cards().1 - self.size.1 + BAR).max(0.0);
        }
        self.redraw();
    }

    fn hit(&self, x: f32, y: f32) -> Hit {
        if let Some(l) = chrome::light_at(x, y) {
            return Hit::Light(l);
        }
        if x < SIDE {
            let y = if y > TOP - 4.0 { y + self.side_scroll } else { return Hit::None };
            return self.side().iter().find(|e| e.0.contains(x, y)).map_or(Hit::None, |e| Hit::Page(e.1.0));
        }
        if y < BAR {
            return Hit::None;
        }
        let y = y + self.scroll;
        let (cards, _) = self.cards();
        let found = cards.into_iter().flat_map(|c| c.2).find(|r| r.0.contains(x, y));
        found.map_or(Hit::None, |(r, row)| Hit::Row(row, x > r.x + r.w / 2.0))
    }

    fn track(&self) -> (f32, f32) {
        let w = (self.size.0 - SIDE - 2.0 * EDGE).min(640.0);
        let right = SIDE + EDGE + w - 64.0;
        (right - 190.0, 190.0)
    }

    fn slide(&self, x: f32) {
        if let Hit::Row(Row::Slider(_, l, ..), _) = &self.down {
            let (left, w) = self.track();
            set_level(*l, ((x - left) / w).clamp(0.0, 1.0));
        }
    }

    /// Returns what to open, or the light that was clicked.
    fn click(&mut self, x: f32, y: f32) -> (Option<String>, Option<Light>) {
        let down = std::mem::replace(&mut self.down, Hit::None);
        self.redraw();
        if self.hit(x, y) != down {
            return (None, None);
        }
        match down {
            Hit::Light(l) => return (None, Some(l)),
            Hit::Page(p) => self.open(p),
            Hit::Row(Row::Switch(_, f), _) => flip(f),
            Hit::Row(Row::Go(_, what), _) => return (Some(what), None),
            Hit::Row(Row::Theme, right) => {
                set_dark(right);
                self.dark = sys::dark_mode();
            }
            Hit::Row(Row::Net(n), _) => {
                let net = STATE.lock().unwrap().nets.get(n).cloned();
                match net {
                    Some(n) if n.known && !n.joined => send(Order::Join(n.name)),
                    // Windows asks for the password.
                    Some(n) if !n.joined => return (Some("ms-availablenetworks:".into()), None),
                    _ => {}
                }
            }
            _ => {}
        }
        (None, None)
    }

    fn paint(&self) -> Result<()> {
        let g = |v: f32| rgba(v, v, v, 1.0);
        let (paper, side, ink) = if self.dark {
            (g(0.125), rgba(0.165, 0.168, 0.176, 1.0), rgba(1.0, 1.0, 1.0, 0.87))
        } else {
            (g(0.965), rgba(0.925, 0.927, 0.937, 1.0), rgba(0.0, 0.0, 0.0, 0.85))
        };
        let fade = |k: f32| Color { a: ink.a * k, ..ink };
        let s = STATE.lock().unwrap().clone();
        let (w, h) = self.size;
        self.gfx.paint(&self.surface, self.scale, &[], |p| {
            p.fill(Rect::new(0.0, 0.0, w, h), 0.0, paper);
            let view = Rect::new(SIDE, BAR, w - SIDE, h - BAR);
            p.clipped(view, || {
                for (title, card, rows) in self.cards().0 {
                    let up = |r: Rect| Rect::new(r.x, r.y - self.scroll, r.w, r.h);
                    let c = up(card);
                    if !title.is_empty() {
                        let t = Rect::new(c.x + 10.0, c.y - 25.0, c.w, 22.0);
                        p.put(&p.fit(title, t, 13.0, 700, Align::Left, 1)?, ink);
                    }
                    p.fill(c, 10.0, if self.dark { rgba(1.0, 1.0, 1.0, 0.05) } else { g(1.0) });
                    p.stroke(Rect::new(c.x + 0.25, c.y + 0.25, c.w - 0.5, c.h - 0.5), 10.0, 0.5, fade(0.12));
                    for (i, (r, row)) in rows.iter().enumerate() {
                        let r = up(*r);
                        if i > 0 {
                            p.fill(Rect::new(r.x + 12.0, r.y, r.w - 24.0, 1.0), 0.0, fade(0.08));
                        }
                        self.paint_row(p, r, row, &s, ink)?;
                    }
                }
                Ok(())
            })?;
            p.fill(Rect::new(SIDE, 0.0, w - SIDE, BAR), 0.0, paper);
            let name = PAGES.iter().find(|e| e.0 == self.page).map_or("", |e| e.1);
            let live = if self.active { 1.0 } else { 0.5 };
            let t = Rect::new(SIDE + EDGE + 4.0, 0.0, w - SIDE - 2.0 * EDGE, BAR);
            p.put(&p.fit(name, t, 16.0, 700, Align::Left, 1)?, fade(live));

            p.fill(Rect::new(0.0, 0.0, SIDE, h), 0.0, side);
            p.fill(Rect::new(SIDE - 1.0, 0.0, 1.0, h), 0.0, fade(0.10));
            p.clipped(Rect::new(0.0, TOP - 4.0, SIDE - 1.0, h - TOP + 4.0), || {
                if self.query.trim().is_empty() {
                    let y = TOP - self.side_scroll;
                    let user = std::env::var("USERNAME").unwrap_or_default();
                    p.dot(32.0, y + CARD / 2.0, 17.0, rgba(0.45, 0.50, 0.60, 1.0));
                    let first: String = user.chars().take(1).collect::<String>().to_uppercase();
                    let c = Rect::new(15.0, y + CARD / 2.0 - 17.0, 34.0, 33.0);
                    p.put(&p.fit(&first, c, 16.0, 600, Align::Center, 1)?, WHITE);
                    let t = Rect::new(58.0, y + 5.0, SIDE - 70.0, 19.0);
                    p.put(&p.fit(&user, t, 13.5, 600, Align::Left, 1)?, ink);
                    p.put(&p.fit("Windows Account", Rect { y: t.y + 17.0, ..t }, 11.0, 400, Align::Left, 1)?, fade(0.6));
                }
                for (r, (page, name, sign, c, _)) in self.side() {
                    let r = Rect { y: r.y - self.side_scroll, ..r };
                    let on = page == self.page;
                    if on {
                        p.fill(r, 7.0, if self.active { BLUE } else { fade(0.16) });
                    }
                    let b = Rect::new(r.x + 8.0, r.y + 5.0, 20.0, 20.0);
                    let top = rgba((c.0 + 0.12f32).min(1.0), (c.1 + 0.12f32).min(1.0), (c.2 + 0.12f32).min(1.0), 1.0);
                    p.fill_gradient(b, 5.0, top, rgba(c.0, c.1, c.2, 1.0))?;
                    p.symbol(sign, b, 12.0, WHITE)?;
                    let t = Rect::new(r.x + 36.0, r.y - 0.5, r.w - 42.0, r.h);
                    let white = on && self.active;
                    p.put(&p.fit(name, t, 13.0, 400, Align::Left, 1)?, if white { WHITE } else { ink });
                }
                Ok(())
            })?;
            p.fill(FIELD, 7.0, fade(0.07));
            p.stroke(FIELD, 7.0, 0.8, fade(0.12));
            p.symbol('\u{E721}', Rect::new(FIELD.x + 5.0, FIELD.y, 20.0, FIELD.h), 12.0, fade(0.6))?;
            let t = Rect::new(FIELD.x + 28.0, FIELD.y - 0.5, FIELD.w - 36.0, FIELD.h);
            if self.query.is_empty() {
                p.put(&p.fit("Search", t, 12.5, 400, Align::Left, 1)?, fade(0.42));
            } else {
                p.put(&p.fit(&self.query, t, 12.5, 400, Align::Left, 1)?, ink);
                let x = t.x + self.gfx.measure(&self.query, 12.5, false).min(t.w) + 1.0;
                p.fill(Rect::new(x, FIELD.y + 6.0, 1.2, 16.0), 0.0, BLUE);
            }
            let light = |h: &Hit| if let Hit::Light(l) = h { Some(*l) } else { None };
            chrome::draw_lights(p, self.active, light(&self.hover).is_some(), light(&self.down), fade(0.22))
        })
    }

    fn paint_row(&self, p: &Painter, r: Rect, row: &Row, s: &State, ink: Color) -> Result<()> {
        let fade = |k: f32| Color { a: ink.a * k, ..ink };
        let inner = Rect::new(r.x + 14.0, r.y - 0.5, r.w - 28.0, r.h);
        let left = |t: &str| -> Result<()> {
            p.put(&p.fit(t, inner, 13.0, 400, Align::Left, 1)?, ink);
            Ok(())
        };
        let tick = |x: f32, y: f32| p.symbol('\u{E73E}', Rect::new(x - 8.0, y - 8.0, 16.0, 16.0), 11.0, BLUE);
        match row {
            Row::Switch(t, f) => {
                left(t)?;
                let missing = (*f == Flag::Wifi && s.wifi.is_none()) || (*f == Flag::Bluetooth && s.bluetooth.is_none());
                let on = flag(*f, s);
                let b = Rect::new(r.x + r.w - 52.0, r.y + (r.h - 22.0) / 2.0, 38.0, 22.0);
                p.fill(b, 11.0, if on { BLUE } else { fade(if missing { 0.10 } else { 0.22 }) });
                p.dot(if on { b.x + 27.0 } else { b.x + 11.0 }, b.y + 11.0, 9.0, WHITE);
            }
            Row::Slider(t, l, low, high) => {
                left(t)?;
                let (x, w) = self.track();
                let y = r.y + r.h / 2.0;
                let k = level(*l, s).clamp(0.0, 1.0);
                p.fill(Rect::new(x, y - 2.0, w, 4.0), 2.0, fade(0.18));
                p.fill(Rect::new(x, y - 2.0, w * k, 4.0), 2.0, BLUE);
                p.dot(x + w * k, y + 0.8, 9.0, rgba(0.0, 0.0, 0.0, 0.25));
                p.dot(x + w * k, y, 8.6, WHITE);
                let end = |t: &str, x: f32, a| -> Result<()> {
                    p.put(&p.fit(t, Rect::new(x, r.y, 44.0, r.h), 11.0, 400, a, 1)?, fade(0.6));
                    Ok(())
                };
                end(low, x - 58.0, Align::Right)?;
                end(high, x + w + 14.0, Align::Left)?;
            }
            Row::Value(t, value) => {
                left(t)?;
                let v = Rect { x: inner.x + 120.0, w: inner.w - 120.0, ..inner };
                p.put(&p.fit(value, v, 13.0, 400, Align::Right, 1)?, fade(0.6));
            }
            Row::Go(t, _) => {
                if matches!(&self.hover, Hit::Row(h, _) if h == row) {
                    p.fill(Rect::new(r.x + 3.0, r.y + 3.0, r.w - 6.0, r.h - 6.0), 7.0, fade(0.06));
                }
                left(t)?;
                p.symbol('\u{E76C}', Rect::new(r.x + r.w - 30.0, r.y, 18.0, r.h), 9.0, fade(0.45))?;
            }
            Row::Net(n) => {
                let Some(n) = s.nets.get(*n) else { return Ok(()) };
                if n.joined {
                    tick(r.x + 18.0, r.y + r.h / 2.0)?;
                }
                let t = Rect { x: inner.x + 18.0, w: inner.w - 80.0, ..inner };
                p.put(&p.fit(&n.name, t, 13.0, 400, Align::Left, 1)?, ink);
                if n.locked {
                    p.symbol('\u{E72E}', Rect::new(r.x + r.w - 58.0, r.y, 18.0, r.h), 11.0, fade(0.6))?;
                }
                let c = ['\u{E872}', '\u{E873}', '\u{E874}', '\u{E701}'][n.bars.min(3) as usize];
                p.symbol(c, Rect::new(r.x + r.w - 36.0, r.y, 22.0, r.h), 14.0, ink)?;
            }
            Row::Theme => {
                for (i, name) in ["Light", "Dark"].into_iter().enumerate() {
                    let dark = i == 1;
                    let c = Rect::new(r.x + r.w * (0.25 + 0.5 * i as f32) - 58.0, r.y + 14.0, 116.0, 68.0);
                    let (sky, sheet) = if dark { (0.16, 0.24) } else { (0.62, 0.97) };
                    let top = rgba(sky * 0.7, sky * 0.85, (sky * 1.5f32).min(1.0), 1.0);
                    p.fill_gradient(c, 8.0, top, rgba(sky, sky, sky + 0.1, 1.0))?;
                    let b = Rect::new(c.x + 22.0, c.y + 16.0, 78.0, 44.0);
                    p.fill(b, 5.0, rgba(sheet, sheet, sheet, 1.0));
                    for (n, c) in [RED_T, (1.0, 0.74, 0.18), (0.16, 0.78, 0.25)].into_iter().enumerate() {
                        p.dot(b.x + 8.0 + 7.0 * n as f32, b.y + 8.0, 2.4, rgba(c.0, c.1, c.2, 1.0));
                    }
                    if self.dark == dark {
                        p.stroke(Rect::new(c.x - 3.0, c.y - 3.0, c.w + 6.0, c.h + 6.0), 11.0, 3.0, BLUE);
                    }
                    let t = Rect::new(c.x, c.y + c.h + 6.0, c.w, 20.0);
                    let weight = if self.dark == dark { 600 } else { 400 };
                    p.put(&p.fit(name, t, 12.0, weight, Align::Center, 1)?, ink);
                }
            }
            Row::Picture => {
                let c = Rect::new(r.x + 14.0, r.y + 14.0, 248.0, 148.0);
                match &self.picture {
                    Some(i) => p.image_rounded(&i.px, i.w, i.h, c, 8.0)?,
                    None => p.fill(c, 8.0, fade(0.15)),
                }
                let t = Rect::new(c.x + c.w + 18.0, r.y, r.w - c.w - 40.0, r.h);
                p.put(&p.fit("Current Wallpaper", t, 13.0, 600, Align::Left, 1)?, ink);
            }
            Row::Disk(name, used, all) => {
                let t = Rect { y: r.y + 7.0, h: 20.0, ..inner };
                p.put(&p.fit(name, t, 13.0, 400, Align::Left, 1)?, ink);
                let text = format!("{} of {} used", files::size_text(*used), files::size_text(*all));
                p.put(&p.fit(&text, t, 12.0, 400, Align::Right, 1)?, fade(0.6));
                let b = Rect::new(inner.x, r.y + 35.0, inner.w, 10.0);
                p.fill(b, 5.0, fade(0.12));
                let k = *used as f32 / (*all).max(1) as f32;
                let full = rgba(RED_T.0, RED_T.1, RED_T.2, 1.0);
                p.fill(Rect { w: (b.w * k).max(10.0), ..b }, 5.0, if k > 0.9 { full } else { BLUE });
            }
        }
        Ok(())
    }

    fn resize(&mut self) {
        let mut r = RECT::default();
        let _ = unsafe { GetClientRect(self.hwnd, &mut r) };
        if r.right > 0 && r.bottom > 0 {
            self.size = (r.right as f32 / self.scale, r.bottom as f32 / self.scale);
            if let Ok(s) = Surface::new(r.right, r.bottom) {
                self.surface = s;
            }
            self.scroll_by(true, 0.0);
            self.scroll_by(false, 0.0);
        }
    }

    fn step(&mut self, d: i32) {
        let all = self.side();
        let n = all.iter().position(|e| e.1.0 == self.page);
        let to = n.map_or(0, |n| (n as i32 + d).clamp(0, all.len() as i32 - 1)) as usize;
        if let Some((r, e)) = all.get(to) {
            self.open(e.0);
            self.side_scroll = self.side_scroll.min(r.y - TOP).max(r.y + r.h + 8.0 - self.size.1).max(0.0);
        }
    }
}

fn find_page(name: &str) -> Page {
    PAGES.iter().find(|e| e.1 == name).map_or(Page::General, |e| e.0)
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (px, py) = crate::point(lp);
    let dips = |s: f32| (px as f32 / s, py as f32 / s);
    unsafe {
        match msg {
            WM_NCCALCSIZE if wp.0 != 0 => chrome::fill_frame(h, lp),
            WM_NCHITTEST => {
                return chrome::hit_test(h, px, py, |x, y| {
                    let bar = with(|w| {
                        let (x, y) = (x as f32 / w.scale, y as f32 / w.scale);
                        y < BAR && w.hit(x, y) == Hit::None
                    });
                    bar == Some(true)
                });
            }
            WM_NCACTIVATE => return LRESULT(1),
            WM_ACTIVATE => {
                with(|w| {
                    w.active = wp.0 & 0xffff != 0;
                    w.redraw();
                });
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                with(|w| {
                    let _ = w.paint();
                    let _ = BitBlt(dc, 0, 0, w.surface.w, w.surface.h, Some(w.surface.dc), 0, 0, SRCCOPY);
                });
                let _ = EndPaint(h, &ps);
            }
            WM_SIZE => {
                with(Window::resize);
            }
            WM_GETMINMAXINFO => {
                let s = GetDpiForWindow(h) as f32 / 96.0;
                (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: (700.0 * s) as i32, y: (420.0 * s) as i32 };
            }
            WM_DPICHANGED => {
                let r = *(lp.0 as *const RECT);
                with(|w| w.scale = (wp.0 & 0xffff) as f32 / 96.0);
                let (w, t) = (r.right - r.left, r.bottom - r.top);
                let _ = SetWindowPos(h, None, r.left, r.top, w, t, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_SETTINGCHANGE | MSG_NEWS => {
                with(|w| {
                    w.dark = sys::dark_mode();
                    w.redraw();
                });
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(h);
                with(|w| {
                    let (x, y) = dips(w.scale);
                    w.down = w.hit(x, y);
                    w.slide(x);
                    w.redraw();
                });
            }
            WM_MOUSEMOVE => {
                with(|w| {
                    let (x, y) = dips(w.scale);
                    if !w.tracking {
                        w.tracking = true;
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: h,
                            dwHoverTime: 0,
                        });
                    }
                    if matches!(&w.down, Hit::Row(Row::Slider(..), _)) {
                        w.slide(x);
                        w.redraw();
                        return;
                    }
                    let now = w.hit(x, y);
                    if now != w.hover {
                        w.hover = now;
                        w.redraw();
                    }
                });
            }
            WM_MOUSELEAVE => {
                with(|w| {
                    (w.tracking, w.hover) = (false, Hit::None);
                    w.redraw();
                });
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let r = with(|w| {
                    let (x, y) = dips(w.scale);
                    w.click(x, y)
                });
                match r {
                    Some((_, Some(l))) => chrome::press(h, l),
                    Some((Some(what), _)) => files::open(h, &what),
                    _ => {}
                }
            }
            WM_MOUSEWHEEL => {
                let mut p = POINT { x: px, y: py };
                let _ = ScreenToClient(h, &mut p);
                with(|w| {
                    let turn = (wp.0 >> 16) as i16 as f32 / 120.0;
                    w.scroll_by((p.x as f32) < SIDE * w.scale, turn * -80.0);
                });
            }
            WM_KEYDOWN => {
                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                match VIRTUAL_KEY(wp.0 as u16) {
                    VIRTUAL_KEY(0x57) if ctrl => chrome::press(h, Light::Close),
                    k => {
                        with(|w| match k {
                            VK_UP => w.step(-1),
                            VK_DOWN => w.step(1),
                            VK_ESCAPE => {
                                w.query.clear();
                                w.redraw();
                            }
                            _ => {}
                        });
                    }
                }
            }
            WM_CHAR => {
                with(|w| {
                    match char::from_u32(wp.0 as u32) {
                        Some('\u{8}') => drop(w.query.pop()),
                        Some(c) if !c.is_control() => w.query.push(c),
                        _ => return,
                    }
                    w.side_scroll = 0.0;
                    // Shows the first page found, as one types.
                    let all = w.side();
                    if !w.query.trim().is_empty()
                        && !all.iter().any(|e| e.1.0 == w.page)
                        && let Some(e) = all.first()
                    {
                        w.open(e.1.0);
                    }
                    w.redraw();
                });
            }
            WM_COPYDATA => {
                let d = &*(lp.0 as *const COPYDATASTRUCT);
                // SAFETY: Windows copied `cbData` bytes for us.
                let b = std::slice::from_raw_parts(d.lpData.cast::<u8>(), d.cbData as usize);
                let page = find_page(&String::from_utf8_lossy(b));
                with(|w| w.open(page));
                return LRESULT(1);
            }
            WM_DESTROY => {
                send(Order::Rest);
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
    }
    LRESULT(0)
}

/// Opens the window at a page; one that is open already comes forward.
pub fn show(page: &str) {
    if let Ok(me) = std::env::current_exe()
        && let Ok(child) = std::process::Command::new(me).args(["--settings", page]).spawn()
    {
        let _ = unsafe { AllowSetForegroundWindow(child.id()) };
    }
}

pub fn main(page: &str, quiet: bool) -> Result<()> {
    unsafe {
        if let Ok(h) = FindWindowW(CLASS, None) {
            let d = COPYDATASTRUCT { dwData: 1, cbData: page.len() as u32, lpData: page.as_ptr() as *mut _ };
            let to = LPARAM(&raw const d as isize);
            SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), to, SMTO_ABORTIFHUNG, 2000, None);
            if !quiet {
                chrome::come_forward(h);
            }
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(proc),
            hInstance: me,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        });
        let title = w!("System Settings");
        let style = WS_OVERLAPPEDWINDOW;
        let h = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, title, style, CW_USEDEFAULT, 0, 10, 10, None, None, Some(me), None)?;
        let w = Window::new(h, find_page(page))?;
        WINDOW.with(|c| *c.borrow_mut() = Some(w));
        chrome::dress(h);
        chrome::centre(h, SIZE.0, SIZE.1, 0.0);
        with(Window::resize);
        sys::watch_network(h.0 as isize, MSG_NEWS);
        send(Order::Watch(h.0 as isize, MSG_NEWS));
        let _ = ShowWindow(h, if quiet { SW_SHOWNOACTIVATE } else { SW_SHOW });
        if !quiet {
            chrome::come_forward(h);
        }
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        // As in the menu bar: release Direct2D before the thread is torn down.
        drop(WINDOW.with(|w| w.take()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_menus_lead_to_pages_that_exist() {
        for what in ["ms-settings:", "ms-settings:about", "ms-settings:network-wifi", "ms-settings:powersleep"] {
            let name = page_for(what).unwrap();
            assert!(PAGES.iter().any(|e| e.1 == name), "{name}");
        }
        assert_eq!(page_for("ms-settings:quiethours"), None);
        assert_eq!(page_for("notepad.exe"), None);
    }

    #[test]
    fn every_page_has_something_on_it() {
        let about = About::read();
        let s = STATE.lock().unwrap().clone();
        for e in PAGES {
            assert!(groups(e.0, &s, &about).iter().any(|g| !g.1.is_empty()), "{}", e.1);
        }
    }

    #[test]
    fn this_pc_is_described() {
        let a = About::read();
        assert!(!a.name.is_empty() && !a.processor.is_empty() && !a.disks.is_empty());
        assert!(a.windows.starts_with('1') && a.memory != "0 GB");
    }

    #[test]
    fn levels_are_within_bounds() {
        let s = STATE.lock().unwrap().clone();
        for l in [Level::Mouse, Level::KeyRate, Level::KeyDelay] {
            assert!((0.0..=1.0).contains(&level(l, &s)), "{l:?}");
        }
    }

    /// Draws some pages to SETTINGS_PREVIEW-<n>.raw: `cargo test settings_preview -- --ignored`
    #[test]
    #[ignore = "writes pictures for a person to look at"]
    fn settings_preview() {
        let to = std::env::var("SETTINGS_PREVIEW").unwrap();
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let mut w = Window::new(HWND::default(), Page::General).unwrap();
        (w.scale, w.active) = (1.0, true);
        w.surface = Surface::new(SIZE.0 as i32 * 2, SIZE.1 as i32 * 2).unwrap();
        w.scale = 2.0;
        let pages = [Page::General, Page::Appearance, Page::Sound, Page::Dock, Page::Keyboard, Page::Wallpaper];
        for (n, page) in pages.into_iter().enumerate() {
            w.page = page;
            w.dark = n != 2;
            w.paint().unwrap();
            let mut raw = format!("{} {}\n", w.surface.w, w.surface.h).into_bytes();
            raw.extend(w.surface.pixels().iter().flat_map(|p| p.to_le_bytes()));
            std::fs::write(format!("{to}-{n}.raw"), raw).unwrap();
        }
    }
}
