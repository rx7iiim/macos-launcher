//! What the Finder shows, and what it does to files. Everything that changes a file goes
//! through the Windows shell, with its own warnings, and deleting means the Recycle Bin.

use crate::sys;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Dir(PathBuf),
    Computer,
    Apps,
    /// Everything below a folder whose name contains the text.
    Found(PathBuf, String),
}

const COMPUTER: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
const HOME: &str = "::{F874310E-B6B7-47DC-BC84-B9E6B38F5903}";

pub fn known(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s.map(PathBuf::from)
    }
}

pub fn home() -> PathBuf {
    known(&FOLDERID_Profile).unwrap_or_else(|| "C:\\".into())
}

impl Place {
    /// The place for a path, one of our own names, or one of Explorer's. Nothing for the rest,
    /// such as the Control Panel, which only Explorer can show.
    pub fn parse(s: &str) -> Option<Place> {
        let known = |id| known(id).map(Place::Dir);
        if s.eq_ignore_ascii_case(HOME) || s.eq_ignore_ascii_case(&sys::explorer_path()) {
            return Some(Place::Dir(home()));
        }
        if s.eq_ignore_ascii_case(COMPUTER) {
            return Some(Place::Computer);
        }
        match s {
            "explorer.exe" | "shell:Profile" => Some(Place::Dir(home())),
            "shell:MyComputerFolder" => Some(Place::Computer),
            "shell:AppsFolder" => Some(Place::Apps),
            "shell:Personal" => known(&FOLDERID_Documents),
            "shell:Desktop" => known(&FOLDERID_Desktop),
            "shell:Downloads" => known(&FOLDERID_Downloads),
            _ => {
                // The shell's file operations refuse paths with forward slashes.
                let p = PathBuf::from(s.replace('/', "\\"));
                (p.is_absolute() && p.is_dir()).then_some(Place::Dir(p))
            }
        }
    }

    /// The text that `parse` turns back into this place.
    pub fn text(&self) -> String {
        match self {
            Place::Dir(p) | Place::Found(p, _) => p.to_string_lossy().into(),
            Place::Computer => "shell:MyComputerFolder".into(),
            Place::Apps => "shell:AppsFolder".into(),
        }
    }

    pub fn title(&self) -> String {
        match self {
            Place::Dir(p) => match p.file_name() {
                Some(n) => n.to_string_lossy().into(),
                None => drive_label(p),
            },
            Place::Computer => "Computer".into(),
            Place::Apps => "Applications".into(),
            Place::Found(p, _) => format!("Searching “{}”", Place::Dir(p.clone()).title()),
        }
    }

    pub fn up(&self) -> Option<Place> {
        match self {
            Place::Dir(p) => Some(p.parent().map_or(Place::Computer, |p| Place::Dir(p.into()))),
            Place::Found(p, _) => Some(Place::Dir(p.clone())),
            Place::Computer | Place::Apps => None,
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        match self {
            Place::Dir(p) => Some(p),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Folder,
    Drive,
    App,
    /// Has a preview, such as a photo.
    Picture,
    File,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    /// A path, or an app's shell name.
    pub path: String,
    pub kind: Kind,
    pub size: u64,
    /// Last change as a FILETIME; 0 when unknown.
    pub time: u64,
    pub hidden: bool,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, Kind::Folder | Kind::Drive)
    }

    pub fn describe(&self) -> String {
        match self.kind {
            Kind::Folder => "Folder".into(),
            Kind::Drive => "Volume".into(),
            Kind::App if !self.path.to_lowercase().ends_with(".lnk") => "Application".into(),
            Kind::App => "Alias".into(),
            _ => {
                let e = extension(&self.name).to_uppercase();
                match e.as_str() {
                    "" => "Document".into(),
                    "JPG" | "JPEG" => "JPEG image".into(),
                    "PNG" | "GIF" | "HEIC" | "WEBP" | "BMP" | "SVG" | "TIFF" => format!("{e} image"),
                    "MP4" | "MOV" | "MKV" | "AVI" | "WEBM" => format!("{e} movie"),
                    "MP3" | "WAV" | "M4A" | "FLAC" => format!("{e} audio"),
                    "ZIP" | "RAR" | "7Z" | "GZ" | "TAR" => format!("{e} archive"),
                    "TXT" => "Plain Text Document".into(),
                    "PDF" => "PDF document".into(),
                    "DOC" | "DOCX" => "Microsoft Word document".into(),
                    "XLS" | "XLSX" => "Microsoft Excel document".into(),
                    "PPT" | "PPTX" => "Microsoft PowerPoint document".into(),
                    _ => format!("{e} file"),
                }
            }
        }
    }
}

pub fn extension(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() && e.len() <= 10 => e,
        _ => "",
    }
}

