//! What the bar shows about the PC, and what its menus do to it.

use std::os::windows::process::CommandExt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows::Networking::Connectivity::NetworkInformation;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::PropertiesSystem::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub hwnd: isize,
    pub pid: u32,
    pub name: String,
    pub finder: bool,
}

impl Target {
    pub fn finder() -> Self {
        Self { name: "Finder".into(), finder: true, ..Default::default() }
    }
}

/// Windows of the shell itself that should not take over the bar.
const SHELL_CLASSES: [&str; 6] = [
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "XamlExplorerHostIslandWindow",
    "ForegroundStaging",
    "TopLevelWindowForOverflowXamlIsland",
    "MultitaskingViewFrame",
];
const SHELL_EXES: [&str; 5] =
    ["searchhost", "startmenuexperiencehost", "shellexperiencehost", "lockapp", "textinputhost"];

fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}

pub fn class_of(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

/// One of our own Finder windows.
pub fn is_finder(h: HWND) -> bool {
    class_of(h) == "MacFinder"
}

/// Windows that draw their own lights.
pub fn is_ours(h: HWND) -> bool {
    matches!(class_of(h).as_str(), "MacFinder" | "MacSettings" | "MacNotes")
}

const SETTINGS: &str =
    "shell:AppsFolder\\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel";

/// The file that lists the apps in the Dock.
pub fn dock_list() -> Option<String> {
    nearby("dock.txt").map(|f| f.to_string_lossy().into_owned())
}

/// Our Finder runs from the same program file as the bar.
fn own_program(path: &str) -> bool {
    std::env::current_exe().is_ok_and(|me| me.as_os_str().eq_ignore_ascii_case(path))
}

fn title_of(h: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

fn pid_of(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

fn exe_of(pid: u32) -> Option<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.ok()?;
        Some(String::from_utf16_lossy(&b[..n as usize]))
    }
}

/// The program file a window belongs to, in lower case.
pub fn program_of(h: HWND) -> String {
    exe_of(pid_of(h)).unwrap_or_default().to_lowercase()
}

/// The product-facing name stored in the program file, such as "Google Chrome".
fn description(path: &str) -> Option<String> {
    let path = HSTRING::from(path);
    unsafe {
        let n = GetFileVersionInfoSizeW(&path, None);
        if n == 0 {
            return None;
        }
        // u32 storage keeps the block aligned.
        let mut data = vec![0u32; n.div_ceil(4) as usize];
        GetFileVersionInfoW(&path, None, n, data.as_mut_ptr().cast()).ok()?;
        let (mut p, mut len) = (std::ptr::null_mut(), 0);
        let mut langs = vec![(0x0409u16, 0x04b0u16)];
        if VerQueryValueW(data.as_ptr().cast(), w!("\\VarFileInfo\\Translation"), &mut p, &mut len).as_bool()
            && len >= 4
        {
            langs.insert(0, *p.cast::<(u16, u16)>());
        }
        for (lang, page) in langs {
            let key = HSTRING::from(format!("\\StringFileInfo\\{lang:04x}{page:04x}\\FileDescription"));
            if VerQueryValueW(data.as_ptr().cast(), &key, &mut p, &mut len).as_bool() && len > 0 {
                let s = std::slice::from_raw_parts(p.cast::<u16>(), len as usize);
                let s = String::from_utf16_lossy(s);
                let s = s.trim_end_matches('\0').trim();
                if !s.is_empty() {
                    return Some(s.into());
                }
            }
        }
        None
    }
}

/// Describes a newly focused window, or `None` when the bar should keep its app.
pub fn target(h: isize) -> Option<Target> {
    let w = hwnd(h);
    if h == 0 {
        return None;
    }
    let (class, pid) = (class_of(w), pid_of(w));
    if pid == 0 || pid == std::process::id() || SHELL_CLASSES.contains(&class.as_str()) {
        return None;
    }
    let Some(path) = exe_of(pid) else {
        return Some(Target { hwnd: h, pid, name: shorten(&title_of(w)), finder: false });
    };
    let stem = std::path::Path::new(&path).file_stem()?.to_string_lossy().into_owned();
    let low = stem.to_lowercase();
    if SHELL_EXES.contains(&low.as_str()) {
        return None;
    }
    if class == "MacApps" {
        return None;
    }
    if class == "MacSettings" {
        return Some(Target { hwnd: h, pid, name: "System Settings".into(), finder: false });
    }
    if class == "MacNotes" {
        return Some(Target { hwnd: h, pid, name: "Notes".into(), finder: false });
    }
    if low == "explorer" || own_program(&path) {
        return Some(Target { hwnd: h, pid, ..Target::finder() });
    }
    let name = if low == "applicationframehost" {
        title_of(w).rsplit(" - ").next().unwrap_or_default().to_string()
    } else {
        description(&path).unwrap_or(stem)
    };
    Some(Target { hwnd: h, pid, name: shorten(&name), finder: false })
}

fn shorten(name: &str) -> String {
    let name = name.trim().trim_end_matches(".exe");
    match name.char_indices().nth(32) {
        Some((i, _)) => format!("{}…", name[..i].trim_end()),
        None if name.is_empty() => "App".into(),
        None => name.into(),
    }
}

/// "Tue Dec 29  9:41 AM", with the user's 12- or 24-hour setting.
pub fn clock() -> String {
    unsafe {
        let mut b = [0u16; 8];
        let n = GetLocaleInfoEx(PCWSTR::null(), LOCALE_ITIME, Some(&mut b));
        let h24 = n > 0 && b[0] == u16::from(b'1');
        let text = |b: &[u16], n: i32| String::from_utf16_lossy(&b[..(n - 1).max(0) as usize]);
        let (mut d, mut t) = ([0u16; 64], [0u16; 64]);
        let en = w!("en-US");
        let dn = GetDateFormatEx(en, Default::default(), None, w!("ddd MMM d"), Some(&mut d), PCWSTR::null());
        let f = if h24 { w!("HH:mm") } else { w!("h:mm tt") };
        let tn = GetTimeFormatEx(en, Default::default(), None, f, Some(&mut t));
        format!("{}  {}", text(&d, dn), text(&t, tn))
    }
}

/// Only the "9:41 AM" of it.
pub fn clock_time() -> String {
    clock().split_once("  ").map(|c| c.1.to_string()).unwrap_or_default()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Battery {
    pub percent: u8,
    pub plugged: bool,
    pub charging: bool,
}

pub fn battery() -> Option<Battery> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.ok()?;
    // Flag 128: no battery. 255: unknown.
    (s.BatteryFlag & 128 == 0 && s.BatteryLifePercent <= 100).then_some(Battery {
        percent: s.BatteryLifePercent,
        plugged: s.ACLineStatus == 1,
        charging: s.BatteryFlag & 8 != 0,
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    /// Empty while offline.
    pub name: String,
    pub wireless: bool,
    /// 0..=3
    pub bars: u8,
}

pub static NETWORK: Mutex<Network> = Mutex::new(Network { name: String::new(), wireless: false, bars: 0 });

fn read_network() -> Network {
    let Ok(p) = NetworkInformation::GetInternetConnectionProfile() else {
        return Network::default();
    };
    let wireless = p.IsWlanConnectionProfile().unwrap_or(false);
    let bars = if wireless {
        // Windows reports 0..=5.
        p.GetSignalBars().and_then(|b| b.Value()).map_or(3, |b| (b * 3).div_ceil(5).min(3))
    } else {
        3
    };
    Network { name: p.ProfileName().map(|n| n.to_string_lossy()).unwrap_or_default(), wireless, bars }
}

/// Polls the network off the UI thread, since the query can block.
pub fn watch_network(bar: isize, msg: u32) {
    std::thread::spawn(move || {
        loop {
            let now = read_network();
            let changed = {
                let mut cur = NETWORK.lock().unwrap();
                let changed = *cur != now;
                *cur = now;
                changed
            };
            if changed {
                let _ = unsafe { PostMessageW(Some(hwnd(bar)), msg, WPARAM(0), LPARAM(0)) };
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    });
}

pub fn dark_mode() -> bool {
    let (mut v, mut n) = (1u32, 4u32);
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut v).cast()),
            Some(&mut n),
        )
    };
    r == ERROR_SUCCESS && v == 0
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Open(&'static str),
    /// Virtual keys pressed together, modifiers first.
    Keys(&'static [u16]),
    Minimize,
    Zoom,
    Hide,
    HideOthers,
    QuitApp,
    Lock,
    Sleep,
    Restart,
    ShutDown,
    LogOut,
    QuitBar,
    /// Our search field in the middle of the screen.
    Search,
    /// Brings one window forward.
    Show(isize),
    /// Every window of the app that owns this one.
    HideAppOf(isize),
    QuitAppOf(isize),
    EmptyTrash,
    /// Hides the Windows taskbar, or shows it again.
    Taskbar(bool),
    /// Whether folders open in our Finder instead of File Explorer.
    Finder(bool),
    /// Opens the app of a past notification.
    Notification(u32),
}

pub const CTRL: u16 = VK_CONTROL.0;
pub const SHIFT: u16 = VK_SHIFT.0;
pub const ALT: u16 = VK_MENU.0;
pub const WIN: u16 = VK_LWIN.0;

/// Presses in order, then releases in reverse, so modifiers are held throughout.
fn sequence(keys: &[u16]) -> Vec<(u16, bool)> {
    keys.iter().map(|k| (*k, false)).chain(keys.iter().rev().map(|k| (*k, true))).collect()
}

fn press(keys: &[u16]) {
    let key = |(k, up): (u16, bool)| {
        // Arrow and Windows keys are "extended" keys.
        let mut flags = if matches!(k, 0x21..=0x28 | 0x2d | 0x2e | 0x5b) {
            KEYEVENTF_EXTENDEDKEY
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
        if up {
            flags |= KEYEVENTF_KEYUP;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(k), dwFlags: flags, ..Default::default() } },
        }
    };
    let seq: Vec<INPUT> = sequence(keys).into_iter().map(key).collect();
    unsafe { SendInput(&seq, size_of::<INPUT>() as i32) };
}

/// Visible, ordinary top-level windows with their process ids.
pub fn app_windows() -> Vec<(HWND, u32)> {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
            if IsWindowVisible(h).as_bool()
                && cloaked == 0
                && ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) == 0
                && !title_of(h).is_empty()
                && !matches!(class_of(h).as_str(), "Progman" | "WorkerW")
            {
                (*(out.0 as *mut Vec<(HWND, u32)>)).push((h, pid_of(h)));
            }
        }
        true.into()
    }
    let mut v = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut v as isize)) };
    v
}

