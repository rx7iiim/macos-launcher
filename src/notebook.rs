//! What the Notes window keeps: one RTF file per note, in one folder per folder of notes.
//!
//! A file is named after the moment the note was made. `notes.txt` remembers which notes are
//! pinned and where deleted ones came from. Nothing here ever erases a note.

use crate::files;
use std::collections::HashMap;
use std::io::Result;
use std::path::PathBuf;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::FileTimeToSystemTime;
use windows::Win32::UI::Shell::FOLDERID_Documents;
use windows::core::*;

pub const FIRST: &str = "Notes";
pub const GONE: &str = "Recently Deleted";
/// Signs of a checklist, from the Windows icon font.
pub const OPEN: char = '\u{EA3A}';
pub const DONE: char = '\u{EC61}';

const DAY: u64 = 864_000_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// The file's name without its ending; no two notes share one.
    pub id: String,
    pub folder: String,
    /// Last change, in 100 ns since 1601.
    pub edited: u64,
    pub text: String,
    pub pinned: bool,
    /// Has a file already.
    pub saved: bool,
}

pub struct Book {
    root: PathBuf,
    pub notes: Vec<Note>,
    /// Without the one for deleted notes.
    pub folders: Vec<String>,
    /// Where deleted notes came from.
    from: HashMap<String, String>,
}

pub fn home() -> PathBuf {
    if let Some(d) = std::env::var_os("NOTES_DIR") {
        return d.into();
    }
    files::known(&FOLDERID_Documents).unwrap_or_else(files::home).join("Notes")
}

pub fn now() -> u64 {
    filetime(std::time::SystemTime::now())
}

fn filetime(t: std::time::SystemTime) -> u64 {
    let since = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    since.as_nanos() as u64 / 100 + 116_444_736_000_000_000
}

impl Note {
    fn lines(&self) -> impl Iterator<Item = &str> {
        let sign = |c: char| c.is_whitespace() || "\u{EA3A}\u{EC61}\u{FFFC}\u{FFF9}\u{FFFB}".contains(c);
        self.text.split(['\r', '\n', '\u{7}', '\u{b}']).map(move |l| l.trim_matches(sign)).filter(|l| !l.is_empty())
    }

    pub fn title(&self) -> &str {
        self.lines().next().unwrap_or("New Note")
    }

    /// What follows the title.
    pub fn snippet(&self) -> &str {
        self.lines().nth(1).unwrap_or("No additional text")
    }

    pub fn is_blank(&self) -> bool {
        self.lines().next().is_none() && !self.text.contains('\u{FFFC}')
    }

    pub fn has(&self, words: &str) -> bool {
        let text = self.text.to_lowercase();
        words.to_lowercase().split_whitespace().all(|w| text.contains(w))
    }
}

/// A folder name that Windows accepts, or `None`.
pub fn clean_name(name: &str) -> Option<String> {
    let bad = |c: char| c.is_control() || "\\/:*?\"<>|".contains(c);
    let n: String = name.chars().map(|c| if bad(c) { '-' } else { c }).take(60).collect();
    let n = n.trim().trim_end_matches('.').trim();
    let stem = n.split('.').next().unwrap_or_default().to_uppercase();
    let port = |p: &str| stem.strip_prefix(p).is_some_and(|d| d.len() == 1 && d.as_bytes()[0].is_ascii_digit());
    let taken = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || port("COM") || port("LPT");
    (!n.is_empty() && !taken).then(|| n.to_string())
}

