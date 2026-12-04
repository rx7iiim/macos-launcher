//! The panels under the bar's Wi‑Fi, Control Center and clock buttons.

use crate::controls::{Order, STATE, State, send};
use crate::gfx::*;
use crate::notify::{self, Note};
use crate::sys::{self, Action};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CYSCREEN};
use windows::core::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Wifi,
    Control,
    Clock,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum El {
    Head(&'static str),
    Rule,
    WifiSwitch,
    Net(usize),
    Link(&'static str, Action),
    Radio { wifi: bool },
    Tile(char, &'static str, Action),
    Small(char, Action),
    Song,
    Previous,
    Play,
    Next,
    Brightness,
    Volume,
    Round(char, Action),
    Face,
    Day,
    Month,
    Back,
    Forward,
    /// A past notification, and the button that takes it away.
    Past(u32),
    Drop(u32),
    ClearAll,
}

use El::*;

const PAD: f32 = 12.0;
const GAP: f32 = 10.0;
const NOTE_H: f32 = 70.0;
const BLUE: Color = rgba(0.0, 0.478, 1.0, 1.0);
const RED: Color = rgba(1.0, 0.27, 0.23, 1.0);
const WHITE: Color = rgba(1.0, 1.0, 1.0, 1.0);

pub struct Ui {
    pub kind: Kind,
    hover: Option<El>,
    down: Option<El>,
    /// Months away from this one.
    month: i32,
}

fn now() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

fn days_in(year: i32, month: i32) -> i32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 0 is Sunday.
fn weekday(year: i32, month: i32, day: i32) -> i32 {
    let y = if month < 3 { year - 1 } else { year };
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4][month as usize - 1];
    (y + y / 4 - y / 100 + y / 400 + t + day).rem_euclid(7)
}

/// The day the user's weeks start with; 0 is Sunday.
fn first_day() -> i32 {
    let mut b = [0u16; 4];
    // Windows counts from Monday.
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(&mut b)) };
    if n > 0 { (b[0] as i32 - 48 + 1).rem_euclid(7) } else { 0 }
}

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

impl Ui {
    pub fn new(kind: Kind) -> Self {
        Self { kind, hover: None, down: None, month: 0 }
    }

    /// Year and month of the calendar shown.
    fn shown(&self) -> (i32, i32) {
        let t = now();
        let m = t.wYear as i32 * 12 + t.wMonth as i32 - 1 + self.month;
        (m.div_euclid(12), m.rem_euclid(12) + 1)
    }

    fn weeks(&self) -> i32 {
        let (y, m) = self.shown();
        ((weekday(y, m, 1) - first_day()).rem_euclid(7) + days_in(y, m) + 6) / 7
    }

    fn width(&self) -> f32 {
        match self.kind {
            Kind::Wifi => 300.0,
            Kind::Control => 320.0,
            Kind::Clock => 340.0,
        }
    }

    pub fn size(&self) -> (f32, f32) {
        let s = STATE.lock().unwrap();
        (self.width(), self.parts(&s, &notify::past()).1)
    }

