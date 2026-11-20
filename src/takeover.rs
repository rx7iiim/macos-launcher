//! Opens the Finder in place of File Explorer, however the folder was opened. Explorer itself
//! is not changed: its new window is read, shown in the Finder and closed. Places that only
//! Explorer can show, such as the Recycle Bin, stay with it.

use crate::files::Place;
use crate::{finder, sys};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

static THREAD: AtomicU32 = AtomicU32::new(0);
/// Until then, the next Explorer window is wanted as it is.
static LET: Mutex<Option<Instant>> = Mutex::new(None);
/// How long Explorer may take to say what it shows.
const PATIENCE: Duration = Duration::from_secs(6);
/// How long to wait for a file to be selected, as "Show in folder" does.
const SELECTING: Duration = Duration::from_millis(220);

struct Fresh {
    hwnd: isize,
    seen: Instant,
    ready: Option<Instant>,
}

#[derive(Default)]
struct Watch {
    /// Windows already dealt with, or open before we started.
    known: HashSet<isize>,
    fresh: Vec<Fresh>,
    timer: usize,
}

thread_local!(static WATCH: RefCell<Watch> = RefCell::default());

/// Present when the user prefers folders to open in File Explorer.
fn note() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("use-file-explorer.txt")
}

pub fn wanted() -> bool {
    !note().exists()
}

pub fn set_wanted(on: bool) {
    let _ = if on {
        std::fs::remove_file(note())
    } else {
        std::fs::write(note(), "Delete this file to open folders in the Finder again.\n")
    };
}

pub fn let_explorer() {
    *LET.lock().unwrap() = Some(Instant::now() + Duration::from_secs(8));
}

fn is_explorer(h: HWND) -> bool {
    sys::class_of(h) == "CabinetWClass"
}

/// What the tabs of an Explorer window show, each with the first selected file.
fn tabs(h: HWND) -> Result<Vec<(String, String)>> {
    let path = |i: &IShellItem| unsafe {
        let p = i.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0.cast()));
        Ok::<_, Error>(s)
    };
    let mut out = Vec::new();
    unsafe {
        let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        for i in 0..all.Count()? {
            let Ok(d) = all.Item(&VARIANT::from(i)) else { continue };
            let Ok(p) = d.cast::<IServiceProvider>() else { continue };
            let Ok(b) = p.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) else { continue };
            if b.GetWindow().map(|w| GetAncestor(w, GA_ROOT)) != Ok(h) {
                continue;
            }
            let view: IFolderView2 = b.QueryActiveShellView()?.cast()?;
            let folder = path(&view.GetFolder()?)?;
            let chosen = view.GetSelection(false).and_then(|s| s.GetItemAt(0)).and_then(|i| path(&i));
            out.push((folder, chosen.unwrap_or_default()));
        }
    }
    Ok(out)
}

/// Returns whether the window is dealt with.
fn look(f: &mut Fresh) -> bool {
    let h = HWND(f.hwnd as *mut _);
    if !unsafe { IsWindow(Some(h)) }.as_bool() || f.seen.elapsed() > PATIENCE {
        return true;
    }
    let Ok(tabs) = tabs(h) else { return false };
    let [(folder, chosen)] = tabs.as_slice() else { return tabs.len() > 1 };
    let Some(place) = Place::parse(folder) else { return true };
    let ready = *f.ready.get_or_insert_with(Instant::now);
    if chosen.is_empty() && ready.elapsed() < SELECTING {
        return false;
    }
    // Close Explorer's window only once ours is on its way.
    if finder::show(&place, chosen) {
        let _ = unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
    true
}

unsafe extern "system" fn on_show(_: HWINEVENTHOOK, _: u32, h: HWND, object: i32, child: i32, _: u32, _: u32) {
    if object != OBJID_WINDOW.0 || child != 0 || !is_explorer(h) {
        return;
    }
    let id = h.0 as isize;
    WATCH.with(|w| {
        let Ok(mut w) = w.try_borrow_mut() else { return };
        if !w.known.insert(id) {
            return;
        }
        let wanted_as_is = LET.lock().unwrap().take().is_some_and(|t| t > Instant::now());
        if wanted_as_is || !wanted() {
            return;
        }
        w.fresh.push(Fresh { hwnd: id, seen: Instant::now(), ready: None });
        if w.timer == 0 {
            w.timer = unsafe { SetTimer(None, 0, 40, None) };
        }
    });
}

fn poll() {
    // Reading a window lets messages through, so hold nothing meanwhile.
    let mut fresh = WATCH.with(|w| std::mem::take(&mut w.borrow_mut().fresh));
    fresh.retain_mut(|f| !look(f));
    WATCH.with(|w| {
        let mut w = w.borrow_mut();
        w.fresh.append(&mut fresh);
        w.known.retain(|h| unsafe { IsWindow(Some(HWND(*h as *mut _))) }.as_bool());
        if w.fresh.is_empty() && w.timer != 0 {
            let _ = unsafe { KillTimer(None, w.timer) };
            w.timer = 0;
        }
    });
}

pub fn start() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        THREAD.store(GetCurrentThreadId(), Relaxed);
        let open = sys::app_windows().into_iter().map(|w| w.0).filter(|h| is_explorer(*h));
        WATCH.with(|w| w.borrow_mut().known.extend(open.map(|h| h.0 as isize)));
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let hook = SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_show), 0, 0, flags);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if m.message == WM_TIMER && m.hwnd.is_invalid() {
                poll();
            }
            DispatchMessageW(&m);
        }
        let _ = UnhookWinEvent(hook);
        CoUninitialize();
    });
}

pub fn stop() {
    let t = THREAD.swap(0, Relaxed);
    if t != 0 {
        let _ = unsafe { PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}