/// Whether a movie, game or the like fills the main screen. The menu bar keeps ordinary windows,
/// also maximized ones, away from the top edge, so only full-screen windows cover everything.
pub fn full_screen() -> bool {
    unsafe {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
        let windows = app_windows().into_iter().map(|w| w.0).filter(|h| {
            // Clicks go through the see-through layers that some graphics tools lay over the screen.
            !IsIconic(*h).as_bool() && GetWindowLongPtrW(*h, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 == 0
        });
        let frames = windows.map(|h| {
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            r
        });
        fills(mi.rcMonitor, frames)
    }
}

/// `frames` run from front to back. The first sizeable one on the screen decides, so a small
/// window kept in front of a movie changes nothing.
fn fills(screen: RECT, frames: impl IntoIterator<Item = RECT>) -> bool {
    let area = |l: i32, t: i32, r: i32, b: i32| (r - l).max(0) as i64 * (b - t).max(0) as i64;
    let whole = area(screen.left, screen.top, screen.right, screen.bottom);
    let seen = |f: RECT| {
        area(
            f.left.max(screen.left),
            f.top.max(screen.top),
            f.right.min(screen.right),
            f.bottom.min(screen.bottom),
        )
    };
    whole > 0 && frames.into_iter().map(seen).find(|a| a * 4 >= whole) == Some(whole)
}

fn confirm(text: PCWSTR, title: PCWSTR) -> bool {
    unsafe { MessageBoxW(None, text, title, MB_OKCANCEL | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND) == IDOK }
}

fn shutdown(arg: &[&str]) {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new(format!("{root}\\System32\\shutdown.exe"))
        .args(arg)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

pub fn open(what: &str) {
    if let Some(page) = crate::settings::page_for(what) {
        return crate::settings::show(page);
    }
    if what == crate::notes::NAME {
        return crate::notes::show();
    }
    if crate::takeover::wanted()
        && let Some(place) = crate::files::Place::parse(what)
        && crate::finder::show(&place, "")
    {
        return;
    }
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(what), None, None, SW_SHOWNORMAL) };
}