fn kind_of(name: &str, attributes: u32) -> Kind {
    if attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
        return Kind::Folder;
    }
    let cloud = FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_OFFLINE.0;
    match extension(name).to_lowercase().as_str() {
        "exe" | "lnk" | "msi" | "url" | "appref-ms" => Kind::App,
        // A preview would download the file.
        _ if attributes & cloud != 0 => Kind::File,
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "heic" | "tif" | "tiff" | "ico" | "svg" | "mp4"
        | "mov" | "mkv" | "avi" | "webm" | "pdf" | "psd" | "docx" | "pptx" | "xlsx" => Kind::Picture,
        _ => Kind::File,
    }
}

fn entry(e: &std::fs::DirEntry) -> Option<Entry> {
    let m = e.metadata().ok()?;
    let name = e.file_name().to_string_lossy().into_owned();
    let a = m.file_attributes();
    Some(Entry {
        kind: kind_of(&name, a),
        path: e.path().to_string_lossy().into(),
        size: m.file_size(),
        time: m.last_write_time(),
        hidden: name.starts_with('.') || a & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0,
        name,
    })
}

/// Reads a place. May take long, so call it off the UI thread; `stop` ends a search early.
pub fn list(place: &Place, stop: impl Fn() -> bool) -> std::result::Result<Vec<Entry>, String> {
    let plain = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "You don’t have permission to see this folder.".to_string(),
        std::io::ErrorKind::NotFound => "This folder can’t be found.".to_string(),
        _ => format!("This folder can’t be opened. {e}"),
    };
    match place {
        Place::Dir(p) => Ok(std::fs::read_dir(p).map_err(plain)?.flatten().filter_map(|e| entry(&e)).collect()),
        Place::Computer => Ok(drives()),
        Place::Apps => apps().map_err(|e| e.message().to_string()),
        Place::Found(p, text) => {
            let text = text.to_lowercase();
            let (mut out, mut todo) = (Vec::new(), std::collections::VecDeque::from([p.clone()]));
            while let Some(d) = todo.pop_front() {
                for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                    if stop() || out.len() >= 2000 {
                        return Ok(out);
                    }
                    let Some(i) = entry(&e).filter(|i| !i.hidden) else { continue };
                    // Links could lead round in circles.
                    if i.is_dir() && e.file_type().is_ok_and(|t| !t.is_symlink()) {
                        todo.push_back(e.path());
                    }
                    if i.name.to_lowercase().contains(&text) {
                        out.push(i);
                    }
                }
            }
            Ok(out)
        }
    }
}

fn drive_label(root: &Path) -> String {
    let root = root.to_string_lossy();
    let letter = root.trim_end_matches('\\');
    let mut b = [0u16; 64];
    let ok = unsafe { GetVolumeInformationW(&HSTRING::from(&*root), Some(&mut b), None, None, None, None) };
    let n = b.iter().position(|c| *c == 0).unwrap_or(0);
    match ok {
        Ok(()) if n > 0 => format!("{} ({letter})", String::from_utf16_lossy(&b[..n])),
        _ if letter.eq_ignore_ascii_case("C:") => "Windows (C:)".into(),
        _ => format!("Disk ({letter})"),
    }
}