    /// Everything in the panel with its place, and the panel's height.
    fn parts(&self, s: &State, past: &[Note]) -> (Vec<(Rect, El)>, f32) {
        let mut v = Vec::new();
        let w = self.width();
        let half = (w - 2.0 * PAD - GAP) / 2.0;
        let right = PAD + half + GAP;
        let full = w - 2.0 * PAD;
        match self.kind {
            Kind::Wifi => {
                v.push((Rect::new(w - PAD - 44.0, 13.0, 40.0, 24.0), WifiSwitch));
                let mut y = 46.0;
                let mut row = |h: f32, e| {
                    v.push((Rect::new(6.0, y, w - 12.0, h), e));
                    y += h;
                };
                row(9.0, Rule);
                if s.wifi == Some(true) {
                    let mine = |n: &usize| s.nets[*n].known || s.nets[*n].joined;
                    let (known, others): (Vec<_>, Vec<_>) = (0..s.nets.len()).partition(mine);
                    for (title, nets) in [("Known Networks", known), ("Other Networks", others)] {
                        if !nets.is_empty() {
                            row(24.0, Head(title));
                            nets.into_iter().take(7).for_each(|n| row(34.0, Net(n)));
                        }
                    }
                    if !s.nets.is_empty() {
                        row(9.0, Rule);
                    }
                }
                row(28.0, Link("Other Networks…", Action::Open("ms-availablenetworks:")));
                row(28.0, Link("Wi‑Fi Settings…", Action::Open("ms-settings:network-wifi")));
                (v, y + 7.0)
            }
            Kind::Control => {
                let t = 58.0;
                v.push((Rect::new(PAD, PAD, half, t), Radio { wifi: true }));
                v.push((Rect::new(PAD, PAD + t + GAP, half, t), Radio { wifi: false }));
                let song = Rect::new(right, PAD, half, 2.0 * t + GAP);
                v.push((song, Song));
                let y = song.y + song.h - 40.0;
                for (i, e) in [Previous, Play, Next].into_iter().enumerate() {
                    v.push((Rect::new(song.x + song.w / 2.0 - 54.0 + 36.0 * i as f32, y, 36.0, 32.0), e));
                }
                let mut y = song.y + song.h + GAP;
                v.push((Rect::new(PAD, y, half, t), Tile('\u{E708}', "Focus", Action::Open("ms-settings:quiethours"))));
                let small = (half - GAP) / 2.0;
                v.push((Rect::new(right, y, small, t), Small('\u{EBC6}', Action::Keys(&[sys::WIN, b'K' as u16]))));
                let share = Action::Open("ms-settings:crossdevice");
                v.push((Rect::new(right + small + GAP, y, small, t), Small('\u{E72D}', share)));
                y += t + GAP;
                for (e, there) in [(Brightness, s.brightness.is_some()), (Volume, s.volume.is_some())] {
                    if there {
                        v.push((Rect::new(PAD, y, full, 64.0), e));
                        y += 64.0 + GAP;
                    }
                }
                let buttons = [
                    ('\u{E722}', Action::Open("ms-screenclip:")),
                    ('\u{E8EF}', Action::Open("calc.exe")),
                    ('\u{E713}', Action::Open("ms-settings:")),
                    ('\u{E72E}', Action::Lock),
                ];
                let step = (full - 52.0) / 3.0;
                for (i, (c, a)) in buttons.into_iter().enumerate() {
                    v.push((Rect::new(PAD + step * i as f32, y, 52.0, 52.0), Round(c, a)));
                }
                (v, y + 52.0 + PAD)
            }
            Kind::Clock => {
                let h = 68.0 + self.weeks() as f32 * 30.0;
                let screen = unsafe { GetSystemMetrics(SM_CYSCREEN) as f32 * 96.0 / GetDpiForSystem().max(96) as f32 };
                let free = screen - 90.0 - (PAD + half + GAP + h + GAP + 34.0 + PAD + 30.0);
                let fit = ((free / (NOTE_H + 8.0)) as usize).min(4);
                let mut y = PAD;
                let shown: Vec<u32> = past.iter().filter_map(|n| n.id).take(fit).collect();
                if !shown.is_empty() {
                    v.push((Rect::new(PAD, y - 4.0, full - 80.0, 26.0), Head("Notification Center")));
                    v.push((Rect::new(w - PAD - 72.0, y - 2.0, 72.0, 22.0), ClearAll));
                    y += 26.0;
                    for id in &shown {
                        v.push((Rect::new(PAD, y, full, NOTE_H), Past(*id)));
                        v.push((Rect::new(PAD - 7.0, y - 7.0, 21.0, 21.0), Drop(*id)));
                        y += NOTE_H + 8.0;
                    }
                    y += GAP - 8.0;
                }
                v.push((Rect::new(PAD, y, half, half), Face));
                v.push((Rect::new(right, y, half, half), Day));
                let y = y + half + GAP;
                v.push((Rect::new(PAD, y, full, h), Month));
                v.push((Rect::new(PAD + full - 68.0, y + 8.0, 28.0, 28.0), Back));
                v.push((Rect::new(PAD + full - 38.0, y + 8.0, 28.0, 28.0), Forward));
                let y = y + h + GAP;
                if past.len() <= shown.len() && notify::wanted() {
                    return (v, y - GAP + PAD);
                }
                let open = Action::Keys(&[sys::WIN, b'N' as u16]);
                v.push((Rect::new(PAD, y, full, 34.0), Link("Show All Notifications", open)));
                (v, y + 34.0 + PAD)
            }
        }
    }