/// Runs a menu command. May show a dialog, so never call it while holding app state.
pub fn run(a: Action, t: &Target) {
    let w = hwnd(t.hwnd);
    unsafe {
        match a {
            Action::QuitBar => {}
            Action::Search => crate::finder::show_search(),
            Action::Notification(id) => crate::notify::open_past(id),
            Action::Open(what) => {
                open(what);
            }
            Action::Keys(k) => {
                if k[0] != WIN && t.hwnd != 0 && GetForegroundWindow() != w {
                    // Never type into some other window if the app cannot be focused.
                    let _ = SetForegroundWindow(w);
                    if GetForegroundWindow() != w {
                        return;
                    }
                }
                press(k);
            }
            Action::Minimize => {
                let _ = ShowWindowAsync(w, SW_MINIMIZE);
            }
            Action::Zoom => {
                let _ = ShowWindowAsync(w, if IsZoomed(w).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
            }
            Action::Hide | Action::HideOthers => {
                for (h, pid) in app_windows() {
                    if (pid == t.pid) == (a == Action::Hide) {
                        let _ = ShowWindowAsync(h, SW_MINIMIZE);
                    }
                }
            }
            Action::QuitApp => {
                for (h, pid) in app_windows() {
                    if pid == t.pid {
                        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
            Action::Show(h) => {
                let w = hwnd(h);
                if IsIconic(w).as_bool() {
                    let _ = ShowWindowAsync(w, SW_RESTORE);
                }
                let _ = SetForegroundWindow(w);
            }
            Action::HideAppOf(h) | Action::QuitAppOf(h) => {
                let Some(key) = dock_window(hwnd(h)).map(|w| w.key) else { return };
                for w in dock_windows().into_iter().filter(|w| w.key == key) {
                    if matches!(a, Action::HideAppOf(_)) {
                        let _ = ShowWindowAsync(hwnd(w.hwnd), SW_MINIMIZE);
                    } else {
                        let _ = PostMessageW(Some(hwnd(w.hwnd)), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
            // Windows asks before deleting anything.
            Action::EmptyTrash => {
                let _ = SHEmptyRecycleBinW(None, None, 0);
            }
            Action::Taskbar(hide) => set_taskbar_hidden(hide),
            Action::Finder(on) => crate::takeover::set_wanted(on),
            Action::Lock => {
                let _ = LockWorkStation();
            }
            Action::Sleep => {
                SetSuspendState(0, 0, 0);
            }
            Action::Restart => {
                if confirm(w!("Are you sure you want to restart your computer now?"), w!("Restart")) {
                    shutdown(&["/r", "/t", "0"]);
                }
            }
            Action::ShutDown => {
                if confirm(w!("Are you sure you want to shut down your computer now?"), w!("Shut Down")) {
                    shutdown(&["/s", "/t", "0"]);
                }
            }
            Action::LogOut => {
                if confirm(w!("Are you sure you want to quit all apps and log out now?"), w!("Log Out")) {
                    shutdown(&["/l"]);
                }
            }
        }
    }
}

pub const TRASH: &str = "shell:RecycleBinFolder";

pub fn window_title(h: isize) -> String {
    shorten(&title_of(hwnd(h)))
}

pub fn explorer_path() -> String {
    std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()) + "\\explorer.exe"
}

pub struct DockWindow {
    pub hwnd: isize,
    /// Groups the windows of one app.
    pub key: String,
    pub name: String,
    /// Where its icon comes from, and what starts it.
    pub source: String,
}

fn dock_window(h: HWND) -> Option<DockWindow> {
    let path = exe_of(pid_of(h))?;
    let stem = std::path::Path::new(&path).file_stem()?.to_string_lossy().into_owned();
    let low = stem.to_lowercase();
    if SHELL_EXES.contains(&low.as_str()) {
        return None;
    }
    let id = h.0 as isize;
    if class_of(h) == "MacSettings" {
        let key = SETTINGS.to_lowercase();
        return Some(DockWindow { hwnd: id, key, name: "Settings".into(), source: SETTINGS.into() });
    }
    if class_of(h) == "MacNotes" {
        let key = crate::notes::NAME.to_string();
        return Some(DockWindow { hwnd: id, key: key.clone(), name: "Notes".into(), source: key });
    }
    if low == "explorer" || own_program(&path) {
        let folder = matches!(class_of(h).as_str(), "CabinetWClass" | "ExploreWClass") || is_finder(h);
        let source = explorer_path();
        return folder.then(|| DockWindow { hwnd: id, key: source.to_lowercase(), name: "Finder".into(), source });
    }
    if low == "applicationframehost" {
        // Store apps share one host process; their identity is on the window.
        let source = format!("shell:AppsFolder\\{}", app_id(h)?);
        return Some(DockWindow { hwnd: id, key: source.to_lowercase(), name: window_title(id), source });
    }
    // The name is looked up by the caller's cache key, so keep this cheap.
    Some(DockWindow { hwnd: id, key: path.to_lowercase(), name: String::new(), source: path })
}

fn app_id(h: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let value = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let p = PropVariantToStringAlloc(&value).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s.filter(|s| !s.is_empty())
    }
}

/// Windows that belong in the Dock, front to back.
pub fn dock_windows() -> Vec<DockWindow> {
    let mut v: Vec<DockWindow> = app_windows()
        .into_iter()
        .filter(|(h, _)| unsafe { GetWindow(*h, GW_OWNER) }.map_or(true, |o| o.is_invalid()))
        .filter_map(|(h, _)| dock_window(h))
        .collect();
    thread_local!(static NAMES: std::cell::RefCell<std::collections::HashMap<String, String>> = Default::default());
    for w in v.iter_mut().filter(|w| w.name.is_empty()) {
        w.name = NAMES.with(|n| {
            let mut n = n.borrow_mut();
            n.entry(w.key.clone())
                .or_insert_with(|| {
                    let stem = std::path::Path::new(&w.source).file_stem().unwrap_or_default();
                    shorten(&description(&w.source).unwrap_or(stem.to_string_lossy().into_owned()))
                })
                .clone()
        });
    }
    v
}

/// The user's Windows taskbar pins, as (name, target program, shortcut).
pub fn pinned_apps() -> Vec<(String, String, String)> {
    let dir = std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
    let Ok(files) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<_> = files
        .flatten()
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")))
        .map(|p| {
            let link = p.to_string_lossy().into_owned();
            let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            (name, shortcut_target(&link).unwrap_or_default(), link)
        })
        .collect();
    v.sort();
    v
}

fn shortcut_target(link: &str) -> Result<String> {
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.cast::<IPersistFile>()?.Load(&HSTRING::from(link), STGM_READ)?;
        let mut b = [0u16; 1024];
        l.GetPath(&mut b, std::ptr::null_mut(), 0)?;
        let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        Ok(String::from_utf16_lossy(&b[..n]))
    }
}

/// Premultiplied pixels of an icon.
pub struct Icon {
    pub px: Vec<u32>,
    pub w: i32,
    pub h: i32,
}

pub fn icon(path: &str, size: i32) -> Result<Icon> {
    let i = image_of(path, size, SIIGBF_ICONONLY)?;
    if framed(&i) {
        // Asked for its own size, a small icon comes alone.
        for small in [48, 32] {
            if let Ok(s) = image_of(path, small, SIIGBF_ICONONLY)
                && small < size
                && !framed(&s)
            {
                return Ok(s);
            }
        }
    }
    Ok(i)
}

/// Windows shows an icon that is too small for the size asked inside a thin frame.
fn framed(i: &Icon) -> bool {
    let (w, h) = (i.w, i.h);
    if w != h || w < 40 {
        return false;
    }
    let solid = |inset: i32| {
        let n = w - 2 * inset;
        let at = |x: i32, y: i32| i.px[(y * w + x) as usize] >> 24 > 0;
        let far = w - 1 - inset;
        (0..n)
            .flat_map(|k| [(inset + k, inset), (inset + k, far), (inset, inset + k), (far, inset + k)])
            .filter(|(x, y)| at(*x, *y))
            .count() as i32
            * 100
            / (4 * n)
    };
    solid(0).max(solid(1)) > 80 && solid(w / 12) == 0
}

/// A small picture of the file's contents, if Windows can make one.
pub fn preview(path: &str, size: i32) -> Result<Icon> {
    image_of(path, size, SIIGBF_THUMBNAILONLY)
}

fn image_of(path: &str, size: i32, flags: SIIGBF) -> Result<Icon> {
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let bmp = f.GetImage(SIZE { cx: size, cy: size }, flags)?;
        let mut b = BITMAP::default();
        GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some((&raw mut b).cast()));
        let (w, h) = (b.bmWidth, b.bmHeight);
        let mut px = vec![0u32; (w * h).max(0) as usize];
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let dc = GetDC(None);
        let rows = GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(bmp.into());
        if rows == 0 || px.is_empty() {
            return Err(E_FAIL.into());
        }
        // Old icons come without an alpha channel.
        if px.iter().all(|p| p >> 24 == 0) {
            px.iter_mut().for_each(|p| *p |= 0xff00_0000);
        }
        premultiply(&mut px);
        Ok(Icon { px, w, h })
    }
}

/// The nearest file or folder of this name beside the program or above it.
fn nearby(name: &str) -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().skip(1).take(8).map(|d| d.join(name)).find(|p| p.exists())
}

/// The apps listed in `dock.txt`, as (label, what starts it).
pub fn listed_apps() -> Vec<(String, String)> {
    let text = nearby("dock.txt").and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    parse_list(&text)
}

fn parse_list(text: &str) -> Vec<(String, String)> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(name, what)| (name.trim(), what.trim()))
        .filter(|(name, what)| !name.is_empty() && !what.is_empty())
        .map(|(name, what)| {
            // An app ID has no folder in it, and windows of our own start with an @.
            let what = if what.contains(['\\', '/']) || what.starts_with('@') { what.into() } else { format!("shell:AppsFolder\\{what}") };
            (name.into(), what)
        })
        .collect()
}