impl Book {
    pub fn open(root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(root.join(FIRST))?;
        let mut b = Self { root, notes: Vec::new(), folders: Vec::new(), from: HashMap::new() };
        let mut pins = Vec::new();
        for l in std::fs::read_to_string(b.root.join("notes.txt")).unwrap_or_default().lines() {
            match l.split('\t').collect::<Vec<_>>()[..] {
                ["pin", id] => pins.push(id.to_string()),
                ["from", id, folder] => drop(b.from.insert(id.into(), folder.into())),
                _ => {}
            }
        }
        for d in std::fs::read_dir(&b.root)?.flatten().filter(|d| d.path().is_dir()) {
            let folder = d.file_name().to_string_lossy().into_owned();
            for f in std::fs::read_dir(d.path())?.flatten() {
                let p = f.path();
                if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("rtf")) {
                    continue;
                }
                let id = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                // A copy made by hand in another folder: this program cannot tell the two apart.
                if b.notes.iter().any(|n| n.id == id) {
                    continue;
                }
                let edited = f.metadata().and_then(|m| m.modified()).map_or(0, filetime);
                let text = plain(&std::fs::read(&p).unwrap_or_default());
                let pinned = pins.contains(&id);
                b.notes.push(Note { id, folder: folder.clone(), edited, text, pinned, saved: true });
            }
            if folder != GONE {
                b.folders.push(folder);
            }
        }
        b.sort_folders();
        Ok(b)
    }

    fn sort_folders(&mut self) {
        self.folders.sort_by(|a, b| (a != FIRST).cmp(&(b != FIRST)).then(files::natural(a, b)));
    }

    fn write_list(&self) -> Result<()> {
        let pins = self.notes.iter().filter(|n| n.pinned && n.saved).map(|n| format!("pin\t{}\n", n.id));
        let from = self.from.iter().map(|(id, f)| format!("from\t{id}\t{f}\n"));
        std::fs::write(self.root.join("notes.txt"), pins.chain(from).collect::<String>())
    }

    pub fn get(&self, id: &str) -> Option<&Note> {
        self.notes.iter().find(|n| n.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Note> {
        self.notes.iter_mut().find(|n| n.id == id)
    }

    fn file(&self, folder: &str, id: &str) -> PathBuf {
        self.root.join(folder).join(format!("{id}.rtf"))
    }

    pub fn path(&self, n: &Note) -> PathBuf {
        self.file(&n.folder, &n.id)
    }

    /// A new note, which gets its file once there is something in it.
    pub fn add(&mut self, folder: &str) -> String {
        let t = unsafe { GetLocalTime() };
        let base = format!(
            "{:04}-{:02}-{:02} {:02}.{:02}.{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        );
        let taken = |id: &str| self.get(id).is_some() || self.folders.iter().any(|f| self.file(f, id).exists());
        let id = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base} {n}") }).find(|i| !taken(i));
        let id = id.unwrap_or_default();
        let folder = if self.folders.iter().any(|f| f == folder) { folder } else { FIRST };
        self.notes.push(Note {
            id: id.clone(),
            folder: folder.into(),
            edited: now(),
            text: String::new(),
            pinned: false,
            saved: false,
        });
        id
    }

    /// Writes beside the old file first, so a full disk or a crash cannot damage it.
    pub fn save(&mut self, id: &str, rtf: &[u8]) -> Result<()> {
        let Some(n) = self.get(id) else { return Ok(()) };
        let path = self.path(n);
        std::fs::create_dir_all(path.parent().unwrap_or(&self.root))?;
        let part = path.with_extension("part");
        let done = std::fs::write(&part, rtf).and_then(|_| std::fs::rename(&part, &path));
        if done.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        done?;
        if let Some(n) = self.get_mut(id) {
            n.saved = true;
        }
        Ok(())
    }

    /// Drops a note that never got a file.
    pub fn forget(&mut self, id: &str) {
        self.notes.retain(|n| n.id != id || n.saved);
    }

    pub fn move_to(&mut self, id: &str, folder: &str) -> Result<()> {
        let Some(n) = self.get(id).cloned() else { return Ok(()) };
        if n.folder == folder {
            return Ok(());
        }
        if n.saved {
            std::fs::create_dir_all(self.root.join(folder))?;
            std::fs::rename(self.path(&n), self.file(folder, id))?;
        }
        if folder == GONE {
            self.from.insert(id.into(), n.folder);
        } else {
            self.from.remove(id);
        }
        if let Some(n) = self.get_mut(id) {
            n.folder = folder.into();
            n.pinned &= folder != GONE;
        }
        self.write_list()
    }

    /// Puts a deleted note back where it was, if that folder is still there.
    pub fn recover(&mut self, id: &str) -> Result<()> {
        let back = self.from.get(id).filter(|f| self.folders.contains(f)).cloned();
        self.move_to(id, &back.unwrap_or(FIRST.into()))
    }

    /// To be called once the note's file is in the Recycle Bin of Windows.
    pub fn erased(&mut self, id: &str) {
        self.notes.retain(|n| n.id != id);
        self.from.remove(id);
        let _ = self.write_list();
    }

    pub fn pin(&mut self, id: &str) -> Result<()> {
        if let Some(n) = self.get_mut(id) {
            n.pinned = !n.pinned;
        }
        self.write_list()
    }

    pub fn duplicate(&mut self, id: &str) -> Result<String> {
        let Some(old) = self.get(id).cloned() else { return Ok(String::new()) };
        let new = self.add(&old.folder);
        let done = std::fs::read(self.path(&old)).and_then(|b| self.save(&new, &b));
        if let Err(e) = done {
            self.forget(&new);
            return Err(e);
        }
        if let Some(n) = self.get_mut(&new) {
            n.text = old.text;
        }
        Ok(new)
    }

    pub fn add_folder(&mut self) -> Result<String> {
        let name = (1..).map(|n| if n == 1 { "New Folder".into() } else { format!("New Folder {n}") });
        let name = name.into_iter().find(|n| !self.root.join(n).exists()).unwrap_or_default();
        std::fs::create_dir_all(self.root.join(&name))?;
        self.folders.push(name.clone());
        self.sort_folders();
        Ok(name)
    }

    /// Returns the name it got. A name that is taken or not possible changes nothing.
    pub fn rename_folder(&mut self, old: &str, new: &str) -> Result<String> {
        let Some(new) = clean_name(new).filter(|n| old != FIRST && n != old) else { return Ok(old.into()) };
        let same = new.eq_ignore_ascii_case(old);
        if new.eq_ignore_ascii_case(GONE) || (!same && self.root.join(&new).exists()) {
            return Ok(old.into());
        }
        std::fs::rename(self.root.join(old), self.root.join(&new))?;
        self.folders.retain(|f| f != old);
        self.folders.push(new.clone());
        self.sort_folders();
        self.notes.iter_mut().filter(|n| n.folder == old).for_each(|n| n.folder = new.clone());
        self.from.values_mut().filter(|f| *f == old).for_each(|f| *f = new.clone());
        self.write_list()?;
        Ok(new)
    }

    /// Its notes go to the deleted ones.
    pub fn remove_folder(&mut self, name: &str) -> Result<()> {
        if name == FIRST {
            return Ok(());
        }
        let ids: Vec<String> = self.notes.iter().filter(|n| n.folder == name).map(|n| n.id.clone()).collect();
        for id in ids {
            self.move_to(&id, GONE)?;
        }
        // Fails when something else is in there, which then stays.
        let gone = std::fs::remove_dir(self.root.join(name));
        self.folders.retain(|f| f != name || gone.is_err());
        gone
    }

    /// Newest first, with pinned ones on top: a title for each group and the notes in it.
    pub fn groups(&self, fits: impl Fn(&Note) -> bool) -> Vec<(String, Vec<String>)> {
        let mut v: Vec<&Note> = self.notes.iter().filter(|n| fits(n)).collect();
        v.sort_by_key(|n| (!n.pinned, std::cmp::Reverse(n.edited)));
        let now = now();
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        for n in v {
            let title = if n.pinned { "Pinned".into() } else { group(n.edited, now) };
            match out.last_mut() {
                Some(g) if g.0 == title => g.1.push(n.id.clone()),
                _ => out.push((title, vec![n.id.clone()])),
            }
        }
        out
    }
}

fn local(t: u64) -> (u64, SYSTEMTIME) {
    let f = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let (mut l, mut s) = (FILETIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToLocalFileTime(&f, &mut l);
        let _ = FileTimeToSystemTime(&l, &mut s);
    }
    (((l.dwHighDateTime as u64) << 32 | l.dwLowDateTime as u64) / DAY, s)
}

fn date(s: &SYSTEMTIME, how: PCWSTR) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetDateFormatEx(w!("en-US"), Default::default(), Some(s), how, Some(&mut b), PCWSTR::null()) };
    String::from_utf16_lossy(&b[..(n - 1).max(0) as usize])
}

