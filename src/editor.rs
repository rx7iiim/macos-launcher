//! The text of a note: a rich edit field of Windows, taught the styles, lists and checklists
//! of the Mac's Notes. A checklist line is "sign, tab, text".
//!
//! Every function here sends messages to the field, which answers its parent at once, so
//! none may be called while holding window state.

use crate::notebook::{DONE, OPEN};
use std::cell::Cell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows::Win32::UI::Controls::RichEdit::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

/// Text colours, as 0xBBGGRR. Files always hold the light one.
const INK_LIGHT: u32 = 0x262626;
const INK_DARK: u32 = 0xdedede;
const YELLOW_LIGHT: u32 = 0x009fe0;
const YELLOW_DARK: u32 = 0x0ac8ff;
/// One DIP in the unit of rich text, a twentieth of a point.
const DIP: i32 = 15;
const INDENT: i32 = 24 * DIP;

const FACE: &str = "Segoe UI Variable Text";
const MONO: &str = "Consolas";
const SIGNS: &str = "Segoe Fluent Icons";

thread_local!(static QUIET: Cell<u32> = const { Cell::new(0) });

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Title,
    Heading,
    Subheading,
    Body,
    Mono,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Bold,
    Italic,
    Underline,
    Strike,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum List {
    Bullets,
    Numbers,
}

impl Style {
    /// Size in DIPs, whether bold, and the font.
    fn look(self) -> (i32, bool, &'static str) {
        match self {
            Style::Title => (25, true, FACE),
            Style::Heading => (19, true, FACE),
            Style::Subheading => (15, true, FACE),
            Style::Body => (15, false, FACE),
            Style::Mono => (14, false, MONO),
        }
    }
}

impl Mark {
    fn bits(self) -> u32 {
        match self {
            Mark::Bold => 1,
            Mark::Italic => 2,
            Mark::Underline => 4,
            Mark::Strike => 8,
        }
    }
}

fn send(e: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(e, msg, Some(WPARAM(wp)), Some(LPARAM(lp))) }.0
}

/// Whether the field is being filled or coloured, not typed in.
pub fn is_quiet() -> bool {
    QUIET.get() > 0
}

pub fn create(parent: HWND, id: usize) -> Result<HWND> {
    unsafe {
        LoadLibraryW(w!("msftedit.dll"))?;
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        let style = (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | ES_NOHIDESEL) as u32;
        let style = WS_CHILD | WS_VSCROLL | WINDOW_STYLE(style);
        let e = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            MSFTEDIT_CLASS,
            None,
            style,
            0,
            0,
            10,
            10,
            Some(parent),
            Some(HMENU(id as *mut _)),
            Some(me),
            None,
        )?;
        send(e, EM_EXLIMITTEXT, 0, 64 << 20);
        send(e, EM_AUTOURLDETECT, 1, 0);
        send(e, EM_SETEVENTMASK, 0, (ENM_CHANGE | ENM_LINK) as isize);
        Ok(e)
    }
}

/// Colours for the background and the scroll bar.
pub fn dress(e: HWND, dark: bool, paper: u32) {
    send(e, EM_SETBKGNDCOLOR, 0, paper as isize);
    let theme = if dark { w!("DarkMode_Explorer") } else { w!("Explorer") };
    let _ = unsafe { SetWindowTheme(e, theme, None) };
}

pub fn margins(e: HWND, px: i32) {
    send(e, EM_SETMARGINS, 3, (px | px << 16) as isize);
}

pub fn selection(e: HWND) -> (i32, i32) {
    let mut r = CHARRANGE::default();
    send(e, EM_EXGETSEL, 0, &raw mut r as isize);
    (r.cpMin, r.cpMax)
}

pub fn select(e: HWND, from: i32, to: i32) {
    let r = CHARRANGE { cpMin: from, cpMax: to };
    send(e, EM_EXSETSEL, 0, &raw const r as isize);
}