/// Whether a window's key belongs to a Dock item's key; both are lower case.
pub fn same_app(item: &str, window: &str) -> bool {
    if item == window {
        return true;
    }
    if let Some(id) = item.strip_prefix("shell:appsfolder\\") {
        // Store apps live in "...\windowsapps\<name>_<version>_<cpu>_<resource>_<publisher>\".
        let Some((family, _)) = id.split_once('!') else { return false };
        let Some((name, publisher)) = family.rsplit_once('_') else { return false };
        let Some((_, rest)) = window.split_once("\\windowsapps\\") else { return false };
        let mut parts = rest.split('\\').next().unwrap_or_default().split('_');
        return parts.next() == Some(name) && parts.last() == Some(publisher);
    }
    // Some apps show their window from a program of the same name in a folder below.
    let (Some((dir, file)), Some((below, other))) = (item.rsplit_once('\\'), window.rsplit_once('\\')) else {
        return false;
    };
    file == other && below.strip_prefix(dir).is_some_and(|r| r.starts_with('\\'))
}

/// A PNG from the first `icons` folder beside the program or above it, named after the Dock label.
pub fn own_picture(name: &str) -> Option<std::path::PathBuf> {
    let folder = nearby("icons")?;
    let file = name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_") + ".png";
    Some(folder.join(file)).filter(|f| f.is_file())
}

