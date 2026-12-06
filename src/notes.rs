//! Notes, in the style of the Mac: folders, a list of notes and the note itself. A process of
//! its own, like the Settings. `notebook` keeps the files and `editor` the text field.

use crate::chrome::{self, Light};
use crate::editor::{self, List, Mark, Style};
use crate::files;
use crate::gfx::*;
use crate::notebook::{self, Book, FIRST, GONE, Note};
use crate::popup::{self, Row, row};
use crate::sys;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::RichEdit::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const CLASS: PCWSTR = w!("MacNotes");
/// What the Dock and the Apps window call this window.
pub const NAME: &str = "@notes";

const SIZE: (f32, f32) = (1040.0, 660.0);
const SIDE: f32 = 200.0;
const LIST: f32 = 250.0;
const PANE: f32 = SIDE + LIST;
const BAR: f32 = 52.0;
const FOOT: f32 = 40.0;
const DATE: f32 = 30.0;
const HEAD: f32 = 30.0;

const EDITOR: usize = 1;
const SEARCH: usize = 2;
const RENAME: usize = 3;

const SAVE: usize = 1;

const MSG_TYPED: u32 = WM_APP + 1;
/// From a text field: Enter (1), Escape (2) or the focus went elsewhere (3).
const MSG_FIELD: u32 = WM_APP + 2;

#[derive(Clone, Debug, PartialEq)]
enum Place {
    All,
    Folder(String),
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Button {
    Trash,
    Compose,
    Style,
    Check,
    Table,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    None,
    Light(Light),
    Place(usize),
    NewFolder,
    /// A note, by its row.
    Note(usize),
    Button(Button),
    Search,
}

/// What a menu or key asks for. Runs while no window state is held.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmd {
    New,
    NewFolder,
    Pin,
    Duplicate,
    Delete,
    Recover,
    Move(usize),
    Rename,
    RemoveFolder,
    Style(Style),
    Mark(Mark),
    List(List),
    Check,
    Table,
    Search,
}

enum Line {
    Head(String),
    Note(String),
}

struct Look {
    paper: Color,
    list: Color,
    side: Color,
    ink: Color,
    rule: Color,
    chosen: Color,
    yellow: Color,
}

fn look(dark: bool) -> Look {
    let g = |v: f32| rgba(v, v, v, 1.0);
    if dark {
        Look {
            paper: g(0.118),
            list: g(0.145),
            side: rgba(0.165, 0.168, 0.176, 1.0),
            ink: rgba(1.0, 1.0, 1.0, 0.87),
            rule: rgba(1.0, 1.0, 1.0, 0.09),
            chosen: rgba(0.690, 0.510, 0.063, 1.0),
            yellow: rgba(1.0, 0.784, 0.039, 1.0),
        }
    } else {
        Look {
            paper: g(1.0),
            list: g(0.984),
            side: rgba(0.925, 0.927, 0.937, 1.0),
            ink: rgba(0.0, 0.0, 0.0, 0.85),
            rule: rgba(0.0, 0.0, 0.0, 0.10),
            chosen: rgba(1.0, 0.875, 0.455, 1.0),
            yellow: rgba(0.878, 0.624, 0.0, 1.0),
        }
    }
}

/// The paper's colour as Windows writes it.
fn paper(dark: bool) -> u32 {
    if dark { 0x1e1e1e } else { 0xffffff }
}

fn faded(c: Color, k: f32) -> Color {
    Color { a: c.a * k, ..c }
}

struct Window {
    hwnd: HWND,
    gfx: Rc<Gfx>,
    surface: Surface,
    scale: f32,
    size: (f32, f32),
    dark: bool,
    book: Book,
    place: Place,
    /// The note in the editor.
    open: Option<String>,
    dirty: bool,
    /// Shown in place of the date.
    trouble: Option<String>,
    lines: Vec<(Rect, Line)>,
    scroll: f32,
    side_scroll: f32,
    query: String,
    editor: HWND,
    search: HWND,
    rename: Option<(HWND, String)>,
    font: HFONT,
    brush: HBRUSH,
    side_brush: HBRUSH,
    hover: Hit,
    down: Hit,
    from: (f32, f32),
    /// A note is being dragged, over this folder.
    drag: Option<Option<usize>>,
    active: bool,
    tracking: bool,
    /// Has the keys when the window comes back to the front.
    focus: HWND,
}

thread_local!(static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) });
thread_local!(static TOLD: Cell<bool> = const { Cell::new(false) });

fn with<R>(f: impl FnOnce(&mut Window) -> R) -> Option<R> {
    WINDOW.with(|w| w.try_borrow_mut().ok()?.as_mut().map(f))
}

impl Window {
    fn new(hwnd: HWND, book: Book) -> Result<Self> {
        let mut w = Self {
            hwnd,
            gfx: Rc::new(Gfx::new()?),
            surface: Surface::new(1, 1)?,
            scale: unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0,
            size: SIZE,
            dark: sys::dark_mode(),
            book,
            place: Place::All,
            open: None,
            dirty: false,
            trouble: None,
            lines: Vec::new(),
            scroll: 0.0,
            side_scroll: 0.0,
            query: String::new(),
            editor: HWND::default(),
            search: HWND::default(),
            rename: None,
            font: HFONT::default(),
            brush: HBRUSH::default(),
            side_brush: HBRUSH::default(),
            hover: Hit::None,
            down: Hit::None,
            from: (0.0, 0.0),
            drag: None,
            active: false,
            tracking: false,
            focus: hwnd,
        };
        w.dress();
        w.refresh();
        Ok(w)
    }