/// The text, with one unit for each place in the field.
pub fn text(e: HWND) -> Vec<u16> {
    let room = unsafe { GetWindowTextLengthW(e) }.max(0) as usize + 2;
    let mut b = vec![0u16; room];
    let g = GETTEXTEX { cb: room as u32 * 2, flags: GT_RAWTEXT, codepage: 1200, ..Default::default() };
    let n = send(e, EM_GETTEXTEX, &raw const g as usize, b.as_mut_ptr() as isize);
    b.truncate(n.max(0) as usize);
    b
}

pub fn part(e: HWND, from: i32, to: i32) -> String {
    let t = text(e);
    let at = |n: i32| (n.max(0) as usize).min(t.len());
    String::from_utf16_lossy(&t[at(from)..at(to).max(at(from))])
}

/// Replaces the selection.
fn put(e: HWND, s: &str) {
    let s = HSTRING::from(s);
    send(e, EM_REPLACESEL, 1, s.as_ptr() as isize);
}

/// Changes the field without telling anyone, then puts the selection and the view back.
fn quietly<R>(e: HWND, f: impl FnOnce() -> R) -> R {
    QUIET.set(QUIET.get() + 1);
    let sel = selection(e);
    let mut p = POINT::default();
    send(e, EM_GETSCROLLPOS, 0, &raw mut p as isize);
    send(e, WM_SETREDRAW, 0, 0);
    let r = f();
    select(e, sel.0, sel.1);
    send(e, EM_SETSCROLLPOS, 0, &raw const p as isize);
    send(e, WM_SETREDRAW, 1, 0);
    let _ = unsafe { InvalidateRect(Some(e), None, true) };
    QUIET.set(QUIET.get() - 1);
    r
}

fn letters() -> CHARFORMAT2W {
    let mut c = CHARFORMAT2W::default();
    c.Base.cbSize = size_of::<CHARFORMAT2W>() as u32;
    c
}

fn set_letters(e: HWND, c: &CHARFORMAT2W) {
    send(e, EM_SETCHARFORMAT, SCF_SELECTION as usize, &raw const *c as isize);
}

fn get_letters(e: HWND) -> CHARFORMAT2W {
    let mut c = letters();
    send(e, EM_GETCHARFORMAT, SCF_SELECTION as usize, &raw mut c as isize);
    c
}

fn with_face(c: &mut CHARFORMAT2W, face: &str) {
    c.Base.dwMask |= CFM_FACE;
    c.Base.szFaceName = [0; 32];
    for (to, from) in c.Base.szFaceName.iter_mut().zip(face.encode_utf16().take(31)) {
        *to = from;
    }
}

fn styled(s: Style, dark: bool) -> CHARFORMAT2W {
    let (size, bold, face) = s.look();
    let mut c = letters();
    c.Base.dwMask = CFM_SIZE | CFM_BOLD | CFM_COLOR | CFM_OFFSET;
    c.Base.yHeight = size * DIP;
    c.Base.dwEffects = if bold { CFE_BOLD } else { Default::default() };
    c.Base.crTextColor = COLORREF(if dark { INK_DARK } else { INK_LIGHT });
    with_face(&mut c, face);
    c
}

fn paint_sign(e: HWND, at: i32, done: bool, dark: bool) {
    select(e, at, at + 1);
    let mut c = letters();
    c.Base.dwMask = CFM_SIZE | CFM_COLOR | CFM_BOLD | CFM_ITALIC | CFM_UNDERLINE | CFM_STRIKEOUT;
    c.Base.yHeight = 18 * DIP;
    // The font sets its signs higher than letters.
    c.Base.dwMask |= CFM_OFFSET;
    c.Base.yOffset = -3 * DIP;
    c.Base.crTextColor = COLORREF(match (done, dark) {
        (false, _) => 0x8e8e8e,
        (true, true) => YELLOW_DARK,
        (true, false) => YELLOW_LIGHT,
    });
    with_face(&mut c, SIGNS);
    set_letters(e, &c);
}

fn sign(u: u16) -> Option<bool> {
    if u == OPEN as u16 { Some(false) } else { (u == DONE as u16).then_some(true) }
}