    fn at(&self, x: f32, y: f32) -> Option<(Rect, El)> {
        let s = STATE.lock().unwrap();
        // What lies on top comes last.
        self.parts(&s, &notify::past()).0.into_iter().rev().find(|(r, e)| {
            r.contains(x, y) && !matches!(e, Head(_) | Rule | Song | Face | Day | Month)
        })
    }

    fn slide(&self, x: f32, order: impl Fn(f32) -> Order, set: impl Fn(&mut State, f32)) {
        let k = ((x - PAD - 23.0) / (self.width() - 2.0 * PAD - 46.0)).clamp(0.0, 1.0);
        set(&mut STATE.lock().unwrap(), k);
        send(order(k));
    }

    fn drag(&self, x: f32) {
        match self.down {
            Some(Volume) => self.slide(x, Order::Volume, |s, k| (s.volume, s.muted) = (Some(k), k <= 0.0)),
            Some(Brightness) => self.slide(x, Order::Brightness, |s, k| s.brightness = Some(k.max(0.03))),
            _ => {}
        }
    }

    /// Returns whether the panel looks different now.
    pub fn hover(&mut self, x: f32, y: f32) -> bool {
        if matches!(self.down, Some(Volume | Brightness)) {
            self.drag(x);
            return true;
        }
        let now = self.at(x, y).map(|p| p.1);
        std::mem::replace(&mut self.hover, now) != now
    }

    pub fn press(&mut self, x: f32, y: f32) {
        self.down = self.at(x, y).map(|p| p.1);
        // The speaker itself only turns the sound off and on.
        if self.down == Some(Volume) && x < PAD + 34.0 {
            self.down = None;
            let mut s = STATE.lock().unwrap();
            s.muted = !s.muted;
            send(Order::Mute(s.muted));
            return;
        }
        self.drag(x);
    }

    pub fn release(&mut self, x: f32, y: f32) -> Option<Action> {
        let e = self.down.take().filter(|d| self.at(x, y).is_some_and(|p| p.1 == *d))?;
        let mut s = STATE.lock().unwrap();
        match e {
            WifiSwitch | Radio { wifi: true } => {
                let on = !s.wifi?;
                s.wifi = Some(on);
                send(Order::Wifi(on));
            }
            Radio { wifi: false } => {
                let on = !s.bluetooth?;
                s.bluetooth = Some(on);
                send(Order::Bluetooth(on));
            }
            Net(n) => {
                let n = s.nets.get(n)?;
                if n.known && !n.joined {
                    send(Order::Join(n.name.clone()));
                } else if !n.joined {
                    // Windows asks for the password.
                    return Some(Action::Open("ms-availablenetworks:"));
                }
            }
            Play => {
                if let Some(song) = &mut s.song {
                    song.playing = !song.playing;
                }
                send(Order::PlayPause);
            }
            Previous => send(Order::Previous),
            Next => send(Order::Next),
            Past(id) => return Some(Action::Notification(id)),
            Drop(id) => notify::remove(id),
            ClearAll => notify::remove_all(),
            Back => self.month -= 1,
            Forward => self.month += 1,
            Link(_, a) | Tile(_, _, a) | Small(_, a) | Round(_, a) => return Some(a),
            _ => {}
        }
        None
    }