    /// Font and colours of the small text fields.
    fn dress(&mut self) {
        unsafe {
            for o in [HGDIOBJ::from(self.brush), self.side_brush.into(), self.font.into()] {
                if !o.is_invalid() {
                    let _ = DeleteObject(o);
                }
            }
            self.brush = CreateSolidBrush(COLORREF(self.field_colour()));
            self.side_brush = CreateSolidBrush(COLORREF(paper(self.dark)));
            self.font = CreateFontW(
                -(12.5 * self.scale).round() as i32,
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

    fn field_colour(&self) -> u32 {
        if self.dark { 0x2f2f2f } else { 0xffffff }
    }

    fn redraw(&self) {
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    // ---- What is where ------------------------------------------------------------------

    fn places(&self) -> Vec<(Place, String, usize)> {
        let count = |f: &dyn Fn(&Note) -> bool| self.book.notes.iter().filter(|n| f(n)).count();
        let mut v = vec![(Place::All, "All Notes".to_string(), count(&|n| n.folder != GONE))];
        for f in &self.book.folders {
            v.push((Place::Folder(f.clone()), f.clone(), count(&|n| n.folder == *f)));
        }
        let gone = count(&|n| n.folder == GONE);
        if gone > 0 || self.place == Place::Gone {
            v.push((Place::Gone, GONE.into(), gone));
        }
        v
    }

    fn place_box(&self, i: usize) -> Rect {
        Rect::new(10.0, BAR + 26.0 + 30.0 * i as f32 - self.side_scroll, SIDE - 20.0, 30.0)
    }

    fn button_box(&self, b: Button) -> Rect {
        let x = match b {
            Button::Trash => PANE - 42.0,
            Button::Compose => PANE + 12.0,
            Button::Style => PANE + 64.0,
            Button::Check => PANE + 102.0,
            Button::Table => PANE + 140.0,
        };
        Rect::new(x, 11.0, 34.0, 30.0)
    }

    fn search_box(&self) -> Rect {
        let w = (self.size.0 - PANE - 200.0).clamp(110.0, 200.0);
        Rect::new(self.size.0 - w - 14.0, 12.0, w, 28.0)
    }

    fn list_box(&self) -> Rect {
        Rect::new(SIDE, BAR, LIST, self.size.1 - BAR)
    }

    fn fits(&self, n: &Note) -> bool {
        let q = self.query.trim();
        if !q.is_empty() {
            // As on the Mac, a search looks through every folder.
            return n.has(q) && (n.folder == GONE) == (self.place == Place::Gone);
        }
        match &self.place {
            Place::All => n.folder != GONE,
            Place::Folder(f) => n.folder == *f,
            Place::Gone => n.folder == GONE,
        }
    }

    /// Names the folder of each note, where notes of several are shown together.
    fn mixed(&self) -> bool {
        self.place == Place::All || !self.query.trim().is_empty()
    }

    /// Lays out the list again.
    fn refresh(&mut self) {
        let tall = if self.mixed() { 66.0 } else { 50.0 };
        let mut y = 4.0;
        let mut v = Vec::new();
        for (title, ids) in self.book.groups(|n| self.fits(n)) {
            v.push((Rect::new(SIDE + 10.0, y, LIST - 20.0, HEAD), Line::Head(title)));
            y += HEAD;
            for id in ids {
                v.push((Rect::new(SIDE + 10.0, y, LIST - 20.0, tall), Line::Note(id)));
                y += tall;
            }
            y += 8.0;
        }
        self.lines = v;
        self.set_scroll(self.scroll);
        self.redraw();
    }

    fn set_scroll(&mut self, y: f32) {
        let end = self.lines.last().map_or(0.0, |l| l.0.y + l.0.h + 12.0);
        self.scroll = y.min(end - self.list_box().h).max(0.0);
    }

    fn set_side_scroll(&mut self, y: f32) {
        let end = BAR + 26.0 + 30.0 * self.places().len() as f32 + 8.0;
        self.side_scroll = y.min(end - (self.size.1 - FOOT)).max(0.0);
    }

    fn ids(&self) -> Vec<&str> {
        self.lines.iter().filter_map(|l| if let Line::Note(id) = &l.1 { Some(id.as_str()) } else { None }).collect()
    }

    /// Brings a note's row into view.
    fn reveal(&mut self, id: &str) {
        let Some(r) = self.lines.iter().find(|l| matches!(&l.1, Line::Note(n) if n == id)).map(|l| l.0) else { return };
        let h = self.list_box().h;
        // The first note takes its heading along.
        let top = if r.y < HEAD + 10.0 { 0.0 } else { r.y - 4.0 };
        self.set_scroll(self.scroll.min(top).max(r.y + r.h + 8.0 - h));
        self.redraw();
    }

    fn gone(&self) -> bool {
        self.open.as_ref().and_then(|id| self.book.get(id)).is_some_and(|n| n.folder == GONE)
    }

    fn usable(&self, b: Button) -> bool {
        match b {
            Button::Compose => true,
            Button::Trash => self.open.is_some(),
            _ => self.open.is_some() && !self.gone(),
        }
    }

    fn hit(&self, x: f32, y: f32) -> Hit {
        if let Some(l) = chrome::light_at(x, y) {
            return Hit::Light(l);
        }
        let all = [Button::Trash, Button::Compose, Button::Style, Button::Check, Button::Table];
        if let Some(b) = all.into_iter().find(|b| self.button_box(*b).contains(x, y)) {
            return if self.usable(b) { Hit::Button(b) } else { Hit::None };
        }
        if self.search_box().contains(x, y) {
            return Hit::Search;
        }
        if y < BAR {
            return Hit::None;
        }
        if x < SIDE {
            if y > self.size.1 - FOOT {
                return if x < 130.0 { Hit::NewFolder } else { Hit::None };
            }
            let n = self.places().len();
            return (0..n).find(|i| self.place_box(*i).contains(x, y)).map_or(Hit::None, Hit::Place);
        }
        if x < PANE {
            let y = y - BAR + self.scroll;
            let at = self.lines.iter().position(|l| matches!(l.1, Line::Note(_)) && l.0.contains(x, y));
            return at.map_or(Hit::None, Hit::Note);
        }
        Hit::None
    }

    fn note_at(&self, line: usize) -> Option<String> {
        if let Some((_, Line::Note(id))) = self.lines.get(line) { Some(id.clone()) } else { None }
    }

    // ---- Drawing ------------------------------------------------------------------------

    fn paint(&self) -> Result<()> {
        let l = look(self.dark);
        let (w, h) = self.size;
        let live = if self.active { 1.0 } else { 0.5 };
        self.gfx.paint(&self.surface, self.scale, &[], |p| {
            p.fill(Rect::new(0.0, 0.0, w, h), 0.0, l.paper);
            self.paint_note(p, &l, live)?;
            self.paint_list(p, &l, live)?;
            self.paint_side(p, &l, live)
        })
    }

    fn paint_note(&self, p: &Painter, l: &Look, live: f32) -> Result<()> {
        let (w, h) = self.size;
        let ink = |b: Button| faded(l.ink, if self.usable(b) { 0.75 * live } else { 0.25 });
        for b in [Button::Compose, Button::Style, Button::Check, Button::Table] {
            let r = self.button_box(b);
            if self.hover == Hit::Button(b) {
                p.fill(r, 7.0, faded(l.ink, if self.down == self.hover { 0.14 } else { 0.07 }));
            }
            let c = ink(b);
            let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            let line = |ax: f32, ay: f32, bx: f32, by: f32, w: f32| p.line(v(x + ax, y + ay), v(x + bx, y + by), w, c);
            match b {
                // A sheet with a pencil.
                Button::Compose => {
                    let sheet = [
                        Op::Move(v(x + 6.0, y + 0.5)),
                        Op::Line(v(x + 6.0, y + 4.5)),
                        Op::Arc(2.5, v(x + 3.5, y + 7.0)),
                        Op::Line(v(x - 4.5, y + 7.0)),
                        Op::Arc(2.5, v(x - 7.0, y + 4.5)),
                        Op::Line(v(x - 7.0, y - 3.5)),
                        Op::Arc(2.5, v(x - 4.5, y - 6.0)),
                        Op::Line(v(x - 0.5, y - 6.0)),
                    ];
                    p.path(&sheet, c, Some(1.3))?;
                    line(-2.2, 2.2, 6.6, -6.6, 2.4);
                }
                Button::Style => p.put(&p.fit("Aa", Rect { y: r.y - 1.0, ..r }, 15.5, 500, Align::Center, 1)?, c),
                Button::Check => {
                    p.ring(x - 5.0, y - 4.0, 2.9, 1.2, c);
                    p.ring(x - 5.0, y + 4.5, 2.9, 1.2, c);
                    line(-6.3, -4.0, -5.3, -2.9, 1.1);
                    line(-5.3, -2.9, -3.5, -5.3, 1.1);
                    line(0.5, -4.0, 8.0, -4.0, 1.4);
                    line(0.5, 4.5, 8.0, 4.5, 1.4);
                }
                Button::Table => {
                    p.stroke(Rect::new(x - 7.5, y - 6.0, 15.0, 12.0), 2.0, 1.3, c);
                    line(-7.0, -2.0, 7.0, -2.0, 1.1);
                    line(-7.0, 2.0, 7.0, 2.0, 1.1);
                    line(0.0, -5.5, 0.0, 5.5, 1.1);
                }
                Button::Trash => {}
            }
        }
        let s = self.search_box();
        p.fill(s, 7.0, if self.dark { rgba(0.184, 0.184, 0.184, 1.0) } else { rgba(1.0, 1.0, 1.0, 1.0) });
        p.stroke(s, 7.0, 1.0, faded(l.ink, 0.14));
        p.symbol('\u{E721}', Rect::new(s.x + 5.0, s.y, 20.0, s.h), 12.0, faded(l.ink, 0.6))?;
        if self.query.is_empty() {
            let r = Rect::new(s.x + 28.0, s.y - 0.5, s.w - 32.0, s.h);
            p.put(&p.fit("Search", r, 12.5, 400, Align::Left, 1)?, faded(l.ink, 0.42));
        }
        let line = Rect::new(PANE + 20.0, BAR, w - PANE - 40.0, DATE);
        if let Some(t) = &self.trouble {
            let red = if self.dark { rgba(1.0, 0.41, 0.38, 1.0) } else { rgba(0.80, 0.10, 0.08, 1.0) };
            p.put(&p.fit(t, line, 12.0, 600, Align::Center, 1)?, red);
        } else if let Some(n) = self.open.as_ref().and_then(|id| self.book.get(id)) {
            let t = notebook::long_time(n.edited);
            p.put(&p.fit(&t, line, 11.5, 400, Align::Center, 1)?, faded(l.ink, 0.42));
        } else {
            let r = Rect::new(PANE, BAR, w - PANE, h - BAR - BAR);
            p.put(&p.fit("No Note Selected", r, 17.0, 400, Align::Center, 1)?, faded(l.ink, 0.3));
        }
        Ok(())
    }

    fn paint_list(&self, p: &Painter, l: &Look, live: f32) -> Result<()> {
        let h = self.size.1;
        p.fill(Rect::new(SIDE, 0.0, LIST, h), 0.0, l.list);
        let mixed = self.mixed();
        let area = self.list_box();
        p.clipped(area, || {
            for (i, (r, line)) in self.lines.iter().enumerate() {
                let r = Rect { y: r.y + BAR - self.scroll, ..*r };
                if r.y + r.h < BAR || r.y > h {
                    continue;
                }
                match line {
                    Line::Head(t) => {
                        let r = Rect::new(r.x + 8.0, r.y + 6.0, r.w - 16.0, r.h - 8.0);
                        p.put(&p.fit(t, r, 13.0, 700, Align::Left, 1)?, faded(l.ink, 0.75));
                    }
                    Line::Note(id) => {
                        let Some(n) = self.book.get(id) else { continue };
                        let on = self.open.as_ref() == Some(id);
                        if on {
                            p.fill(r, 8.0, if self.active { l.chosen } else { faded(l.ink, 0.13) });
                        }
                        let next = self.lines.get(i + 1);
                        let below = |n: &(Rect, Line)| matches!(&n.1, Line::Note(id) if self.open.as_ref() != Some(id));
                        if !on && next.is_some_and(below) {
                            p.fill(Rect::new(r.x + 14.0, r.y + r.h - 0.5, r.w - 28.0, 1.0), 0.0, l.rule);
                        }
                        let t = Rect::new(r.x + 14.0, r.y + 6.0, r.w - 28.0, 19.0);
                        p.put(&p.fit(n.title(), t, 13.0, 700, Align::Left, 1)?, l.ink);
                        let t = Rect { y: t.y + 18.0, h: 17.0, ..t };
                        let time = notebook::short_time(n.edited);
                        p.put(&p.fit(&time, t, 12.0, 400, Align::Left, 1)?, faded(l.ink, 0.95));
                        let x = self.gfx.measure(&time, 12.0, false) + 8.0;
                        let rest = Rect { x: t.x + x, w: (t.w - x).max(10.0), ..t };
                        p.put(&p.fit(n.snippet(), rest, 12.0, 400, Align::Left, 1)?, faded(l.ink, 0.55));
                        if mixed {
                            let t = Rect { y: t.y + 17.0, h: 16.0, ..t };
                            p.symbol('\u{E8B7}', Rect::new(t.x - 1.0, t.y, 14.0, t.h), 10.5, faded(l.ink, 0.5))?;
                            let t = Rect { x: t.x + 17.0, w: t.w - 17.0, ..t };
                            p.put(&p.fit(&n.folder, t, 11.0, 400, Align::Left, 1)?, faded(l.ink, 0.5));
                        }
                    }
                }
            }
            Ok(())
        })?;
        let end = self.lines.last().map_or(0.0, |l| l.0.y + l.0.h + 12.0);
        if end > area.h && self.hover != Hit::None {
            let k = area.h / end;
            let t = Rect::new(PANE - 9.0, BAR + self.scroll * k + 2.0, 6.0, (area.h * k - 4.0).max(20.0));
            p.fill(t, 3.0, faded(l.ink, 0.28));
        }
        if self.lines.is_empty() {
            let r = Rect::new(SIDE, BAR, LIST, h - 2.0 * BAR);
            let t = if self.query.trim().is_empty() { "No Notes" } else { "No Results" };
            p.put(&p.fit(t, r, 15.0, 400, Align::Center, 1)?, faded(l.ink, 0.35));
        }
        let title = match &self.place {
            _ if !self.query.trim().is_empty() => "Search",
            Place::All => "All Notes",
            Place::Folder(f) => f,
            Place::Gone => GONE,
        };
        let r = Rect::new(SIDE + 18.0, 9.0, LIST - 66.0, 19.0);
        p.put(&p.fit(title, r, 14.0, 700, Align::Left, 1)?, faded(l.ink, live));
        let n = self.ids().len();
        let count = if n == 1 { "1 note".into() } else { format!("{n} notes") };
        p.put(&p.fit(&count, Rect { y: 26.0, h: 16.0, ..r }, 11.0, 400, Align::Left, 1)?, faded(l.ink, 0.55 * live));
        let r = self.button_box(Button::Trash);
        if self.hover == Hit::Button(Button::Trash) {
            p.fill(r, 7.0, faded(l.ink, if self.down == self.hover { 0.14 } else { 0.07 }));
        }
        let on = self.usable(Button::Trash);
        p.symbol('\u{E74D}', r, 14.5, faded(l.ink, if on { 0.75 * live } else { 0.25 }))?;
        p.fill(Rect::new(PANE - 1.0, 0.0, 1.0, h), 0.0, l.rule);
        Ok(())
    }

    fn paint_side(&self, p: &Painter, l: &Look, live: f32) -> Result<()> {
        let h = self.size.1;
        p.fill(Rect::new(0.0, 0.0, SIDE, h), 0.0, l.side);
        p.fill(Rect::new(SIDE - 1.0, 0.0, 1.0, h), 0.0, l.rule);
        p.clipped(Rect::new(0.0, BAR, SIDE - 1.0, h - BAR - FOOT), || {
            let r = Rect::new(18.0, BAR + 4.0 - self.side_scroll, SIDE - 30.0, 18.0);
            p.put(&p.fit("On My PC", r, 11.0, 700, Align::Left, 1)?, faded(l.ink, 0.45));
            for (i, (place, name, count)) in self.places().into_iter().enumerate() {
                let r = self.place_box(i);
                if self.drag == Some(Some(i)) {
                    p.fill(r, 6.0, l.chosen);
                } else if place == self.place && self.query.trim().is_empty() {
                    p.fill(r, 6.0, faded(l.ink, 0.12));
                }
                let s = if place == Place::Gone { '\u{E74D}' } else { '\u{E8B7}' };
                p.symbol(s, Rect::new(r.x + 6.0, r.y, 22.0, r.h), 15.0, faded(l.yellow, live.max(0.6)))?;
                let t = Rect::new(r.x + 34.0, r.y - 0.5, r.w - 72.0, r.h);
                p.put(&p.fit(&name, t, 13.0, 400, Align::Left, 1)?, faded(l.ink, live.max(0.6)));
                let t = Rect::new(r.x, r.y - 0.5, r.w - 10.0, r.h);
                p.put(&p.fit(&count.to_string(), t, 12.0, 400, Align::Right, 1)?, faded(l.ink, 0.42));
            }
            Ok(())
        })?;
        let y = h - FOOT / 2.0;
        let c = faded(l.ink, if self.hover == Hit::NewFolder { 0.9 } else { 0.6 });
        p.ring(24.0, y, 6.8, 1.2, c);
        p.line(v(20.8, y), v(27.2, y), 1.2, c);
        p.line(v(24.0, y - 3.2), v(24.0, y + 3.2), 1.2, c);
        p.put(&p.fit("New Folder", Rect::new(37.0, y - 10.5, 100.0, 20.0), 12.5, 400, Align::Left, 1)?, c);
        let light = |h: Hit| if let Hit::Light(l) = h { Some(l) } else { None };
        chrome::draw_lights(p, self.active, light(self.hover).is_some(), light(self.down), faded(l.ink, 0.22))
    }

    // ---- Fields -------------------------------------------------------------------------

    fn field(&self, id: usize, r: Rect, text: &str) -> Result<HWND> {
        let s = |v: f32| (v * self.scale).round() as i32;
        unsafe {
            let me: HINSTANCE = GetModuleHandleW(None)?.into();
            let h = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                &HSTRING::from(text),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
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

    fn place_children(&self) {
        let s = |v: f32| (v * self.scale).round() as i32;
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        let (w, h) = self.size;
        let b = self.search_box();
        unsafe {
            if !self.editor.is_invalid() {
                let y = BAR + DATE;
                let _ = SetWindowPos(self.editor, None, s(PANE), s(y), s(w - PANE), s(h - y), flags);
                editor::margins(self.editor, s(28.0));
            }
            if !self.search.is_invalid() {
                let _ =
                    SetWindowPos(self.search, None, s(b.x + 27.0), s(b.y + 5.5), s(b.w - 34.0), s(18.0), flags);
            }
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
        self.set_side_scroll(self.side_scroll);
        self.place_children();
        self.redraw();
    }

    // ---- Menus --------------------------------------------------------------------------

    fn note_menu(&self, id: &str) -> Vec<Row<Cmd>> {
        let Some(n) = self.book.get(id) else { return Vec::new() };
        if n.folder == GONE {
            return vec![row("Recover", "", true, Cmd::Recover), Row::Sep, row("Delete…", "⌦", true, Cmd::Delete)];
        }
        let mut m = vec![
            row(if n.pinned { "Unpin Note" } else { "Pin Note" }, "", true, Cmd::Pin),
            row("Duplicate Note", "", n.saved, Cmd::Duplicate),
            Row::Sep,
        ];
        let others = self.book.folders.iter().enumerate().filter(|f| *f.1 != n.folder);
        m.extend(others.take(12).map(|(i, f)| row(format!("Move to “{f}”"), "", true, Cmd::Move(i))));
        if self.book.folders.len() > 1 {
            m.push(Row::Sep);
        }
        m.push(row("Delete", "⌦", true, Cmd::Delete));
        m.extend([Row::Sep, row("New Note", "⌃N", true, Cmd::New)]);
        m
    }

    fn place_menu(&self) -> Vec<Row<Cmd>> {
        let own = matches!(&self.place, Place::Folder(f) if f != FIRST);
        vec![
            row("Rename Folder", "", own, Cmd::Rename),
            row("Delete Folder", "", own, Cmd::RemoveFolder),
            Row::Sep,
            row("New Folder", "⌃⇧N", true, Cmd::NewFolder),
        ]
    }

    /// The note to show once this one is gone.
    fn neighbour(&self, id: &str) -> Option<String> {
        let ids = self.ids();
        let i = ids.iter().position(|n| *n == id)?;
        ids.get(i + 1).or(if i > 0 { ids.get(i - 1) } else { None }).map(|s| s.to_string())
    }
}

fn style_menu(e: HWND) -> Vec<Row<Cmd>> {
    let tick = |on: bool, s: &str| if on { format!("✓ {s}") } else { s.to_string() };
    let (now, list) = (editor::style(e), editor::list(e));
    let style = |s, name: &str, keys| row(tick(now == s, name), keys, true, Cmd::Style(s));
    let mark = |m, name: &str, keys| row(tick(editor::has(e, m), name), keys, true, Cmd::Mark(m));
    vec![
        style(Style::Title, "Title", "⌃⇧T"),
        style(Style::Heading, "Heading", "⌃⇧H"),
        style(Style::Subheading, "Subheading", "⌃⇧J"),
        style(Style::Body, "Body", "⌃⇧B"),
        style(Style::Mono, "Monostyled", "⌃⇧M"),
        Row::Sep,
        row(tick(list == Some(List::Bullets), "Bulleted List"), "⌃⇧7", true, Cmd::List(List::Bullets)),
        row(tick(list == Some(List::Numbers), "Numbered List"), "⌃⇧9", true, Cmd::List(List::Numbers)),
        row("Checklist", "⌃⇧L", true, Cmd::Check),
        Row::Sep,
        mark(Mark::Bold, "Bold", "⌃B"),
        mark(Mark::Italic, "Italic", "⌃I"),
        mark(Mark::Underline, "Underline", "⌃U"),
        mark(Mark::Strike, "Strikethrough", "⌃⇧X"),
    ]
}

// ---- Notes in and out of the editor -----------------------------------------------------
// From here on nothing may hold window state while it talks to the editor.

/// Takes over what was typed: into the list now, into the file a moment later.
fn typed(h: HWND) {
    let Some(e) = with(|w| w.editor) else { return };
    let text = String::from_utf16_lossy(&editor::text(e));
    with(|w| {
        let Some(id) = w.open.clone() else { return };
        if let Some(n) = w.book.get_mut(&id) {
            n.text = text;
            n.edited = notebook::now();
            w.dirty = true;
            w.refresh();
            w.reveal(&id);
        }
    });
    unsafe { SetTimer(Some(h), SAVE, 800, None) };
}

/// Writes the open note, if it changed. Returns whether everything is safe on the disk.
fn save(h: HWND) -> bool {
    let _ = unsafe { KillTimer(Some(h), SAVE) };
    let Some((e, dark, id)) = with(|w| w.open.clone().filter(|_| w.dirty).map(|id| (w.editor, w.dark, id))).flatten()
    else {
        return true;
    };
    // What was typed just now may not have been looked at yet.
    let text = String::from_utf16_lossy(&editor::text(e));
    let rtf = editor::store(e, dark);
    let done = with(|w| {
        let Some(n) = w.book.get_mut(&id) else { return true };
        n.text = text;
        if n.is_blank() && !n.saved {
            w.dirty = false;
            return true;
        }
        let r = match rtf {
            Some(b) => w.book.save(&id, &b),
            None => Err(std::io::Error::other("The text could not be read.")),
        };
        w.dirty = r.is_err();
        w.trouble = r.err().map(|e| format!("This note isn’t saved yet: {e}"));
        w.redraw();
        !w.dirty
    });
    if done != Some(true) {
        // Perhaps the disk has room again later.
        unsafe { SetTimer(Some(h), SAVE, 5000, None) };
        return false;
    }
    true
}

/// Shows another note. Stays where it is when the open one cannot be saved.
fn open(h: HWND, id: Option<String>) -> bool {
    if !save(h) {
        return false;
    }
    let got = with(|w| {
        if let Some(old) = w.open.take() {
            // A new note in which nothing was written leaves no trace.
            if Some(&old) != id.as_ref() && w.book.get(&old).is_some_and(Note::is_blank) {
                w.book.forget(&old);
            }
        }
        w.trouble = None;
        w.refresh();
        let note = id.as_ref().and_then(|id| w.book.get(id)).cloned();
        (w.editor, w.dark, note.map(|n| (w.book.path(&n), n)))
    });
    let Some((e, dark, note)) = got else { return false };
    let Some((path, note)) = note else {
        let _ = unsafe { ShowWindow(e, SW_HIDE) };
        return true;
    };
    let file = if note.saved { std::fs::read(&path).map(Some) } else { Ok(None) };
    let trouble = match file {
        Ok(b) => (!editor::load(e, b.as_deref(), dark)).then(|| "This note can’t be read.".to_string()),
        Err(e2) => {
            editor::load(e, None, dark);
            Some(format!("This note can’t be opened: {e2}"))
        }
    };
    // Nothing may be typed over a note that is not shown in full.
    let locked = trouble.is_some() || note.folder == GONE;
    unsafe {
        SendMessageW(e, EM_SETREADONLY, Some(WPARAM(locked as usize)), None);
        let _ = ShowWindow(e, SW_SHOWNA);
    }
    with(|w| {
        (w.open, w.dirty, w.trouble) = (Some(note.id.clone()), false, trouble);
        w.reveal(&note.id);
    });
    true
}

/// Opens the note, or the first in the list when that one is not there.
fn open_first(h: HWND, prefer: Option<String>) {
    let id = with(|w| {
        w.refresh();
        let ids = w.ids();
        prefer.filter(|p| ids.contains(&p.as_str())).or(ids.first().map(|s| s.to_string()))
    });
    open(h, id.flatten());
}

fn focus(h: HWND) {
    let _ = unsafe { SetFocus(Some(h)) };
}

fn fail(h: HWND, r: std::io::Result<()>) {
    if let Err(e) = r {
        unsafe { MessageBoxW(Some(h), &HSTRING::from(e.to_string()), w!("Notes"), MB_OK | MB_ICONWARNING) };
    }
}

fn go(h: HWND, place: Place) {
    if !save(h) {
        return;
    }
    clear_search(h);
    let same = with(|w| std::mem::replace(&mut w.place, place.clone()) == place);
    if same == Some(false) {
        with(|w| w.scroll = 0.0);
        open_first(h, None);
    }
}

fn clear_search(h: HWND) {
    let field = with(|w| {
        w.query.clear();
        let f = std::mem::take(&mut w.search);
        if w.focus == f {
            w.focus = h;
        }
        w.refresh();
        f
    });
    if let Some(f) = field.filter(|f| !f.is_invalid()) {
        let _ = unsafe { DestroyWindow(f) };
    }
}

fn end_rename(h: HWND, keep: bool) {
    let Some((field, old)) = with(|w| w.rename.take()).flatten() else { return };
    let new = text_of(field);
    let r = with(|w| {
        let r = if keep { w.book.rename_folder(&old, &new) } else { Ok(old.clone()) };
        if let Ok(name) = &r
            && w.place == Place::Folder(old.clone())
        {
            w.place = Place::Folder(name.clone());
        }
        w.refresh();
        r.map(drop)
    });
    let _ = unsafe { DestroyWindow(field) };
    fail(h, r.unwrap_or(Ok(())));
}

/// The note a command is about: the one in the menu, else the open one.
fn command(h: HWND, c: Cmd, note: Option<String>) {
    let Some((e, current)) = with(|w| (w.editor, w.open.clone())) else { return };
    let id = note.or(current.clone());
    let locked = with(|w| !w.usable(Button::Style)).unwrap_or(true);
    match c {
        Cmd::New => {
            if !save(h) {
                return;
            }
            clear_search(h);
            // One empty note is enough.
            let blank = with(|w| w.open.as_ref().and_then(|id| w.book.get(id)).is_some_and(|n| n.is_blank() && !n.saved));
            if blank != Some(true) {
                let id = with(|w| {
                    if w.place == Place::Gone {
                        w.place = Place::All;
                    }
                    let folder = if let Place::Folder(f) = &w.place { f.clone() } else { FIRST.into() };
                    w.book.add(&folder)
                });
                open(h, id);
            }
            focus(e);
        }
        Cmd::NewFolder => {
            if !save(h) {
                return;
            }
            end_rename(h, true);
            match with(|w| w.book.add_folder()) {
                Some(Ok(name)) => {
                    go(h, Place::Folder(name));
                    command(h, Cmd::Rename, None);
                }
                Some(Err(e)) => fail(h, Err(e)),
                None => {}
            }
        }
        Cmd::Rename => {
            let field = with(|w| {
                let Place::Folder(name) = w.place.clone() else { return None };
                let i = w.places().iter().position(|p| p.0 == w.place)?;
                let r = w.place_box(i);
                // Also when the folder is below the edge of a long list.
                let low = r.y + r.h - (w.size.1 - FOOT);
                w.set_side_scroll(w.side_scroll + low.max(0.0));
                let r = w.place_box(i);
                let f = w.field(RENAME, Rect::new(r.x + 33.0, r.y + 6.0, r.w - 42.0, 18.0), &name).ok()?;
                w.rename = Some((f, name));
                w.redraw();
                Some(f)
            });
            if let Some(f) = field.flatten() {
                unsafe { SendMessageW(f, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1))) };
                focus(f);
            }
        }
        Cmd::RemoveFolder => {
            if !save(h) {
                return;
            }
            let name = with(|w| if let Place::Folder(f) = &w.place { Some(f.clone()) } else { None }).flatten();
            if let Some(name) = name {
                open(h, None);
                let r = with(|w| {
                    let r = w.book.remove_folder(&name);
                    if !w.book.folders.contains(&name) {
                        w.place = Place::All;
                    }
                    r
                });
                open_first(h, None);
                fail(h, r.unwrap_or(Ok(())));
            }
        }
        Cmd::Pin | Cmd::Move(_) | Cmd::Recover | Cmd::Duplicate => {
            let Some(id) = id else { return };
            if !save(h) {
                return;
            }
            let r = with(|w| {
                let next = w.neighbour(&id);
                let r = match c {
                    Cmd::Pin => w.book.pin(&id),
                    Cmd::Recover => w.book.recover(&id),
                    Cmd::Move(i) => match w.book.folders.get(i).cloned() {
                        Some(f) => w.book.move_to(&id, &f),
                        None => Ok(()),
                    },
                    _ => w.book.duplicate(&id).map(drop),
                };
                w.refresh();
                (r, next, w.open.as_ref() == Some(&id) && !w.ids().contains(&id.as_str()))
            });
            if let Some((r, next, left)) = r {
                if left {
                    open_first(h, next);
                }
                fail(h, r);
            }
        }
        Cmd::Delete => {
            let Some(id) = id else { return };
            // A note that never got a file is simply dropped.
            if !save(h) {
                return;
            }
            let Some((note, path, next)) = with(|w| {
                let n = w.book.get(&id)?.clone();
                Some((n.clone(), w.book.path(&n), w.neighbour(&id)))
            })
            .flatten() else {
                return;
            };
            let mut r = Ok(());
            if !note.saved {
                with(|w| (w.open, w.dirty) = (None, false));
                with(|w| w.book.forget(&id));
            } else if note.folder == GONE {
                // On to the Recycle Bin of Windows, from which it can still be fetched.
                let done = files::trash(h, &[path.to_string_lossy().into_owned()]);
                if done.is_err() || path.exists() {
                    return;
                }
                with(|w| w.book.erased(&id));
            } else {
                r = with(|w| w.book.move_to(&id, GONE)).unwrap_or(Ok(()));
            }
            if r.is_ok() && (current.as_ref() == Some(&id) || current.is_none()) {
                open_first(h, next);
            }
            with(Window::refresh);
            fail(h, r);
        }
        Cmd::Search => {
            let f = with(|w| {
                if w.search.is_invalid() {
                    let b = w.search_box();
                    let r = Rect::new(b.x + 27.0, b.y + 5.5, b.w - 34.0, 18.0);
                    w.search = w.field(SEARCH, r, "").unwrap_or_default();
                }
                w.search
            });
            if let Some(f) = f.filter(|f| !f.is_invalid()) {
                focus(f);
                unsafe { SendMessageW(f, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1))) };
            }
        }
        _ if locked => {}
        Cmd::Style(s) => edit(e, || editor::set_style(e, s)),
        Cmd::Mark(m) => edit(e, || editor::toggle(e, m)),
        Cmd::List(l) => edit(e, || editor::toggle_list(e, l)),
        Cmd::Check => edit(e, || editor::toggle_checks(e)),
        Cmd::Table => edit(e, || editor::insert_table(e)),
    }
}

fn edit(e: HWND, f: impl FnOnce()) {
    f();
    focus(e);
    changed(e);
}

/// Tells the window once, however many changes come together.
fn changed(e: HWND) {
    if !editor::is_quiet()
        && !TOLD.replace(true)
        && let Ok(p) = unsafe { GetParent(e) }
    {
        let _ = unsafe { PostMessageW(Some(p), MSG_TYPED, WPARAM(0), LPARAM(0)) };
    }
}

fn text_of(h: HWND) -> String {
    let mut b = vec![0u16; unsafe { GetWindowTextLengthW(h) }.max(0) as usize + 1];
    let n = unsafe { GetWindowTextW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

fn held(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

/// Keys that work wherever the focus is.
fn shortcut(h: HWND, k: VIRTUAL_KEY) -> bool {
    if !held(VK_CONTROL) || held(VK_MENU) {
        return false;
    }
    let key = char::from_u32(k.0 as u32).unwrap_or(' ');
    let c = match (key, held(VK_SHIFT)) {
        ('N', false) => Cmd::New,
        ('N', true) => Cmd::NewFolder,
        ('F', false) => Cmd::Search,
        ('T', true) => Cmd::Style(Style::Title),
        ('H', true) => Cmd::Style(Style::Heading),
        ('J', true) => Cmd::Style(Style::Subheading),
        ('B', true) => Cmd::Style(Style::Body),
        ('M', true) => Cmd::Style(Style::Mono),
        ('L', true) => Cmd::Check,
        ('7', true) => Cmd::List(List::Bullets),
        ('9', true) => Cmd::List(List::Numbers),
        ('X', true) => Cmd::Mark(Mark::Strike),
        ('W', false) => {
            chrome::press(h, Light::Close);
            return true;
        }
        ('S', false) => {
            save(h);
            return true;
        }
        _ => return false,
    };
    command(h, c, None);
    true
}

unsafe extern "system" fn field_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, _: usize) -> LRESULT {
    unsafe {
        let parent = GetParent(h).unwrap_or_default();
        let tell = |what| drop(PostMessageW(Some(parent), MSG_FIELD, WPARAM(what), LPARAM(h.0 as isize)));
        match msg {
            WM_KEYDOWN if shortcut(parent, VIRTUAL_KEY(wp.0 as u16)) => return LRESULT(0),
            WM_KEYDOWN if wp.0 as u16 == VK_RETURN.0 => {
                tell(1);
                return LRESULT(0);
            }
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
                tell(2);
                return LRESULT(0);
            }
            // Would only beep: Enter, Escape and letters with Ctrl that are dealt with above.
            WM_CHAR if [6, 13, 14, 19, 23, 27].contains(&wp.0) => return LRESULT(0),
            WM_KILLFOCUS if id == RENAME => tell(3),
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

unsafe extern "system" fn editor_proc(e: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        let parent = GetParent(e).unwrap_or_default();
        let free = GetWindowLongPtrW(e, GWL_STYLE) as u32 & ES_READONLY as u32 == 0;
        let pass = || DefSubclassProc(e, msg, wp, lp);
        match msg {
            WM_KEYDOWN => {
                let k = VIRTUAL_KEY(wp.0 as u16);
                if shortcut(parent, k) {
                    return LRESULT(0);
                }
                let (ctrl, shift) = (held(VK_CONTROL), held(VK_SHIFT));
                let paste = ctrl && k == VIRTUAL_KEY(0x56) || shift && k == VK_INSERT;
                if free && paste {
                    SendMessageW(e, WM_PASTE, None, None);
                    return LRESULT(0);
                }
                let own = match k {
                    VK_RETURN if free && !ctrl && !shift => editor::enter(e),
                    VK_BACK if free && !ctrl => editor::backspace(e),
                    _ => false,
                };
                if own {
                    changed(e);
                    return LRESULT(0);
                }
            }
            // Dealt with as a key above. Tab and the like still come through.
            WM_CHAR if [2, 6, 8, 13, 14, 19, 22, 23].contains(&wp.0) => return LRESULT(0),
            WM_CHAR if free && wp.0 >= 32 => editor::before_letter(e),
            WM_PASTE if free => {
                editor::pasted(e, || {
                    pass();
                });
                changed(e);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK
                if free && editor::tick(e, lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32) =>
            {
                changed(e);
                return LRESULT(0);
            }
            WM_CONTEXTMENU => {
                let mut at = POINT { x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32 };
                if lp.0 == -1 {
                    let _ = GetCursorPos(&mut at);
                }
                edit_menu(e, at, free);
                return LRESULT(0);
            }
            _ => {}
        }
        pass()
    }
}

fn edit_menu(e: HWND, at: POINT, free: bool) {
    let Some((gfx, scale, dark)) = with(|w| (w.gfx.clone(), w.scale, w.dark)) else { return };
    let (from, to) = editor::selection(e);
    let some = from != to;
    let can = |m: u32| unsafe { SendMessageW(e, m, None, None) }.0 != 0;
    let paste = can(EM_CANPASTE);
    let rows = [
        row("Undo", "⌃Z", free && can(EM_CANUNDO), WM_UNDO),
        row("Redo", "⌃Y", free && can(EM_CANREDO), EM_REDO),
        Row::Sep,
        row("Cut", "⌃X", free && some, WM_CUT),
        row("Copy", "⌃C", some, WM_COPY),
        row("Paste", "⌃V", free && paste, WM_PASTE),
        Row::Sep,
        row("Select All", "⌃A", true, EM_SETSEL),
    ];
    if let Some(m) = popup::show(&gfx, scale, dark, at, &rows) {
        let all = if m == EM_SETSEL { Some(LPARAM(-1)) } else { None };
        unsafe { SendMessageW(e, m, Some(WPARAM(0)), all) };
    }
    focus(e);
}

/// Only addresses that lead to the web or a mail program: a note may hold text from anywhere.
fn safe_link(text: &str) -> Option<String> {
    let t = text.trim();
    let low = t.to_lowercase();
    if ["https://", "http://", "mailto:"].iter().any(|s| low.starts_with(s)) {
        return Some(t.into());
    }
    low.starts_with("www.").then(|| format!("https://{t}"))
}

fn press(h: HWND, hit: Hit) {
    let screen = |x: f32, y: f32| {
        let s = with(|w| w.scale).unwrap_or(1.0);
        let mut p = POINT { x: (x * s) as i32, y: (y * s) as i32 };
        let _ = unsafe { ClientToScreen(h, &mut p) };
        p
    };
    match hit {
        Hit::Light(l) => chrome::press(h, l),
        Hit::Place(i) => {
            if let Some(p) = with(|w| w.places().get(i).map(|p| p.0.clone())).flatten() {
                go(h, p);
            }
        }
        Hit::NewFolder => command(h, Cmd::NewFolder, None),
        Hit::Search => command(h, Cmd::Search, None),
        Hit::Button(b) => match b {
            Button::Trash => command(h, Cmd::Delete, None),
            Button::Compose => command(h, Cmd::New, None),
            Button::Check => command(h, Cmd::Check, None),
            Button::Table => command(h, Cmd::Table, None),
            Button::Style => {
                let Some((e, gfx, scale, dark, r)) =
                    with(|w| (w.editor, w.gfx.clone(), w.scale, w.dark, w.button_box(Button::Style)))
                else {
                    return;
                };
                let rows = style_menu(e);
                match popup::show(&gfx, scale, dark, screen(r.x, r.y + r.h + 4.0), &rows) {
                    Some(c) => command(h, c, None),
                    None => focus(e),
                }
            }
        },
        Hit::Note(_) | Hit::None => {}
    }
}

fn menu(h: HWND, x: i32, y: i32) {
    let mut at = POINT { x, y };
    let _ = unsafe { ClientToScreen(h, &mut at) };
    let hit = with(|w| {
        let (x, y) = (x as f32 / w.scale, y as f32 / w.scale);
        w.hit(x, y)
    });
    let note = match hit {
        Some(Hit::Note(i)) => {
            let id = with(|w| w.note_at(i)).flatten();
            if id.is_none() || !open(h, id.clone()) {
                return;
            }
            id
        }
        Some(Hit::Place(i)) => {
            press(h, Hit::Place(i));
            None
        }
        _ => return,
    };
    let _ = unsafe { UpdateWindow(h) };
    let m = with(|w| {
        let rows = note.as_ref().map_or_else(|| w.place_menu(), |id| w.note_menu(id));
        (w.gfx.clone(), w.scale, w.dark, rows)
    });
    if let Some((gfx, scale, dark, rows)) = m
        && let Some(c) = popup::show(&gfx, scale, dark, at, &rows)
    {
        command(h, c, note);
    }
}

fn step(h: HWND, d: isize) {
    let id = with(|w| {
        let ids = w.ids();
        let now = w.open.as_ref().and_then(|o| ids.iter().position(|i| i == o));
        let to = now.map_or(0, |n| (n as isize + d).clamp(0, ids.len() as isize - 1)) as usize;
        ids.get(to).filter(|_| Some(to) != now).map(|s| s.to_string())
    });
    if let Some(Some(id)) = id {
        open(h, Some(id));
    }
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
                let on = wp.0 & 0xffff != 0;
                let now = GetFocus();
                let back = with(|w| {
                    w.active = on;
                    if !on && (now == h || GetParent(now).is_ok_and(|p| p == h)) {
                        w.focus = now;
                    }
                    w.redraw();
                    w.focus
                });
                if let Some(f) = back.filter(|_| on) {
                    focus(if IsWindowVisible(f).as_bool() { f } else { h });
                }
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
                (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: (780.0 * s) as i32, y: (380.0 * s) as i32 };
            }
            WM_DPICHANGED => {
                let r = *(lp.0 as *const RECT);
                with(|w| {
                    w.scale = (wp.0 & 0xffff) as f32 / 96.0;
                    w.dress();
                });
                let (w, t) = (r.right - r.left, r.bottom - r.top);
                let _ = SetWindowPos(h, None, r.left, r.top, w, t, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_SETTINGCHANGE => {
                let new = with(|w| {
                    let dark = sys::dark_mode();
                    (std::mem::replace(&mut w.dark, dark) != dark).then(|| {
                        w.dress();
                        w.redraw();
                        (w.editor, dark)
                    })
                });
                if let Some(Some((e, dark))) = new {
                    editor::set_dark(dark);
                    editor::dress(e, dark, paper(dark));
                    editor::tint_all(e, dark);
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(h);
                focus(h);
                let id = with(|w| {
                    let (x, y) = dips(w.scale);
                    (w.down, w.from) = (w.hit(x, y), (x, y));
                    w.redraw();
                    if let Hit::Note(i) = w.down { w.note_at(i) } else { None }
                });
                if let Some(Some(id)) = id
                    && with(|w| w.open.as_ref() == Some(&id)) == Some(false)
                {
                    open(h, Some(id));
                }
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
                    let now = w.hit(x, y);
                    let far = (x - w.from.0).hypot(y - w.from.1) > 6.0;
                    if wp.0 & 1 != 0 && matches!(w.down, Hit::Note(_)) && (far || w.drag.is_some()) {
                        let over = match now {
                            Hit::Place(i) if i > 0 => Some(i),
                            _ => None,
                        };
                        w.drag = Some(over);
                        w.redraw();
                    }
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
            WM_CAPTURECHANGED => {
                with(|w| {
                    w.drag = None;
                    w.redraw();
                });
            }
            WM_LBUTTONUP => {
                let r = with(|w| {
                    let (x, y) = dips(w.scale);
                    let down = std::mem::replace(&mut w.down, Hit::None);
                    w.redraw();
                    let to = w.drag.take().flatten().and_then(|i| w.places().get(i).map(|p| p.0.clone()));
                    (if w.hit(x, y) == down { down } else { Hit::None }, to, w.open.clone(), w.book.folders.clone())
                });
                let _ = ReleaseCapture();
                match r {
                    // Dropped on a folder.
                    Some((_, Some(to), id, folders)) => match to {
                        Place::Gone if with(|w| w.gone()) == Some(false) => command(h, Cmd::Delete, id),
                        Place::Folder(f) => {
                            if let Some(i) = folders.iter().position(|n| *n == f) {
                                command(h, Cmd::Move(i), id);
                            }
                        }
                        _ => {}
                    },
                    Some((hit, ..)) => press(h, hit),
                    None => {}
                }
            }
            WM_RBUTTONUP => {
                focus(h);
                menu(h, px, py);
            }
            WM_MOUSEWHEEL => {
                let mut p = POINT { x: px, y: py };
                let _ = ScreenToClient(h, &mut p);
                with(|w| {
                    let turn = (wp.0 >> 16) as i16 as f32 / 120.0 * -80.0;
                    if (p.x as f32) < SIDE * w.scale {
                        w.set_side_scroll(w.side_scroll + turn);
                    } else {
                        w.set_scroll(w.scroll + turn);
                    }
                    w.redraw();
                });
                // The field would stay where it is.
                end_rename(h, true);
            }
            WM_KEYDOWN => {
                let k = VIRTUAL_KEY(wp.0 as u16);
                if shortcut(h, k) {
                    return LRESULT(0);
                }
                match k {
                    VK_UP => step(h, -1),
                    VK_DOWN => step(h, 1),
                    VK_DELETE | VK_BACK => command(h, Cmd::Delete, None),
                    VK_RETURN | VK_TAB => {
                        if let Some(e) = with(|w| w.open.is_some().then_some(w.editor)).flatten() {
                            focus(e);
                        }
                    }
                    VK_ESCAPE => {
                        if with(|w| !w.query.is_empty()) == Some(true) {
                            clear_search(h);
                        }
                    }
                    _ => {}
                }
            }
            WM_COMMAND => {
                let (id, what) = (wp.0 & 0xffff, (wp.0 >> 16) as u32);
                let from = HWND(lp.0 as *mut _);
                if id == EDITOR && what == EN_CHANGE {
                    changed(from);
                } else if id == SEARCH && what == EN_CHANGE {
                    let text = text_of(from);
                    let id = with(|w| {
                        if w.search != from {
                            return None;
                        }
                        w.query = text;
                        w.scroll = 0.0;
                        w.refresh();
                        let ids = w.ids();
                        let same = w.open.as_ref().is_some_and(|o| ids.contains(&o.as_str()));
                        ids.first().filter(|_| !same).map(|s| s.to_string())
                    });
                    if let Some(Some(id)) = id {
                        open(h, Some(id));
                    }
                }
            }
            WM_NOTIFY => {
                let n = &*(lp.0 as *const NMHDR);
                if n.code == EN_LINK {
                    let l = std::ptr::read_unaligned(lp.0 as *const ENLINK);
                    let r = l.chrg;
                    if l.msg == WM_LBUTTONUP
                        && editor::selection(n.hwndFrom).0 == editor::selection(n.hwndFrom).1
                        && let Some(url) = safe_link(&editor::part(n.hwndFrom, r.cpMin, r.cpMax))
                    {
                        files::open(h, &url);
                    }
                }
            }
            MSG_TYPED => {
                TOLD.set(false);
                typed(h);
            }
            WM_TIMER if wp.0 == SAVE => {
                save(h);
            }
            MSG_FIELD => {
                let f = HWND(lp.0 as *mut _);
                let (naming, searching) =
                    with(|w| (w.rename.as_ref().is_some_and(|r| r.0 == f), w.search == f)).unwrap_or_default();
                if naming {
                    end_rename(h, wp.0 != 2);
                    if wp.0 != 3 {
                        focus(h);
                    }
                } else if searching && wp.0 == 2 {
                    clear_search(h);
                    focus(h);
                } else if searching && wp.0 == 1 {
                    focus(h);
                }
            }
            WM_CTLCOLOREDIT => {
                let from = HWND(lp.0 as *mut _);
                let c = with(|w| {
                    let naming = w.rename.as_ref().is_some_and(|r| r.0 == from);
                    if naming { (w.dark, paper(w.dark), w.side_brush) } else { (w.dark, w.field_colour(), w.brush) }
                });
                if let Some((dark, back, brush)) = c {
                    let dc = HDC(wp.0 as *mut _);
                    SetTextColor(dc, COLORREF(if dark { 0xe6e6e6 } else { 0x202020 }));
                    SetBkColor(dc, COLORREF(back));
                    return LRESULT(brush.0 as isize);
                }
            }
            WM_QUERYENDSESSION => {
                save(h);
                return LRESULT(1);
            }
            WM_CLOSE => {
                end_rename(h, true);
                let text = w!("The open note couldn’t be saved. If you close Notes now, its latest changes are lost.");
                let flags = MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2;
                if save(h) || MessageBoxW(Some(h), text, w!("Notes"), flags) == IDOK {
                    let _ = DestroyWindow(h);
                }
            }
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
    }
    LRESULT(0)
}

/// Opens the window; one that is open already comes forward.
pub fn show() {
    if let Ok(me) = std::env::current_exe()
        && let Ok(child) = std::process::Command::new(me).arg("--notes").spawn()
    {
        let _ = unsafe { AllowSetForegroundWindow(child.id()) };
    }
}

fn create(book: Book) -> Result<HWND> {
    unsafe {
        let me: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(proc),
            hInstance: me,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        });
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let none = WINDOW_EX_STYLE(0);
        let h = CreateWindowExW(none, CLASS, w!("Notes"), style, CW_USEDEFAULT, 0, 10, 10, None, None, Some(me), None)?;
        let mut w = Window::new(h, book)?;
        let e = editor::create(h, EDITOR)?;
        w.editor = e;
        editor::set_dark(w.dark);
        editor::dress(e, w.dark, paper(w.dark));
        let _ = SetWindowSubclass(e, Some(editor_proc), EDITOR, 0);
        WINDOW.with(|c| *c.borrow_mut() = Some(w));
        Ok(h)
    }
}

pub fn main(quiet: bool) -> Result<()> {
    unsafe {
        if let Ok(h) = FindWindowW(CLASS, None) {
            if !quiet {
                chrome::come_forward(h);
            }
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let book = match Book::open(notebook::home()) {
            Ok(b) => b,
            Err(e) => {
                let t = format!("Your notes in “{}” can’t be opened.\n\n{e}", notebook::home().display());
                MessageBoxW(None, &HSTRING::from(t), w!("Notes"), MB_OK | MB_ICONWARNING);
                return Ok(());
            }
        };
        let h = create(book)?;
        chrome::dress(h);
        chrome::centre(h, SIZE.0, SIZE.1, 0.0);
        with(Window::resize);
        open_first(h, None);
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
    use crate::notebook::tests::folder;
    use std::time::{Duration, SystemTime};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PrintWindow(h: HWND, dc: HDC, flags: u32) -> BOOL;
    }

    /// Lets the messages through that were posted.
    fn settle() {
        let mut m = MSG::default();
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }

    fn start(name: &str) -> (HWND, HWND, std::path::PathBuf) {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let root = folder(name);
        let h = create(Book::open(root.clone()).unwrap()).unwrap();
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        let _ = unsafe { SetWindowPos(h, None, -4000, -4000, 1560, 990, flags) };
        with(|w| {
            w.scale = 1.5;
            w.dress();
            w.resize();
        });
        open_first(h, None);
        (h, with(|w| w.editor).unwrap(), root)
    }

    fn write(h: HWND, e: HWND, text: &str) {
        for (i, l) in text.split('\n').enumerate() {
            if i > 0 && !editor::enter(e) {
                let br = HSTRING::from("\r");
                unsafe { SendMessageW(e, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(br.as_ptr() as isize))) };
            }
            let l = HSTRING::from(l);
            unsafe { SendMessageW(e, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(l.as_ptr() as isize))) };
        }
        settle();
        let _ = h;
    }

    fn end(h: HWND, root: std::path::PathBuf) {
        let _ = unsafe { DestroyWindow(h) };
        settle();
        drop(WINDOW.with(|w| w.take()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_note_is_written_found_moved_and_deleted() {
        let (h, e, root) = start("window");
        let shown = || with(|w| w.ids().len()).unwrap();
        assert_eq!((shown(), with(|w| w.open.clone())), (0, Some(None)));
        command(h, Cmd::New, None);
        command(h, Cmd::New, None);
        // Twice, and still only one empty note.
        assert_eq!(shown(), 1);
        write(h, e, "Shopping\nMilk and eggs");
        let first = with(|w| w.open.clone()).unwrap().unwrap();
        command(h, Cmd::New, None);
        write(h, e, "Ideas");
        let again = |n: usize| {
            let b = Book::open(root.clone()).unwrap();
            assert_eq!(b.notes.len(), n);
            b
        };
        // Going to another note saved the first one.
        assert_eq!(again(1).get(&first).unwrap().snippet(), "Milk and eggs");
        assert!(save(h));
        again(2);

        with(|w| {
            w.query = "EGGS".into();
            w.refresh();
        });
        assert_eq!(with(|w| w.ids().join(" ")).unwrap(), first);
        clear_search(h);
        assert_eq!(shown(), 2);

        command(h, Cmd::NewFolder, None);
        end_rename(h, true);
        assert_eq!((shown(), with(|w| w.place.clone())), (0, Some(Place::Folder("New Folder".into()))));
        go(h, Place::All);
        command(h, Cmd::Move(1), Some(first.clone()));
        go(h, Place::Folder("New Folder".into()));
        assert_eq!(with(|w| w.open.clone()), Some(Some(first.clone())));
        assert_eq!(again(2).get(&first).unwrap().folder, "New Folder");

        command(h, Cmd::Delete, None);
        assert_eq!((shown(), with(|w| w.open.clone())), (0, Some(None)));
        go(h, Place::Gone);
        // Can be read but not changed.
        let locked = unsafe { GetWindowLongPtrW(e, GWL_STYLE) } as u32 & ES_READONLY as u32 != 0;
        assert!(locked && shown() == 1);
        command(h, Cmd::Check, None);
        assert_eq!(editor::part(e, 0, 8), "Shopping");
        command(h, Cmd::Recover, None);
        assert_eq!(again(2).get(&first).unwrap().folder, "New Folder");
        end(h, root);
    }

    #[test]
    fn what_cannot_be_saved_stays_in_the_window() {
        let (h, e, root) = start("trouble");
        command(h, Cmd::New, None);
        write(h, e, "Precious");
        // The folder is replaced by a file, so no note can be written there.
        std::fs::remove_dir_all(root.join(FIRST)).unwrap();
        std::fs::write(root.join(FIRST), "").unwrap();
        assert!(!save(h));
        assert!(with(|w| w.dirty && w.trouble.is_some()).unwrap());
        let id = with(|w| w.open.clone()).unwrap();
        command(h, Cmd::New, None);
        assert_eq!(with(|w| w.open.clone()).unwrap(), id);
        assert_eq!(editor::part(e, 0, 8), "Precious");
        std::fs::remove_file(root.join(FIRST)).unwrap();
        assert!(save(h) && with(|w| w.trouble.is_none()).unwrap());
        end(h, root);
    }

    #[test]
    fn only_web_links_open() {
        assert_eq!(safe_link("www.apple.com").as_deref(), Some("https://www.apple.com"));
        assert_eq!(safe_link("https://a.b/c").as_deref(), Some("https://a.b/c"));
        for bad in ["file:///c:/x.exe", "\\\\server\\x", "calc.exe", "ms-settings:"] {
            assert_eq!(safe_link(bad), None);
        }
    }

    /// Draws the window to NOTES_PREVIEW-<n>.raw: `cargo test notes_preview -- --ignored`
    #[test]
    #[ignore = "writes pictures for a person to look at"]
    fn notes_preview() {
        let to = std::env::var("NOTES_PREVIEW").unwrap();
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let (h, e, root) = start("preview");
        let add = |text: &str, days: u64| {
            command(h, Cmd::New, None);
            write(h, e, text);
            save(h);
            let p = with(|w| w.book.path(w.book.get(w.open.as_ref().unwrap()).unwrap())).unwrap();
            let t = SystemTime::now() - Duration::from_secs(86_400 * days);
            std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
        };
        add("Flight to Oran\nBoarding at 6:40, gate B12", 400);
        add("Book list\nThe Stranger, Nedjma", 60);
        add("Gym plan\nMonday: legs. Wednesday: back", 12);
        add("Wi-Fi at the office\nAsk Karim for the new password", 4);
        add("مرحبا\nملاحظة قصيرة", 1);
        add("Meeting with the design team\nMove the Dock, then look at https://www.apple.com", 0);
        command(h, Cmd::New, None);
        write(h, e, "Weekend trip\nLeaving on Friday after work. Things to pack:");
        editor::enter(e);
        write(h, e, "\n");
        editor::toggle_checks(e);
        write(h, e, "Passport\nCharger and the long cable, which is in the second drawer of the desk next to the window\nCamera\nBook");
        with(|w| w.refresh());
        let t = editor::part(e, 0, 9999);
        let at = t.encode_utf16().take_while(|u| *u != notebook::OPEN as u16).count() as i32;
        editor::check_for_preview(e, at);
        editor::select(e, 9999, 9999);
        write(h, e, "\n\n");
        editor::insert_table(e);
        write(h, e, "Hotel");
        println!("window {:?}", with(|w| (w.size, w.scale)));
        save(h);
        let first = with(|w| w.open.clone()).unwrap();
        let mut b = Book::open(root.clone()).unwrap();
        let gym = b.notes.iter().find(|n| n.title() == "Gym plan").unwrap().id.clone();
        b.pin(&gym).unwrap();
        let f = b.add_folder().unwrap();
        b.rename_folder(&f, "Recipes").unwrap();
        for (n, dark) in [true, false].into_iter().enumerate() {
            with(|w| {
                w.book = Book::open(root.clone()).unwrap();
                w.dark = dark;
                w.active = true;
                w.dress();
                w.refresh();
            });
            editor::set_dark(dark);
            editor::dress(e, dark, paper(dark));
            editor::tint_all(e, dark);
            open(h, first.clone());
            unsafe {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                with(|w| w.active = true);
                settle();
                let s = Surface::new(1560, 990).unwrap();
                let _ = RedrawWindow(Some(h), None, None, RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN | RDW_ERASE);
                std::thread::sleep(Duration::from_millis(150));
                assert!(PrintWindow(h, s.dc, 2).as_bool());
                let _ = GdiFlush();
                let mut raw = format!("{} {}\n", s.w, s.h).into_bytes();
                raw.extend(s.pixels().iter().flat_map(|p| (p | 0xff00_0000).to_le_bytes()));
                std::fs::write(format!("{to}-{n}.raw"), raw).unwrap();
            }
        }
        end(h, root);
    }
}