/// Gives a stretch of text the colours of the light or dark look.
fn tint(e: HWND, from: i32, to: i32, dark: bool) {
    quietly(e, || {
        select(e, from, to);
        let mut c = letters();
        c.Base.dwMask = CFM_COLOR | CFM_BACKCOLOR;
        c.Base.dwEffects = CFE_AUTOBACKCOLOR;
        c.Base.crTextColor = COLORREF(if dark { INK_DARK } else { INK_LIGHT });
        set_letters(e, &c);
        for (i, u) in text(e).iter().enumerate().skip(from.max(0) as usize).take((to - from).max(0) as usize) {
            if let Some(done) = sign(*u) {
                paint_sign(e, i as i32, done, dark);
            }
        }
    });
}

pub fn tint_all(e: HWND, dark: bool) {
    tint(e, 0, text(e).len() as i32 + 1, dark);
}

unsafe extern "system" fn feed(from: usize, to: *mut u8, room: i32, done: *mut i32) -> u32 {
    // SAFETY: `load` passes a slice that outlives the call, and Windows a buffer of `room` bytes.
    unsafe {
        let left = &mut *(from as *mut &[u8]);
        let n = left.len().min(room.max(0) as usize);
        std::ptr::copy_nonoverlapping(left.as_ptr(), to, n);
        *left = &left[n..];
        *done = n as i32;
    }
    0
}

unsafe extern "system" fn drain(to: usize, from: *mut u8, n: i32, done: *mut i32) -> u32 {
    // SAFETY: as above, the other way round.
    unsafe {
        (*(to as *mut Vec<u8>)).extend_from_slice(std::slice::from_raw_parts(from, n.max(0) as usize));
        *done = n;
    }
    0
}

/// Shows a note's file; `None` starts an empty one. Returns whether the field took it all.
pub fn load(e: HWND, rtf: Option<&[u8]>, dark: bool) -> bool {
    QUIET.set(QUIET.get() + 1);
    let mut ok = true;
    unsafe {
        let _ = SetWindowTextW(e, None);
        select(e, 0, -1);
        let clear = blank_lines();
        send(e, EM_SETPARAFORMAT, 0, &raw const clear as isize);
        set_letters(e, &styled(Style::Title, dark));
    }
    if let Some(mut left) = rtf {
        let mut s = EDITSTREAM { dwCookie: &raw mut left as usize, dwError: 0, pfnCallback: Some(feed) };
        send(e, EM_STREAMIN, SF_RTF as usize, &raw mut s as isize);
        ok = s.dwError == 0;
        tint_all(e, dark);
        select(e, 0, 0);
        send(e, EM_SCROLLCARET, 0, 0);
    }
    send(e, EM_EMPTYUNDOBUFFER, 0, 0);
    QUIET.set(QUIET.get() - 1);
    ok
}

/// The note as a file, or `None` when the field could not write it out.
pub fn store(e: HWND, dark: bool) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    let mut s = EDITSTREAM { dwCookie: &raw mut out as usize, dwError: 0, pfnCallback: Some(drain) };
    send(e, EM_STREAMOUT, SF_RTF as usize, &raw mut s as isize);
    let ok = s.dwError == 0 && out.starts_with(b"{\\rtf");
    ok.then(|| if dark { black_on_white(&out) } else { out })
}

/// White text would not be seen in other programs, so files hold dark text.
fn black_on_white(rtf: &[u8]) -> Vec<u8> {
    let entry = |c: u32| format!("\\red{}\\green{}\\blue{};", c & 255, c >> 8 & 255, c >> 16 & 255).into_bytes();
    let (from, to) = (entry(INK_DARK), entry(INK_LIGHT));
    let mut out = Vec::with_capacity(rtf.len());
    // The table of colours stands near the start.
    match rtf.windows(from.len()).position(|w| w == from) {
        Some(i) => {
            out.extend_from_slice(&rtf[..i]);
            out.extend(to);
            out.extend_from_slice(&rtf[i + from.len()..]);
        }
        None => out.extend_from_slice(rtf),
    }
    out
}

// ---- Lines ------------------------------------------------------------------------------