/// Reads a picture file at the given size.
pub fn picture(path: &std::path::Path, size: u32) -> Result<Icon> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let file = HSTRING::from(path.as_os_str().to_string_lossy().as_ref());
        let frame = wic
            .CreateDecoderFromFilename(&file, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?;
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(&conv, size, size, WICBitmapInterpolationModeFant)?;
        let mut bytes = vec![0u8; (size * size * 4) as usize];
        scaler.CopyPixels(std::ptr::null(), size * 4, &mut bytes)?;
        let px = bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        Ok(Icon { px, w: size as i32, h: size as i32 })
    }
}

static TRASH_FULL: AtomicBool = AtomicBool::new(false);

pub fn trash_full() -> bool {
    TRASH_FULL.load(Relaxed)
}

/// Looks into the Recycle Bin off the UI thread, since a large one takes a while.
pub fn check_trash() {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let mut i = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        if unsafe { SHQueryRecycleBinW(None, &mut i) }.is_ok() {
            TRASH_FULL.store(i.i64NumItems > 0, Relaxed);
        }
        BUSY.store(false, Relaxed);
    });
}

/// Some icons arrive with plain colours; a channel brighter than its alpha gives them away.
fn premultiply(px: &mut [u32]) {
    let channels = |p: u32| [p >> 16 & 255, p >> 8 & 255, p & 255];
    if px.iter().all(|p| channels(*p).iter().all(|c| *c <= p >> 24)) {
        return;
    }
    for p in px {
        let a = *p >> 24;
        let [r, g, b] = channels(*p).map(|c| (c * a + 127) / 255);
        *p = a << 24 | r << 16 | g << 8 | b;
    }
}