    /// Paints the panel's contents with its corner at `(ox, oy)`.
    pub fn draw(&self, p: &Painter, ox: f32, oy: f32, dark: bool) -> Result<()> {
        let s = STATE.lock().unwrap().clone();
        let ink = if dark { rgba(1.0, 1.0, 1.0, 0.92) } else { rgba(0.0, 0.0, 0.0, 0.86) };
        let fade = |k: f32| Color { a: ink.a * k, ..ink };
        let card = if dark { rgba(1.0, 1.0, 1.0, 0.085) } else { rgba(1.0, 1.0, 1.0, 0.55) };
        let line = |t: &str, r: Rect, size, weight, c| -> Result<()> {
            p.put(&p.fit(t, r, size, weight, Align::Left, 1)?, c);
            Ok(())
        };
        // A round sign, blue when on.
        let sign = |c: char, x: f32, y: f32, on: bool| -> Result<()> {
            p.dot(x, y, 15.0, if on { BLUE } else { fade(0.16) });
            p.symbol(c, Rect::new(x - 15.0, y - 15.0, 30.0, 30.0), 14.0, if on { WHITE } else { ink })
        };
        if self.kind == Kind::Wifi {
            line("Wi‑Fi", Rect::new(ox + 18.0, oy + 9.0, 150.0, 32.0), 14.0, 700, ink)?;
        }
        let past = notify::past();
        for (r, e) in self.parts(&s, &past).0 {
            let r = Rect::new(r.x + ox, r.y + oy, r.w, r.h);
            let hot = self.hover == Some(e);
            let pressed = self.down == Some(e);
            let lift = |r: Rect, radius: f32| {
                p.fill(r, radius, card);
                p.stroke(Rect::new(r.x + 0.25, r.y + 0.25, r.w - 0.5, r.h - 0.5), radius, 0.5, fade(0.10));
                if hot || pressed {
                    p.fill(r, radius, fade(if pressed { 0.12 } else { 0.05 }));
                }
            };
            match e {
                Rule => p.fill(Rect::new(r.x + 12.0, r.y + r.h / 2.0 - 0.5, r.w - 24.0, 1.0), 0.0, fade(0.13)),
                Head(t) => line(t, Rect::new(r.x + 12.0, r.y, r.w - 24.0, r.h), 11.5, 600, fade(0.55))?,
                WifiSwitch => {
                    let on = s.wifi == Some(true);
                    p.fill(r, r.h / 2.0, if on { BLUE } else { fade(0.22) });
                    let x = if on { r.x + r.w - r.h / 2.0 } else { r.x + r.h / 2.0 };
                    p.dot(x, r.y + r.h / 2.0, r.h / 2.0 - 2.0, WHITE);
                }
                Net(n) => {
                    let Some(n) = s.nets.get(n) else { continue };
                    if hot {
                        p.fill(r, 7.0, fade(0.10));
                    }
                    let (x, y) = (r.x + 24.0, r.y + r.h / 2.0);
                    p.dot(x, y, 12.5, if n.joined { BLUE } else { fade(0.14) });
                    let c = ['\u{E872}', '\u{E873}', '\u{E874}', '\u{E701}'][n.bars.min(3) as usize];
                    let colour = if n.joined { WHITE } else { ink };
                    p.symbol(c, Rect::new(x - 12.0, y - 12.5, 24.0, 24.0), 12.5, colour)?;
                    line(&n.name, Rect::new(r.x + 46.0, r.y - 0.5, r.w - 80.0, r.h), 13.0, 400, ink)?;
                    if n.locked {
                        p.symbol('\u{E72E}', Rect::new(r.x + r.w - 30.0, r.y, 20.0, r.h), 11.0, fade(0.55))?;
                    }
                }
                Link(t, _) if self.kind == Kind::Wifi => {
                    if hot {
                        p.fill(r, 6.0, BLUE);
                    }
                    let c = if hot { WHITE } else { ink };
                    line(t, Rect::new(r.x + 12.0, r.y - 0.5, r.w - 24.0, r.h), 13.0, 400, c)?;
                }
                Link(t, _) => {
                    lift(r, 12.0);
                    p.put(&p.fit(t, r, 12.5, 600, Align::Center, 1)?, ink);
                }
                Radio { wifi } => {
                    lift(r, 16.0);
                    let on = if wifi { s.wifi } else { s.bluetooth };
                    let joined = s.nets.iter().find(|n| n.joined).map(|n| n.name.clone());
                    let (c, name) = if wifi { ('\u{E701}', "Wi‑Fi") } else { ('\u{E702}', "Bluetooth") };
                    let note = match on {
                        None => "Not Available".to_string(),
                        Some(false) => "Off".into(),
                        Some(true) if wifi => joined.unwrap_or_else(|| "On".into()),
                        Some(true) => "On".into(),
                    };
                    sign(c, r.x + 26.0, r.y + r.h / 2.0, on == Some(true))?;
                    let t = Rect::new(r.x + 48.0, r.y + 11.0, r.w - 54.0, 18.0);
                    line(name, t, 12.5, 600, ink)?;
                    line(&note, Rect { y: t.y + 17.0, ..t }, 11.0, 400, fade(0.6))?;
                }
                Tile(c, t, _) => {
                    lift(r, 16.0);
                    sign(c, r.x + 26.0, r.y + r.h / 2.0, false)?;
                    line(t, Rect::new(r.x + 48.0, r.y, r.w - 54.0, r.h), 12.5, 600, ink)?;
                }
                Small(c, _) => {
                    lift(r, 16.0);
                    p.symbol(c, r, 19.0, ink)?;
                }
                Round(c, _) => {
                    lift(r, r.w / 2.0);
                    p.symbol(c, r, 18.0, ink)?;
                }
                Song => {
                    lift(r, 16.0);
                    let t = Rect::new(r.x + 12.0, r.y + 14.0, r.w - 24.0, 20.0);
                    let (title, artist) = match &s.song {
                        Some(s) => (s.title.as_str(), s.artist.as_str()),
                        None => ("Not Playing", ""),
                    };
                    p.put(&p.fit(title, t, 13.0, 600, Align::Center, 1)?, fade(if s.song.is_some() { 1.0 } else { 0.55 }));
                    p.put(&p.fit(artist, Rect { y: t.y + 20.0, ..t }, 11.5, 400, Align::Center, 1)?, fade(0.6));
                }
                Previous | Play | Next => {
                    let playing = s.song.as_ref().is_some_and(|s| s.playing);
                    let c = match e {
                        Previous => '\u{F8AC}',
                        Next => '\u{F8AD}',
                        _ if playing => '\u{F8AE}',
                        _ => '\u{F5B0}',
                    };
                    if hot {
                        p.fill(r, 8.0, fade(0.10));
                    }
                    let k = if s.song.is_some() { 1.0 } else { 0.35 };
                    p.symbol(c, r, if e == Play { 20.0 } else { 15.0 }, fade(k))?;
                }
                Brightness | Volume => {
                    lift(r, 16.0);
                    let (name, value, c) = match e {
                        Brightness => ("Display", s.brightness.unwrap_or(0.0), '\u{E706}'),
                        _ if s.muted => ("Sound", 0.0, '\u{E74F}'),
                        _ => ("Sound", s.volume.unwrap_or(0.0), '\u{E767}'),
                    };
                    line(name, Rect::new(r.x + 12.0, r.y + 7.0, 200.0, 18.0), 12.5, 600, ink)?;
                    let t = Rect::new(r.x + 12.0, r.y + 31.0, r.w - 24.0, 22.0);
                    p.fill(t, 11.0, fade(0.13));
                    let x = t.x + 11.0 + (t.w - 22.0) * value;
                    p.fill(Rect::new(t.x, t.y, x + 11.0 - t.x, t.h), 11.0, WHITE);
                    p.dot(x, t.y + 11.5, 11.0, rgba(0.0, 0.0, 0.0, 0.18));
                    p.dot(x, t.y + 11.0, 10.6, WHITE);
                    let grey = rgba(0.35, 0.35, 0.37, 1.0);
                    p.symbol(c, Rect::new(t.x + 1.0, t.y, 22.0, 22.0), 13.0, grey)?;
                }
                Face => {
                    lift(r, 20.0);
                    face(p, r.x + r.w / 2.0, r.y + r.h / 2.0, r.w / 2.0 - 10.0)?;
                }
                Day => {
                    lift(r, 20.0);
                    let t = now();
                    let x = Rect::new(r.x + 16.0, r.y + 14.0, r.w - 28.0, 18.0);
                    line(&DAYS[t.wDayOfWeek as usize % 7].to_uppercase(), x, 12.0, 700, RED)?;
                    line(&t.wDay.to_string(), Rect { y: x.y + 16.0, h: 62.0, ..x }, 50.0, 300, ink)?;
                    let when = format!("{} {}", MONTHS[(t.wMonth as usize - 1) % 12], t.wYear);
                    line(&when, Rect { y: r.y + r.h - 48.0, ..x }, 13.0, 600, ink)?;
                    line(&sys::clock_time(), Rect { y: r.y + r.h - 30.0, ..x }, 13.0, 400, fade(0.6))?;
                }
                Month => {
                    lift(r, 20.0);
                    let (y, m) = self.shown();
                    let name = if y == now().wYear as i32 {
                        MONTHS[m as usize - 1].to_string()
                    } else {
                        format!("{} {y}", MONTHS[m as usize - 1])
                    };
                    line(&name, Rect::new(r.x + 16.0, r.y + 10.0, 200.0, 24.0), 14.0, 700, RED)?;
                    let (start, w) = (first_day(), (r.w - 20.0) / 7.0);
                    let skip = (weekday(y, m, 1) - start).rem_euclid(7);
                    for d in 0..7 {
                        let c = Rect::new(r.x + 10.0 + w * d as f32, r.y + 38.0, w, 20.0);
                        let name = &DAYS[((start + d) % 7) as usize][..1];
                        p.put(&p.fit(name, c, 11.0, 600, Align::Center, 1)?, fade(0.5));
                    }
                    let t = now();
                    for d in 1..=days_in(y, m) {
                        let n = skip + d - 1;
                        let (col, row) = ((n % 7) as f32, (n / 7) as f32);
                        let c = Rect::new(r.x + 10.0 + w * col, r.y + 60.0 + 30.0 * row, w, 28.0);
                        let today = self.month == 0 && d == t.wDay as i32;
                        if today {
                            p.dot(c.x + w / 2.0, c.y + 14.0, 14.0, RED);
                        }
                        let rest = matches!((start + n) % 7, 0 | 6);
                        let k = if today { WHITE } else { fade(if rest { 0.5 } else { 1.0 }) };
                        let weight = if today { 700 } else { 400 };
                        p.put(&p.fit(&d.to_string(), c, 13.0, weight, Align::Center, 1)?, k);
                    }
                }
                Past(id) => {
                    lift(r, 16.0);
                    let Some(n) = past.iter().find(|n| n.id == Some(id)) else { continue };
                    n.draw(p, r, 2, dark)?;
                }
                Drop(id) if hot || self.hover == Some(Past(id)) => notify::draw_close(p, r, hot, dark),
                Drop(_) => {}
                ClearAll => {
                    p.fill(r, 11.0, fade(if hot { 0.20 } else { 0.10 }));
                    p.put(&p.fit("Clear All", r, 11.5, 500, Align::Center, 1)?, fade(0.8));
                }
                Back | Forward => {
                    if hot {
                        p.fill(r, 8.0, fade(0.10));
                    }
                    p.symbol(if e == Back { '\u{E76B}' } else { '\u{E76C}' }, r, 11.0, fade(0.7))?;
                }
            }
        }
        Ok(())
    }
}