pub fn drives() -> Vec<Entry> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i) as char))
        .filter(|r| {
            // An empty card reader has a letter but nothing to show.
            let r = HSTRING::from(r.as_str());
            unsafe { GetDriveTypeW(&r) == 4 || GetVolumeInformationW(&r, None, None, None, None, None).is_ok() }
        })
        .map(|r| Entry {
            name: drive_label(Path::new(&r)),
            size: space(Path::new(&r)).map_or(0, |s| s.1),
            path: r,
            kind: Kind::Drive,
            time: 0,
            hidden: false,
        })
        .collect()
}

/// Free and total bytes of the disk that holds a folder.
pub fn space(p: &Path) -> Option<(u64, u64)> {
    let (mut free, mut total) = (0, 0);
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(p), Some(&mut free), Some(&mut total), None) }.ok()?;
    Some((free, total))
}

/// Help pages, web links, folders and uninstallers are listed among the apps.
fn is_app(name: &str, id: &str) -> bool {
    let (name, id) = (name.to_lowercase(), id.to_lowercase());
    let program = !id.contains('\\') || [".exe", ".msc", ".bat", ".cmd"].iter().any(|e| id.ends_with(e));
    program && !id.contains("://") && !name.contains("uninstall") && !id.contains("\\unins")
}

fn apps() -> Result<Vec<Entry>> {
    unsafe {
        let folder: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)?;
        let all: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let mut out = Vec::new();
        loop {
            let mut one = [None];
            let mut n = 0;
            if all.Next(&mut one, Some(&mut n)).is_err() || n == 0 {
                return Ok(out);
            }
            let Some(i) = &one[0] else { return Ok(out) };
            let name = |form| -> Option<String> {
                let p = i.GetDisplayName(form).ok()?;
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0.cast()));
                s
            };
            let (Some(label), Some(id)) = (name(SIGDN_NORMALDISPLAY), name(SIGDN_PARENTRELATIVEPARSING)) else {
                continue;
            };
            if !is_app(&label, &id) {
                continue;
            }
            out.push(Entry {
                name: label,
                path: format!("shell:AppsFolder\\{id}"),
                kind: Kind::App,
                size: 0,
                time: 0,
                hidden: false,
            });
        }
    }
}

pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    unsafe { StrCmpLogicalW(&HSTRING::from(a), &HSTRING::from(b)) }.cmp(&0)
}

/// Sizes as the Mac writes them, in steps of 1000.
pub fn size_text(n: u64) -> String {
    match n {
        0 => "Zero KB".into(),
        1..1000 => format!("{n} bytes"),
        _ => {
            let (mut v, mut unit) = (n as f64 / 1000.0, 0);
            while v >= 999.5 && unit < 4 {
                v /= 1000.0;
                unit += 1;
            }
            let digits = if unit == 0 || v >= 99.95 { 0 } else if unit == 1 { 1 } else { 2 };
            format!("{v:.digits$} {}", ["KB", "MB", "GB", "TB", "PB"][unit])
        }
    }
}