/// Present when the user chose to see the Windows taskbar beside the Dock.
fn taskbar_note() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("show-windows-taskbar.txt")
}

pub fn taskbar_hidden() -> bool {
    !taskbar_note().exists()
}

fn show_taskbar(show: bool) {
    if let Ok(bar) = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }
        && unsafe { IsWindowVisible(bar) }.as_bool() != show
    {
        let _ = unsafe { ShowWindow(bar, if show { SW_SHOWNA } else { SW_HIDE }) };
    }
}

pub fn set_taskbar_hidden(hide: bool) {
    let _ = if hide {
        std::fs::remove_file(taskbar_note())
    } else {
        std::fs::write(taskbar_note(), "Delete this file to hide the Windows taskbar again.\n")
    };
    show_taskbar(!hide);
    crate::lay_out_again();
}

/// Puts the taskbar back when the Dock ends.
pub fn restore_taskbar() {
    show_taskbar(true);
}

/// Windows shows the taskbar again now and then, for example after Explorer restarts.
pub fn keep_taskbar_hidden() {
    if taskbar_hidden() {
        show_taskbar(false);
    }
}

/// Sets the area for maximized windows. Returns whether it had to change.
/// Other programs are not told: Explorer would answer by undoing it.
pub fn set_work_area(want: RECT) -> bool {
    let (mut now, mut want) = (RECT::default(), want);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&raw mut now).cast()), Default::default());
        if now == want {
            return false;
        }
        let _ = SystemParametersInfoW(SPI_SETWORKAREA, 0, Some((&raw mut want).cast()), Default::default());
    }
    true
}