/// Where the line with a place begins and ends, without its line break.
fn line(t: &[u16], at: i32) -> (i32, i32) {
    let at = (at.max(0) as usize).min(t.len());
    let from = t[..at].iter().rposition(|u| *u == 13).map_or(0, |i| i + 1);
    let to = t[at..].iter().position(|u| *u == 13).map_or(t.len(), |i| at + i);
    (from as i32, to as i32)
}

/// Starts of all lines that a selection touches.
fn lines(t: &[u16], (from, to): (i32, i32)) -> Vec<i32> {
    let mut v = vec![line(t, from).0];
    // A selection that ends right at the start of a line does not include that line.
    let end = if to > from { to - 1 } else { to };
    loop {
        let next = line(t, v[v.len() - 1]).1 + 1;
        if next > end || next as usize > t.len() {
            return v;
        }
        v.push(next);
    }
}

fn is_check(t: &[u16], start: i32) -> Option<bool> {
    let i = start as usize;
    if t.get(i + 1) == Some(&9) { sign(t[i]) } else { None }
}

fn blank_lines() -> PARAFORMAT2 {
    let mut p = PARAFORMAT2::default();
    p.Base.cbSize = size_of::<PARAFORMAT2>() as u32;
    p.Base.dwMask = PFM_NUMBERING | PFM_OFFSET | PFM_STARTINDENT | PFM_TABSTOPS | PFM_LINESPACING;
    // In twentieths of a line.
    p.bLineSpacingRule = 5;
    p.dyLineSpacing = 23;
    p
}

fn set_lines(e: HWND, list: Option<List>, check: bool) {
    let mut p = blank_lines();
    if let Some(l) = list {
        p.Base.dwMask |= PFM_NUMBERINGSTART | PFM_NUMBERINGSTYLE | PFM_NUMBERINGTAB;
        p.Base.wNumbering = if l == List::Bullets { PFN_BULLET } else { PFN_ARABIC };
        p.wNumberingStyle = PFNS_PERIOD;
        p.wNumberingStart = 1;
        p.wNumberingTab = INDENT as u16;
    }
    if list.is_some() || check {
        p.Base.dxOffset = INDENT;
        p.Base.cTabCount = 1;
        p.Base.rgxTabs[0] = INDENT as u32;
    }
    send(e, EM_SETPARAFORMAT, 0, &raw const p as isize);
}

pub fn list(e: HWND) -> Option<List> {
    let mut p = blank_lines();
    send(e, EM_GETPARAFORMAT, 0, &raw mut p as isize);
    match p.Base.wNumbering {
        PFN_BULLET => Some(List::Bullets),
        PFN_ARABIC => Some(List::Numbers),
        _ => None,
    }
}

/// Turns the lines into a list, or back when they are one already.
pub fn toggle_list(e: HWND, l: List) {
    let on = list(e) == Some(l);
    set_checks(e, false);
    set_lines(e, (!on).then_some(l), false);
}

/// Adds or removes the signs of a checklist on the selected lines.
fn set_checks(e: HWND, on: bool) {
    let t = text(e);
    let (mut from, mut to) = selection(e);
    let dark = is_dark(e);
    // From the last line up, so the places of the others stay right.
    for s in lines(&t, (from, to)).into_iter().rev() {
        let has = is_check(&t, s).is_some();
        if has == on {
            continue;
        }
        let shift = if on {
            let empty = line(&t, s).1 == s;
            select(e, s, s);
            put(e, &format!("{OPEN}\t"));
            select(e, s + 1, s + 2);
            if empty {
                set_letters(e, &styled(Style::Body, dark));
            }
            set_lines(e, None, true);
            paint_sign(e, s, false, dark);
            2
        } else {
            select(e, s, s + 2);
            put(e, "");
            set_lines(e, None, false);
            -2
        };
        let moved = |p: i32| if p >= s { (p + shift).max(s) } else { p };
        (from, to) = (moved(from), moved(to));
    }
    select(e, from, to);
}

pub fn toggle_checks(e: HWND) {
    let t = text(e);
    let all = lines(&t, selection(e)).iter().all(|s| is_check(&t, *s).is_some());
    set_checks(e, !all);
}