/// "Today at 9:41 AM", with the user's 12- or 24-hour setting.
pub fn time_text(time: u64) -> String {
    let local = |t: u64| -> Option<SYSTEMTIME> {
        let f = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
        let (mut l, mut s) = (FILETIME::default(), SYSTEMTIME::default());
        unsafe {
            FileTimeToLocalFileTime(&f, &mut l).ok()?;
            FileTimeToSystemTime(&l, &mut s).ok()?;
        }
        Some(s)
    };
    let Some(s) = (time != 0).then(|| local(time)).flatten() else { return "--".into() };
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let now = since.as_nanos() as u64 / 100 + 116_444_736_000_000_000;
    let same = |t| local(t).is_some_and(|n| (n.wYear, n.wMonth, n.wDay) == (s.wYear, s.wMonth, s.wDay));
    let text = |b: &[u16], n: i32| String::from_utf16_lossy(&b[..(n - 1).max(0) as usize]);
    unsafe {
        let (mut d, mut t, mut h) = ([0u16; 64], [0u16; 64], [0u16; 8]);
        let h24 = GetLocaleInfoEx(PCWSTR::null(), LOCALE_ITIME, Some(&mut h)) > 0 && h[0] == u16::from(b'1');
        let en = w!("en-US");
        let day = if same(now) {
            "Today".into()
        } else if same(now - 864_000_000_000) {
            "Yesterday".into()
        } else {
            let n = GetDateFormatEx(en, Default::default(), Some(&s), w!("MMM d, yyyy"), Some(&mut d), PCWSTR::null());
            text(&d, n)
        };
        let f = if h24 { w!("HH:mm") } else { w!("h:mm tt") };
        let n = GetTimeFormatEx(en, Default::default(), Some(&s), f, Some(&mut t));
        format!("{day} at {}", text(&t, n))
    }
}

fn item(path: &str) -> Result<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }
}

/// Runs a file operation. Windows shows progress and asks its own questions; messages keep
/// flowing meanwhile, so never call this while holding window state.
fn operate(owner: HWND, flags: FILEOPERATION_FLAGS, f: impl FnOnce(&IFileOperation) -> Result<()>) -> Result<()> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(flags)?;
        op.SetOwnerWindow(owner)?;
        f(&op)?;
        op.PerformOperations()
    }
}

pub fn rename(owner: HWND, path: &str, name: &str) -> Result<()> {
    operate(owner, FOF_ALLOWUNDO, |op| unsafe { op.RenameItem(&item(path)?, &HSTRING::from(name), None) })
}

/// Moves things to the Recycle Bin. Windows warns first when something cannot go there.
pub fn trash(owner: HWND, paths: &[String]) -> Result<()> {
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING;
    operate(owner, flags, |op| {
        paths.iter().try_for_each(|p| unsafe { op.DeleteItem(&item(p)?, None) })
    })
}

/// Copies or moves things into a folder. A copy beside its original gets a new name.
pub fn bring(owner: HWND, paths: &[String], folder: &Path, moving: bool) -> Result<()> {
    let beside = |p: &String| Path::new(p).parent() == Some(folder);
    let paths: Vec<&String> = paths.iter().filter(|p| !(moving && beside(p))).collect();
    if paths.is_empty() {
        return Ok(());
    }
    let mut flags = FOF_ALLOWUNDO;
    if !moving && paths.iter().all(|p| beside(p)) {
        flags |= FOF_RENAMEONCOLLISION;
    }
    operate(owner, flags, |op| {
        let to = item(&folder.to_string_lossy())?;
        paths.iter().try_for_each(|p| unsafe {
            let i = item(p)?;
            if moving { op.MoveItem(&i, &to, None, None) } else { op.CopyItem(&i, &to, None, None) }
        })
    })
}

/// Makes "untitled folder" and returns its name.
pub fn new_folder(parent: &Path) -> std::io::Result<String> {
    for n in 1.. {
        let name = if n == 1 { "untitled folder".into() } else { format!("untitled folder {n}") };
        match std::fs::create_dir(parent.join(&name)) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            r => return r.map(|_| name),
        }
    }
    unreachable!()
}

fn array(paths: &[String]) -> Result<IShellItemArray> {
    struct Lists(Vec<*const ITEMIDLIST>);
    impl Drop for Lists {
        fn drop(&mut self) {
            self.0.iter().for_each(|p| unsafe { CoTaskMemFree(Some(p.cast())) });
        }
    }
    let mut all = Lists(Vec::new());
    unsafe {
        for p in paths {
            let mut id = std::ptr::null_mut();
            SHParseDisplayName(&HSTRING::from(p.as_str()), None, &mut id, 0, None)?;
            all.0.push(id);
        }
        SHCreateShellItemArrayFromIDLists(&all.0)
    }
}