fn clock(s: &SYSTEMTIME) -> String {
    let (mut b, mut h) = ([0u16; 64], [0u16; 8]);
    unsafe {
        let h24 = GetLocaleInfoEx(PCWSTR::null(), LOCALE_ITIME, Some(&mut h)) > 0 && h[0] == u16::from(b'1');
        let how = if h24 { w!("HH:mm") } else { w!("h:mm tt") };
        let n = GetTimeFormatEx(w!("en-US"), Default::default(), Some(s), how, Some(&mut b));
        String::from_utf16_lossy(&b[..(n - 1).max(0) as usize])
    }
}

fn group(t: u64, now: u64) -> String {
    let ((day, s), (today, n)) = (local(t), local(now));
    match today.saturating_sub(day) {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=7 => "Previous 7 Days".into(),
        8..=30 => "Previous 30 Days".into(),
        _ if s.wYear == n.wYear => date(&s, w!("MMMM")),
        _ => s.wYear.to_string(),
    }
}

/// The short time in the list.
pub fn short_time(t: u64) -> String {
    let ((day, s), (today, _)) = (local(t), local(now()));
    match today.saturating_sub(day) {
        0 => clock(&s),
        1 => "Yesterday".into(),
        2..=6 => date(&s, w!("dddd")),
        _ => date(&s, w!("M/d/yy")),
    }
}