/// Ticks or clears the checklist line whose sign is at a point of the field, in pixels.
pub fn tick(e: HWND, x: i32, y: i32) -> bool {
    let p = POINTL { x, y };
    let at = send(e, EM_CHARFROMPOS, 0, &raw const p as isize) as i32;
    let t = text(e);
    let start = line(&t, at).0;
    let Some(done) = is_check(&t, start) else { return false };
    let place = |cp: i32| {
        let mut p = POINTL::default();
        send(e, EM_POSFROMCHAR, &raw mut p as usize, cp as isize);
        p
    };
    let (a, b, below) = (place(start), place(start + 1), place(line(&t, start).1 + 1));
    // The text may take several rows; only the first one has the sign.
    let row = (b.x - a.x).max(8) * 2;
    if x < a.x - 4 || x > b.x + 2 || y < a.y || y > a.y + row || (below.y > a.y && y >= below.y) {
        return false;
    }
    let dark = is_dark(e);
    let sel = selection(e);
    select(e, start, start + 1);
    put(e, &(if done { OPEN } else { DONE }).to_string());
    paint_sign(e, start, !done, dark);
    select(e, sel.0, sel.1);
    true
}

#[cfg(test)]
pub fn check_for_preview(e: HWND, at: i32) {
    select(e, at, at + 1);
    put(e, &DONE.to_string());
}

thread_local!(static DARK: Cell<bool> = const { Cell::new(false) });

fn is_dark(_: HWND) -> bool {
    DARK.get()
}

/// The look for text that is added from now on.
pub fn set_dark(dark: bool) {
    DARK.set(dark);
}

// ---- Styles -----------------------------------------------------------------------------

pub fn style(e: HWND) -> Style {
    let c = get_letters(e);
    let n = c.Base.szFaceName.iter().position(|u| *u == 0).unwrap_or(32);
    let bold = c.Base.dwEffects.0 & 1 != 0;
    match c.Base.yHeight / DIP {
        22.. => Style::Title,
        17.. => Style::Heading,
        _ if String::from_utf16_lossy(&c.Base.szFaceName[..n]) == MONO => Style::Mono,
        _ if bold => Style::Subheading,
        _ => Style::Body,
    }
}

/// Styles belong to whole lines.
pub fn set_style(e: HWND, s: Style) {
    let t = text(e);
    let sel = selection(e);
    let dark = is_dark(e);
    let starts = lines(&t, sel);
    for from in &starts {
        let to = line(&t, *from).1;
        let from = if is_check(&t, *from).is_some() { from + 2 } else { *from };
        // Includes the line break, so an empty line keeps its style.
        select(e, from, to + 1);
        set_letters(e, &styled(s, dark));
    }
    select(e, sel.0, sel.1);
    if sel.0 == sel.1 {
        set_letters(e, &styled(s, dark));
    }
}

pub fn has(e: HWND, m: Mark) -> bool {
    let c = get_letters(e);
    c.Base.dwMask.0 & m.bits() != 0 && c.Base.dwEffects.0 & m.bits() != 0
}

pub fn toggle(e: HWND, m: Mark) {
    let mut c = letters();
    c.Base.dwMask = CFM_MASK(m.bits());
    c.Base.dwEffects = CFE_EFFECTS(if has(e, m) { 0 } else { m.bits() });
    set_letters(e, &c);
}