/// The white clock face with black hands and an orange second hand.
fn face(p: &Painter, x: f32, y: f32, radius: f32) -> Result<()> {
    let t = now();
    p.dot(x, y, radius, rgba(0.97, 0.97, 0.98, 1.0));
    let black = rgba(0.08, 0.08, 0.09, 1.0);
    let on = |turn: f32, d: f32| {
        let a = turn * std::f32::consts::TAU;
        v(x + a.sin() * d, y - a.cos() * d)
    };
    for n in 1..=12 {
        let c = on(n as f32 / 12.0, radius * 0.80);
        let r = Rect::new(c.x - 12.0, c.y - 10.0, 24.0, 20.0);
        p.put(&p.fit(&n.to_string(), r, radius * 0.185, 600, Align::Center, 1)?, black);
    }
    let (h, m, s) = (t.wHour as f32, t.wMinute as f32, t.wSecond as f32);
    let hands = [((h + m / 60.0) / 12.0, 0.48, 4.2, black), ((m + s / 60.0) / 60.0, 0.76, 3.0, black)];
    for (turn, long, wide, c) in hands {
        p.line(v(x, y), on(turn, radius * long), wide, c);
    }
    let orange = rgba(1.0, 0.58, 0.0, 1.0);
    p.line(on(s / 60.0 + 0.5, radius * 0.15), on(s / 60.0, radius * 0.82), 1.2, orange);
    p.dot(x, y, 3.2, orange);
    p.dot(x, y, 1.2, WHITE);
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::controls::{Net as Network, Song as Tune};

    #[test]
    fn dates_fall_on_the_right_weekday() {
        assert_eq!(weekday(2026, 12, 29), 2);
        assert_eq!(weekday(2000, 2, 29), 2);
        assert_eq!(weekday(2027, 1, 1), 5);
        assert_eq!((days_in(2024, 2), days_in(2100, 2), days_in(2026, 12)), (29, 28, 31));
    }

    #[test]
    fn parts_stay_inside_their_panel() {
        let s = sample();
        for kind in [Kind::Wifi, Kind::Control, Kind::Clock] {
            for month in 0..12 {
                let ui = Ui { month, ..Ui::new(kind) };
                let notes = [1, 2, 3, 4, 5].map(|n| notify::tests::sample(n, "x", "t", "b"));
                let (parts, h) = ui.parts(&s, &notes[..month as usize % 6]);
                assert!(parts.iter().all(|(r, _)| r.x >= 0.0 && r.x + r.w <= ui.width() && r.y + r.h <= h), "{kind:?}");
            }
        }
    }

    fn sample() -> State {
        let net = |name: &str, bars, known, joined| Network { name: name.into(), bars, locked: true, known, joined };
        State {
            wifi: Some(true),
            bluetooth: Some(false),
            nets: vec![net("Home", 3, true, true), net("Office", 2, true, false), net("Café", 1, false, false)],
            volume: Some(0.6),
            muted: false,
            brightness: Some(0.2),
            song: Some(Tune { title: "A Song".into(), artist: "An Artist".into(), playing: true }),
        }
    }

    /// Draws the three panels side by side to PANELS_PREVIEW: `cargo test panels_preview -- --ignored`
    #[test]
    #[ignore = "writes a picture for a person to look at"]
    fn panels_preview() {
        *STATE.lock().unwrap() = sample();
        notify::tests::fill();
        let gfx = Gfx::new().unwrap();
        let s = Surface::new(1560, 1260).unwrap();
        gfx.paint(&s, 1.5, &[], |p| {
            p.fill(Rect::new(0.0, 0.0, 1040.0, 840.0), 0.0, rgba(0.30, 0.36, 0.45, 1.0));
            let mut x = 20.0;
            for kind in [Kind::Wifi, Kind::Control, Kind::Clock] {
                let ui = Ui::new(kind);
                let (w, h) = ui.size();
                p.fill(Rect::new(x, 10.0, w, h), 18.0, rgba(0.17, 0.18, 0.20, 1.0));
                ui.draw(p, x, 10.0, true)?;
                x += w + 20.0;
            }
            Ok(())
        })
        .unwrap();
        let mut raw = format!("{} {}\n", s.w, s.h).into_bytes();
        raw.extend(s.pixels().iter().flat_map(|p| p.to_le_bytes()));
        std::fs::write(std::env::var("PANELS_PREVIEW").unwrap(), raw).unwrap();
    }
}