/// "December 29, 2026 at 7:30 AM"
pub fn long_time(t: u64) -> String {
    let s = local(t).1;
    format!("{} at {}", date(&s, w!("MMMM d, yyyy")), clock(&s))
}

/// The code page of the letters in a font, from its number in RTF.
fn code_page(charset: i64) -> u32 {
    match charset {
        128 => 932,
        129 => 949,
        134 => 936,
        136 => 950,
        161 => 1253,
        162 => 1254,
        163 => 1258,
        177 => 1255,
        178 => 1256,
        186 => 1257,
        204 => 1251,
        222 => 874,
        238 => 1250,
        _ => 1252,
    }
}

/// Text that comes partly as bytes of some code page and partly as Unicode.
#[derive(Default)]
struct Mixed {
    out: Vec<u16>,
    bytes: Vec<u8>,
    page: u32,
}

impl Mixed {
    fn byte(&mut self, b: u8, page: u32) {
        if page != self.page {
            self.flush();
            self.page = page;
        }
        self.bytes.push(b);
    }

    fn unit(&mut self, u: u16) {
        self.flush();
        self.out.push(u);
    }

    fn flush(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let old = self.out.len();
        self.out.resize(old + self.bytes.len() * 2, 0);
        let n = unsafe { MultiByteToWideChar(self.page, Default::default(), &self.bytes, Some(&mut self.out[old..])) };
        self.out.truncate(old + n.max(0) as usize);
        self.bytes.clear();
    }
}

#[derive(Clone, Copy)]
struct Group {
    skip: bool,
    /// How many letters follow a \u as a stand-in for it.
    stand_in: usize,
    font: i64,
    fonts: bool,
}