/// A table with two columns and two rows, as on the Mac.
pub fn insert_table(e: HWND) {
    let t = text(e);
    let at = selection(e).1;
    let (from, to) = line(&t, at);
    select(e, to, to);
    if from != to {
        put(e, "\r");
    }
    set_lines(e, None, false);
    set_letters(e, &styled(Style::Body, is_dark(e)));
    // Through RTF: a table that Windows makes itself has cells filled with black.
    let cells: String = [1, 2]
        .map(|n| {
            let sides = ["t", "l", "b", "r"].map(|s| format!("\\clbrdr{s}\\brdrs\\brdrw15\\brdrcf1"));
            format!("\\clvertalc{}\\cellx{}", sides.concat(), n * 200 * DIP)
        })
        .concat();
    let row = format!("\\trowd\\trgaph{}\\trrh{}{cells}\\pard\\intbl\\cell\\cell\\row", 7 * DIP, 30 * DIP);
    let rtf = format!("{{\\rtf1{{\\colortbl;\\red128\\green128\\blue128;}}{row}{row}\\pard}}");
    let start = selection(e).0;
    let mut left = rtf.as_bytes();
    let mut s = EDITSTREAM { dwCookie: &raw mut left as usize, dwError: 0, pfnCallback: Some(feed) };
    send(e, EM_STREAMIN, (SF_RTF | SFF_SELECTION) as usize, &raw mut s as isize);
    let end = selection(e).1;
    // With the line below the table.
    select(e, start, end + 1);
    set_letters(e, &styled(Style::Body, is_dark(e)));
    // Into the first cell, behind the two units that begin a row.
    select(e, start + 2, start + 2);
}

// ---- Typing -----------------------------------------------------------------------------

/// Enter. Returns whether it was dealt with here.
pub fn enter(e: HWND) -> bool {
    let t = text(e);
    let (from, to) = selection(e);
    let (start, end) = line(&t, from);
    let dark = is_dark(e);
    if is_check(&t, start).is_some() && from >= start + 2 {
        if end == start + 2 && from == to {
            // Enter on an empty line ends the list.
            set_checks(e, false);
            set_style(e, Style::Body);
            return true;
        }
        put(e, &format!("\r{OPEN}\t"));
        paint_sign(e, from + 1, false, dark);
        select(e, from + 3, from + 3);
        // A long note may have the new line below its edge.
        send(e, EM_SCROLLCARET, 0, 0);
        return true;
    }
    // Plain text follows a title or heading.
    if from == to && from == end && matches!(style(e), Style::Title | Style::Heading | Style::Subheading) {
        put(e, "\r");
        // The whole new line, or the title would come back later.
        set_style(e, Style::Body);
        return true;
    }
    false
}

/// Backspace right behind a checklist sign takes the sign away.
pub fn backspace(e: HWND) -> bool {
    let (from, to) = selection(e);
    let t = text(e);
    let start = line(&t, from).0;
    if from != to || from != start + 2 || is_check(&t, start).is_none() {
        return false;
    }
    set_checks(e, false);
    true
}

/// Text typed in front of a checklist sign goes behind it.
pub fn before_letter(e: HWND) {
    let (from, to) = selection(e);
    if from != to {
        return;
    }
    let t = text(e);
    let start = line(&t, from).0;
    if from < start + 2 && is_check(&t, start).is_some() {
        select(e, start + 2, start + 2);
    }
}