/// Where a maximized window belongs in the work area `want`, if it was left with a gap at the
/// right or bottom. Many windows reach past the area by the width of their border.
fn refit(want: RECT, now: RECT) -> Option<RECT> {
    let edge = want.left - now.left;
    let fits = (0..=32).contains(&edge) && now.top == want.top - edge;
    let full = RECT { left: now.left, top: now.top, right: want.right + edge, bottom: want.bottom + edge };
    (fits && (now.right < full.right || now.bottom < full.bottom)).then_some(full)
}

/// Stretches maximized windows that missed the last change of the work area.
pub fn stretch_maximized(want: RECT) {
    for (h, _) in app_windows() {
        unsafe {
            let mut r = RECT::default();
            if !IsZoomed(h).as_bool() || IsIconic(h).as_bool() || GetWindowRect(h, &mut r).is_err() {
                continue;
            }
            if let Some(f) = refit(want, r) {
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
                let _ = SetWindowPos(h, None, f.left, f.top, f.right - f.left, f.bottom - f.top, flags);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximized_windows_left_with_a_gap_are_stretched() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        let want = r(0, 36, 2560, 1440);
        assert_eq!(refit(want, r(-11, 25, 2499, 1451)), Some(r(-11, 25, 2571, 1451)));
        assert_eq!(refit(want, r(0, 36, 2488, 1440)), Some(want));
        assert_eq!(refit(want, r(-11, 25, 2571, 1451)), None);
        // On another screen.
        assert_eq!(refit(want, r(2549, -11, 5131, 1451)), None);
        assert_eq!(refit(want, r(-1931, -11, 11, 1091)), None);
    }

    #[test]
    fn only_a_window_over_everything_is_full_screen() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        let screen = r(0, 0, 2560, 1440);
        let (movie, maximized) = (screen, r(-11, 25, 2571, 1451));
        assert!(fills(screen, [movie, maximized]));
        assert!(fills(screen, [r(-1, -1, 2561, 1441)]));
        assert!(!fills(screen, [maximized, movie]));
        assert!(!fills(screen, []));
        // A small window in front of the movie, and a big one on another screen.
        assert!(fills(screen, [r(2000, 1000, 2500, 1300), movie]));
        assert!(fills(screen, [r(2560, 0, 5120, 1440), movie]));
    }

    #[test]
    fn plain_icons_are_premultiplied_once() {
        let mut px = [0x80ff_0000, 0xff12_3456, 0];
        premultiply(&mut px);
        assert_eq!(px, [0x8080_0000, 0xff12_3456, 0]);
        premultiply(&mut px);
        assert_eq!(px[0], 0x8080_0000);
    }

    #[test]
    fn framed_icons_are_noticed() {
        let mut i = Icon { px: vec![0; 48 * 48], w: 48, h: 48 };
        assert!(!framed(&i));
        i.px[24 * 48 + 24] = 0xffff_ffff;
        for k in 0..48 {
            for p in [k, 47 * 48 + k, k * 48, k * 48 + 47] {
                i.px[p] = 0x2000_0000;
            }
        }
        assert!(framed(&i));
        assert!(!framed(&Icon { px: vec![!0; 48 * 48], w: 48, h: 48 }));
    }

    #[test]
    fn modifiers_are_held_around_the_key() {
        let a = b'A' as u16;
        assert_eq!(sequence(&[CTRL, a]), [(CTRL, false), (a, false), (a, true), (CTRL, true)]);
    }

    #[test]
    fn long_names_are_cut_on_a_character() {
        assert_eq!(shorten("  Notepad.exe "), "Notepad");
        assert_eq!(shorten(""), "App");
        let s = shorten(&"é".repeat(50));
        assert_eq!(s.chars().count(), 33);
    }

    #[test]
    fn clock_reads_like_the_mac_one() {
        let c = clock();
        let (date, time) = c.split_once("  ").unwrap();
        assert_eq!(date.split(' ').count(), 3, "{c}");
        assert!(time.contains(':'), "{c}");
    }

    #[test]
    fn dock_list_takes_paths_and_app_ids() {
        let v = parse_list("\u{feff}# note = x\nA = Pkg_1!App\n\nB=C:\\x\\b.exe\nbroken\n = y\n");
        assert_eq!(v, [("A".into(), "shell:AppsFolder\\Pkg_1!App".into()), ("B".into(), "C:\\x\\b.exe".into())]);
    }

    #[test]
    fn windows_join_their_dock_item() {
        let term = "shell:appsfolder\\microsoft.windowsterminal_8wekyb3d8bbwe!app";
        let apps = "c:\\program files\\windowsapps\\";
        assert!(same_app(term, &format!("{apps}microsoft.windowsterminal_1.24.1_x64__8wekyb3d8bbwe\\windowsterminal.exe")));
        assert!(!same_app(term, &format!("{apps}microsoft.windowsnotepad_11.2_x64__8wekyb3d8bbwe\\notepad.exe")));
        assert!(!same_app(term, "c:\\windows\\notepad.exe"));
        let docker = "c:\\docker\\docker desktop.exe";
        assert!(same_app(docker, "c:\\docker\\frontend\\docker desktop.exe"));
        assert!(!same_app(docker, "c:\\docker2\\docker desktop.exe"));
        assert!(!same_app(docker, "c:\\docker\\other.exe"));
    }
}