/// The text of an RTF file, for the list and for searching.
pub fn plain(rtf: &[u8]) -> String {
    const SKIP: [&str; 8] = ["colortbl", "stylesheet", "info", "pict", "generator", "listtable", "header", "footer"];
    let mut out = Mixed::default();
    let mut pages: HashMap<i64, u32> = HashMap::new();
    let mut stack = vec![Group { skip: false, stand_in: 1, font: -1, fonts: false }];
    let mut pass = 0usize;
    let mut i = 0;
    while i < rtf.len() {
        let top = stack.len() - 1;
        let g = stack[top];
        let page = pages.get(&g.font).copied().unwrap_or(1252);
        let c = rtf[i];
        i += 1;
        let byte = match c {
            b'{' => {
                stack.push(g);
                pass = 0;
                continue;
            }
            b'}' => {
                if top > 0 {
                    stack.pop();
                }
                pass = 0;
                continue;
            }
            b'\r' | b'\n' | 0 => continue,
            b'\\' => {
                let Some(&n) = rtf.get(i) else { break };
                if n.is_ascii_alphabetic() {
                    let start = i;
                    while rtf.get(i).is_some_and(|b| b.is_ascii_alphabetic()) {
                        i += 1;
                    }
                    let word = std::str::from_utf8(&rtf[start..i]).unwrap_or_default();
                    let start = i;
                    while rtf.get(i).is_some_and(|b| b.is_ascii_digit() || (i == start && *b == b'-')) {
                        i += 1;
                    }
                    let number: Option<i64> = std::str::from_utf8(&rtf[start..i]).ok().and_then(|n| n.parse().ok());
                    if rtf.get(i) == Some(&b' ') {
                        i += 1;
                    }
                    let n = number.unwrap_or(0);
                    match word {
                        "fonttbl" => (stack[top].skip, stack[top].fonts) = (true, true),
                        "f" => stack[top].font = n,
                        "fcharset" if g.fonts => drop(pages.insert(g.font, code_page(n))),
                        "bin" => i = i.saturating_add(n.max(0) as usize),
                        "uc" => stack[top].stand_in = number.unwrap_or(1).max(0) as usize,
                        _ if g.skip => {}
                        _ if SKIP.contains(&word) => {
                            if word == "pict" {
                                out.unit(0xfffc);
                            }
                            stack[top].skip = true;
                        }
                        "u" => {
                            out.unit(n as u16);
                            pass = g.stand_in;
                        }
                        "par" | "line" | "row" => out.unit(10),
                        "tab" | "cell" => out.unit(9),
                        "emdash" => out.unit(0x2014),
                        "endash" => out.unit(0x2013),
                        "lquote" => out.unit(0x2018),
                        "rquote" => out.unit(0x2019),
                        "ldblquote" => out.unit(0x201c),
                        "rdblquote" => out.unit(0x201d),
                        "bullet" => out.unit(0x2022),
                        _ => {}
                    }
                    continue;
                }
                i += 1;
                match n {
                    b'\'' => {
                        let hex = rtf.get(i..i + 2).and_then(|h| std::str::from_utf8(h).ok());
                        i += 2;
                        let Some(b) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) else { continue };
                        b
                    }
                    b'\\' | b'{' | b'}' => n,
                    b'~' => b' ',
                    b'*' => {
                        stack[top].skip = true;
                        continue;
                    }
                    b'\r' | b'\n' => b'\n',
                    _ => continue,
                }
            }
            _ => c,
        };
        if pass > 0 {
            pass -= 1;
        } else if !g.skip {
            out.byte(byte, page);
        }
    }
    out.flush();
    String::from_utf16_lossy(&out.out)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("menubar-notes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn write(b: &mut Book, folder: &str, text: &str) -> String {
        let id = b.add(folder);
        b.get_mut(&id).unwrap().text = text.into();
        b.save(&id, format!("{{\\rtf1 {}}}", text.replace('\n', "\\par ")).as_bytes()).unwrap();
        id
    }

    #[test]
    fn text_is_found_in_rtf() {
        let r = br"{\rtf1\ansi{\fonttbl{\f0 Segoe UI;}}{\colortbl ;\red0\green0\blue0;}{\*\generator X;}\b Caf\'e9\b0\par
\u-5574?\tab Milk \{2\}\par{\pict\pngblip 89504e47}\u8364\'80 end}";
        assert_eq!(plain(r), "Café\n\u{EA3A}\tMilk {2}\n\u{FFFC}€ end");
        // Arabic and Russian, as Windows writes them.
        let r = br"{\rtf1{\fonttbl{\f0\fnil Segoe UI;}{\f1\fcharset178 Arial;}{\f2\fcharset204 Arial;}}a {\f1\'c8\'c7}\f2\'cf\f0 b}";
        assert_eq!(plain(r), "a \u{628}\u{627}\u{41F}b");
        assert_eq!(plain(b""), "");
        assert_eq!(plain(b"}}\\"), "");
        assert_eq!(plain(b"{\\rtf1\\uc0\\u233 a}"), "éa");
    }

    #[test]
    fn notes_survive_being_moved_deleted_and_brought_back() {
        let root = folder("book");
        let mut b = Book::open(root.clone()).unwrap();
        assert_eq!(b.folders, [FIRST]);
        let work = b.add_folder().unwrap();
        let work = b.rename_folder(&work, "Work: 1/2").unwrap();
        assert_eq!(work, "Work- 1-2");
        let (one, two) = (write(&mut b, &work, "One\nfirst"), write(&mut b, FIRST, "Two"));
        assert_ne!(one, two);
        b.pin(&two).unwrap();
        b.move_to(&one, GONE).unwrap();

        let mut b = Book::open(root.clone()).unwrap();
        assert_eq!(b.folders, [FIRST, &work]);
        assert_eq!(b.get(&one).map(|n| (n.folder.as_str(), n.title(), n.snippet())), Some((GONE, "One", "first")));
        assert!(b.get(&two).unwrap().pinned);
        b.recover(&one).unwrap();
        assert_eq!(b.get(&one).unwrap().folder, work);
        // The folder goes, its notes do not.
        b.remove_folder(&work).unwrap();
        assert_eq!(b.get(&one).unwrap().folder, GONE);
        b.recover(&one).unwrap();
        assert_eq!(b.get(&one).unwrap().folder, FIRST);
        let copy = b.duplicate(&one).unwrap();
        assert_eq!(Book::open(root.clone()).unwrap().get(&copy).unwrap().title(), "One");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn names_that_cannot_be_folders_are_refused() {
        let root = folder("names");
        let mut b = Book::open(root.clone()).unwrap();
        let f = b.add_folder().unwrap();
        for bad in ["", "  ", "..", "CON", "com1", "recently deleted", "Notes"] {
            assert_eq!(b.rename_folder(&f, bad).unwrap(), f, "{bad}");
        }
        assert_eq!(b.rename_folder(FIRST, "Other").unwrap(), FIRST);
        assert_eq!(clean_name("..\\up").as_deref(), Some("..-up"));
        assert_eq!(b.rename_folder(&f, "new folder").unwrap(), "new folder");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_empty_note_leaves_nothing_behind() {
        let root = folder("empty");
        let mut b = Book::open(root.clone()).unwrap();
        let id = b.add("No such folder");
        assert_eq!((b.get(&id).unwrap().folder.as_str(), b.get(&id).unwrap().title()), (FIRST, "New Note"));
        b.forget(&id);
        assert!(b.notes.is_empty() && std::fs::read_dir(root.join(FIRST)).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn notes_are_grouped_by_age() {
        let n = now();
        let at = |d: u64| group(n - d * DAY, n);
        assert_eq!([at(0), at(1), at(3), at(20)], ["Today", "Yesterday", "Previous 7 Days", "Previous 30 Days"]);
        assert_eq!(at(800), local(n - 800 * DAY).1.wYear.to_string());
        let note = |t: &str| Note { id: "".into(), folder: "".into(), edited: 0, text: t.into(), pinned: false, saved: true };
        assert_eq!(note("\n  \nA\n\u{EA3A}\tb").snippet(), "b");
        assert!(note(" \n\u{EA3A}\t").is_blank());
        assert!(note("Milk and Eggs").has("egg MILK") && !note("Milk").has("milk egg"));
    }

    #[allow(dead_code)]
    pub fn path_of(b: &Book, id: &str) -> PathBuf {
        b.path(b.get(id).unwrap())
    }

    #[test]
    fn saving_leaves_no_half_file() {
        let root = folder("half");
        let mut b = Book::open(root.clone()).unwrap();
        let id = write(&mut b, FIRST, "Text");
        let all: Vec<_> = std::fs::read_dir(root.join(FIRST)).unwrap().flatten().map(|f| f.path()).collect();
        assert_eq!(all, [path_of(&b, &id)]);
        let _ = std::fs::remove_dir_all(root);
    }
}