/// To be called around a paste: what comes in gets colours that can be read here.
pub fn pasted(e: HWND, paste: impl FnOnce()) {
    let (from, to) = selection(e);
    let before = text(e).len() as i32;
    paste();
    let added = text(e).len() as i32 - before + (to - from);
    if added > 0 {
        tint(e, from, from + added, is_dark(e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notebook::plain;

    fn field() -> HWND {
        set_dark(false);
        unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                600,
                600,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let e = create(parent, 1).unwrap();
            let _ = SetWindowPos(e, None, 0, 0, 600, 600, SWP_NOZORDER | SWP_NOACTIVATE);
            load(e, None, false);
            e
        }
    }

    fn all(e: HWND) -> String {
        part(e, 0, i32::MAX).trim_end_matches('\r').replace('\r', "\n").replace(OPEN, "o").replace(DONE, "x")
    }

    #[test]
    fn a_title_is_followed_by_body_text() {
        let e = field();
        assert_eq!(style(e), Style::Title);
        put(e, "Shopping");
        assert!(enter(e));
        assert_eq!(style(e), Style::Body);
        put(e, "Milk");
        assert!(!enter(e));
        put(e, "\r");
        assert_eq!(style(e), Style::Body);
        select(e, 13, 14);
        put(e, "");
        select(e, 2, 2);
        assert_eq!((style(e), all(e).as_str()), (Style::Title, "Shopping\nMilk"));
    }

    #[test]
    fn checklists_grow_tick_and_end() {
        let e = field();
        toggle_checks(e);
        put(e, "Milk");
        assert!(enter(e));
        put(e, "Eggs");
        assert_eq!(all(e), "o\tMilk\no\tEggs");
        assert!(enter(e) && enter(e));
        assert_eq!(style(e), Style::Body);
        assert_eq!(all(e), "o\tMilk\no\tEggs");
        // Backspace behind the sign takes it away and leaves the text.
        select(e, 9, 9);
        assert!(backspace(e));
        assert_eq!(all(e), "o\tMilk\nEggs");
        assert!(!backspace(e));
        select(e, 0, 0);
        before_letter(e);
        assert_eq!(selection(e), (2, 2));
        select(e, 0, 12);
        toggle_checks(e);
        assert_eq!(all(e), "o\tMilk\no\tEggs");
        toggle_checks(e);
        assert_eq!(all(e), "Milk\nEggs");
    }

    #[test]
    fn a_click_on_the_sign_ticks_it() {
        let e = field();
        put(e, "List");
        enter(e);
        toggle_checks(e);
        put(e, "Milk");
        let mut p = POINTL::default();
        send(e, EM_POSFROMCHAR, &raw mut p as usize, 5);
        assert!(tick(e, p.x + 5, p.y + 8));
        assert_eq!(all(e), "List\nx\tMilk");
        assert!(tick(e, p.x + 5, p.y + 8));
        assert!(!tick(e, p.x + 60, p.y + 8));
        assert_eq!(all(e), "List\no\tMilk");
    }

    #[test]
    fn a_note_comes_back_as_it_was_saved() {
        let e = field();
        put(e, "Café ☕ سلام");
        enter(e);
        toggle_checks(e);
        put(e, "Один");
        enter(e);
        put(e, "two");
        toggle(e, Mark::Bold);
        put(e, " bold");
        let before = all(e);
        for dark in [false, true] {
            tint_all(e, dark);
            let rtf = store(e, dark).unwrap();
            // No white text in files, and the list can read them.
            assert!(!String::from_utf8_lossy(&rtf).contains("\\red222"));
            let read = plain(&rtf).replace(OPEN, "o").replace(DONE, "x");
            assert_eq!(read.trim_end(), before);
            assert!(load(e, Some(&rtf), dark));
            assert_eq!(all(e), before);
            assert!(style(e) == Style::Title && !is_quiet());
            let end = text(e).len() as i32;
            select(e, before.chars().count() as i32 - 1, end);
            assert!(has(e, Mark::Bold));
        }
    }

    #[test]
    fn lists_and_tables_survive_a_save() {
        let e = field();
        put(e, "Title");
        enter(e);
        toggle_list(e, List::Numbers);
        assert_eq!(list(e), Some(List::Numbers));
        put(e, "one");
        toggle_list(e, List::Bullets);
        assert_eq!(list(e), Some(List::Bullets));
        toggle_list(e, List::Bullets);
        assert_eq!(list(e), None);
        insert_table(e);
        put(e, "cell");
        let rtf = store(e, false).unwrap();
        assert!(String::from_utf8_lossy(&rtf).contains("\\trowd"), "{}", String::from_utf8_lossy(&rtf));
        // No cell is filled with a colour, and what is typed goes into the first one.
        assert!(!String::from_utf8_lossy(&rtf).contains("clcbpat"));
        assert!(plain(&rtf).contains("cell\t") && style(e) == Style::Body, "{:?}", plain(&rtf));
        load(e, Some(&rtf), false);
        assert!(all(e).contains("cell"));
        select(e, i32::MAX, i32::MAX);
        assert_eq!(style(e), Style::Body);
    }

    #[test]
    fn a_title_style_covers_its_whole_line() {
        let e = field();
        set_style(e, Style::Body);
        put(e, "one two");
        select(e, 3, 3);
        set_style(e, Style::Heading);
        select(e, 7, 7);
        assert_eq!(style(e), Style::Heading);
        assert_eq!(lines(&"a\rb\rc".encode_utf16().collect::<Vec<_>>(), (0, 4)), [0, 2]);
    }
}