pub fn data(paths: &[String]) -> Result<IDataObject> {
    unsafe { array(paths)?.BindToHandler(None, &BHID_DataObject) }
}

/// The files and folders in a data object; empty when it holds anything else.
pub fn paths_in(d: &IDataObject) -> Vec<String> {
    let read = || -> Result<Vec<String>> {
        unsafe {
            let a: IShellItemArray = SHCreateShellItemArrayFromDataObject(d)?;
            (0..a.GetCount()?)
                .map(|i| {
                    let p = a.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
                    let s = p.to_string();
                    CoTaskMemFree(Some(p.0.cast()));
                    Ok(s?)
                })
                .collect()
        }
    };
    read().unwrap_or_default()
}

/// Runs a shell command on things, by its fixed name: "copy", "cut", "properties".
pub fn verb(owner: HWND, paths: &[String], verb: PCSTR) -> Result<()> {
    unsafe {
        let m: IContextMenu = array(paths)?.BindToHandler(None, &BHID_SFUIObject)?;
        let menu = CreatePopupMenu()?;
        let r = m.QueryContextMenu(menu, 0, 1, 0x7fff, CMF_NORMAL).ok().and_then(|_| {
            m.InvokeCommand(&CMINVOKECOMMANDINFO {
                cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
                hwnd: owner,
                lpVerb: verb,
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            })
        });
        let _ = DestroyMenu(menu);
        r
    }
}

/// Shows the menu Windows and installed programs offer for things.
pub fn windows_menu(owner: HWND, paths: &[String], x: i32, y: i32) -> Result<()> {
    unsafe {
        let m: IContextMenu = array(paths)?.BindToHandler(None, &BHID_SFUIObject)?;
        let menu = CreatePopupMenu()?;
        let r = m.QueryContextMenu(menu, 0, 1, 0x7fff, CMF_NORMAL).ok().and_then(|_| {
            match TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, None, owner, None).0 {
                0 => Ok(()),
                n => m.InvokeCommand(&CMINVOKECOMMANDINFO {
                    cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
                    hwnd: owner,
                    lpVerb: PCSTR((n - 1) as usize as *const u8),
                    nShow: SW_SHOWNORMAL.0,
                    ..Default::default()
                }),
            }
        });
        let _ = DestroyMenu(menu);
        r
    }
}

pub fn clipboard_has_files() -> bool {
    unsafe { OleGetClipboard() }.is_ok_and(|d| !paths_in(&d).is_empty())
}

pub fn paste(owner: HWND, folder: &Path) -> Result<()> {
    unsafe {
        let d = OleGetClipboard()?;
        let paths = paths_in(&d);
        let moving = preferred(&d) & DROPEFFECT_MOVE.0 != 0 && preferred(&d) & DROPEFFECT_COPY.0 == 0;
        bring(owner, &paths, folder, moving)?;
        if moving {
            // What was cut is no longer where the clipboard says.
            OleSetClipboard(None)?;
        }
        Ok(())
    }
}

/// Whether the clipboard's files were copied (1) or cut (2).
fn preferred(d: &IDataObject) -> u32 {
    unsafe {
        let f = FORMATETC {
            cfFormat: RegisterClipboardFormatW(w!("Preferred DropEffect")) as u16,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let Ok(mut m) = d.GetData(&f) else { return DROPEFFECT_COPY.0 };
        let p = GlobalLock(m.u.hGlobal).cast::<u32>();
        let v = if p.is_null() { DROPEFFECT_COPY.0 } else { *p };
        let _ = GlobalUnlock(m.u.hGlobal);
        ReleaseStgMedium(&mut m);
        v
    }
}

/// Opens a file or app the way a double click does.
pub fn open(owner: HWND, path: &str) {
    let folder = Path::new(path).parent().map(HSTRING::from).unwrap_or_default();
    unsafe { ShellExecuteW(Some(owner), None, &HSTRING::from(path), None, &folder, SW_SHOWNORMAL) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_programs_count_as_apps() {
        assert!(is_app("Terminal", "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"));
        assert!(is_app("FIFA", "D:\\FIFA 26\\FIFA26.exe"));
        assert!(!is_app("Node.js website", "https://nodejs.org/"));
        assert!(!is_app("htdocs", "D:\\xampp\\htdocs"));
        assert!(!is_app("TeraBox", "D:\\TeraBox\\uninst.exe"));
        assert!(!is_app("Uninstall Sideloadly", "D:\\Sideloadly\\Remove.exe"));
    }

    #[test]
    fn sizes_read_like_the_mac() {
        for (n, t) in [
            (0, "Zero KB"),
            (512, "512 bytes"),
            (1000, "1 KB"),
            (4_240_000, "4.2 MB"),
            (999_600, "1.0 MB"),
            (230_120_000_000, "230 GB"),
            (1_500_000_000, "1.50 GB"),
        ] {
            assert_eq!(size_text(n), t);
        }
    }

    #[test]
    fn places_survive_being_written_down() {
        for p in [Place::Dir(home()), Place::Computer, Place::Apps] {
            assert_eq!(Place::parse(&p.text()), Some(p));
        }
        assert_eq!(Place::parse("::{26EE0668-A00A-44D7-9371-BEB064C98683}"), None);
        assert_eq!(Place::parse("shell:RecycleBinFolder"), None);
        assert_eq!(Place::parse("ms-settings:"), None);
        assert_eq!(Place::Dir("C:\\Users".into()).up(), Some(Place::Dir("C:\\".into())));
        assert_eq!(Place::Dir("C:\\".into()).up(), Some(Place::Computer));
    }

    #[test]
    fn kinds_follow_the_name() {
        assert_eq!(kind_of("a.PNG", 0), Kind::Picture);
        assert_eq!(kind_of("a.png", FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0), Kind::File);
        assert_eq!(kind_of("a.png", FILE_ATTRIBUTE_DIRECTORY.0), Kind::Folder);
        assert_eq!(kind_of("notes", 0), Kind::File);
        assert_eq!(extension(".gitignore"), "");
        assert_eq!(natural("file 2", "file 10"), std::cmp::Ordering::Less);
    }

    /// Everything here happens in a fresh folder of its own under the temp folder.
    #[test]
    fn files_are_copied_moved_renamed_and_made() {
        unsafe { OleInitialize(None) }.unwrap();
        let root = std::env::temp_dir().join(format!("finder-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let none = HWND::default();
        assert_eq!(new_folder(&root).unwrap(), "untitled folder");
        assert_eq!(new_folder(&root).unwrap(), "untitled folder 2");
        let (a, sub) = (root.join("a.txt"), root.join("untitled folder"));
        std::fs::write(&a, "one").unwrap();
        bring(none, &[s(&a)], &sub, false).unwrap();
        assert!(a.exists() && sub.join("a.txt").exists());
        // Copying beside the original keeps both; moving onto itself does nothing.
        bring(none, &[s(&a)], &root, false).unwrap();
        bring(none, &[s(&a)], &root, true).unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 4);
        rename(none, &s(&a), "b.txt").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("b.txt")).unwrap(), "one");
        bring(none, &[s(&root.join("b.txt"))], &sub, true).unwrap();
        assert!(!root.join("b.txt").exists() && sub.join("b.txt").exists());
        assert_eq!(paths_in(&data(&[s(&sub)]).unwrap()), [s(&sub)]);
        let found = list(&Place::Found(root.clone(), "B.T".into()), || false).unwrap();
        assert_eq!(found.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["b.txt"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn forward_slashes_mean_the_same_folder() {
        let dir = std::env::temp_dir();
        let text = dir.to_string_lossy().replace('\\', "/");
        let Some(Place::Dir(p)) = Place::parse(&text) else { panic!("{text}") };
        assert!(p == dir && !p.to_string_lossy().contains('/'));
    }
}
