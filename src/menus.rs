//! The contents of every menu.

use crate::sys::{ALT, Action, Battery, CTRL, SHIFT, Target};

#[derive(Clone, Debug)]
pub enum Item {
    Sep,
    /// Bold, not selectable.
    Head(String),
    /// Grey, not selectable.
    Note(String),
    Cmd { label: String, keys: &'static str, act: Action, on: bool },
}

impl Item {
    pub fn selectable(&self) -> bool {
        matches!(self, Item::Cmd { on: true, .. })
    }
}

fn cmd(label: impl Into<String>, keys: &'static str, act: Action) -> Item {
    Item::Cmd { label: label.into(), keys, act, on: true }
}

fn when(on: bool, item: Item) -> Item {
    match item {
        Item::Cmd { label, keys, act, .. } => Item::Cmd { label, keys, act, on },
        other => other,
    }
}


const F1: u16 = 0x70;
const F11: u16 = 0x7a;
const LEFT: u16 = 0x25;
const UP: u16 = 0x26;
const RIGHT: u16 = 0x27;
const ENTER: u16 = 0x0d;
const PLUS: u16 = 0xbb;
const MINUS: u16 = 0xbd;

pub fn apple(user: &str) -> Vec<Item> {
    use Action::*;
    vec![
        cmd("About This PC", "", Open("ms-settings:about")),
        Item::Sep,
        cmd("System Settings…", "", Open("ms-settings:")),
        cmd("App Store…", "", Open("ms-windows-store:")),
        Item::Sep,
        cmd("Force Quit…", "", Open("taskmgr.exe")),
        Item::Sep,
        cmd("Sleep", "", Sleep),
        cmd("Restart…", "", Restart),
        cmd("Shut Down…", "", ShutDown),
        Item::Sep,
        cmd("Lock Screen", "", Lock),
        cmd(format!("Log Out {user}…"), "", LogOut),
    ]
}

/// Titles after the app name, with their menus.
pub fn titles(t: &Target) -> &'static [&'static str] {
    if t.finder {
        &["File", "Edit", "View", "Go", "Window", "Help"]
    } else {
        &["File", "Edit", "View", "Window", "Help"]
    }
}

pub fn app(t: &Target) -> Vec<Item> {
    use Action::*;
    let mut m = Vec::new();
    if t.finder {
        m.push(cmd("Settings…", "", Open("ms-settings:personalization")));
        m.push(cmd("Empty Recycle Bin…", "", Open("shell:RecycleBinFolder")));
        m.push(Item::Sep);
    }
    m.push(when(t.pid != 0, cmd(format!("Hide {}", t.name), "", Hide)));
    m.push(cmd("Hide Others", "", HideOthers));
    if !t.finder {
        m.push(Item::Sep);
        m.push(when(t.pid != 0, cmd(format!("Quit {}", t.name), "", QuitApp)));
    }
    m
}

pub fn named(title: &str, t: &Target) -> Vec<Item> {
    use Action::*;
    let win = t.hwnd != 0;
    let items = match title {
        "File" if t.finder => vec![
            cmd("New Finder Window", "", Open("explorer.exe")),
            when(win, cmd("New Folder", "⌃⇧N", Keys(&[CTRL, SHIFT, b'N' as u16]))),
            Item::Sep,
            when(win, cmd("Get Info", "⌥↩", Keys(&[ALT, ENTER]))),
            Item::Sep,
            when(win, cmd("Close Window", "⌃W", Keys(&[CTRL, b'W' as u16]))),
        ],
        "File" => vec![
            cmd("New", "⌃N", Keys(&[CTRL, b'N' as u16])),
            cmd("Open…", "⌃O", Keys(&[CTRL, b'O' as u16])),
            Item::Sep,
            cmd("Close", "⌃W", Keys(&[CTRL, b'W' as u16])),
            cmd("Save", "⌃S", Keys(&[CTRL, b'S' as u16])),
            cmd("Save As…", "⌃⇧S", Keys(&[CTRL, SHIFT, b'S' as u16])),
            Item::Sep,
            cmd("Print…", "⌃P", Keys(&[CTRL, b'P' as u16])),
        ],
        "Edit" => vec![
            when(!t.finder, cmd("Undo", "⌃Z", Keys(&[CTRL, b'Z' as u16]))),
            when(!t.finder, cmd("Redo", "⌃Y", Keys(&[CTRL, b'Y' as u16]))),
            Item::Sep,
            cmd("Cut", "⌃X", Keys(&[CTRL, b'X' as u16])),
            cmd("Copy", "⌃C", Keys(&[CTRL, b'C' as u16])),
            cmd("Paste", "⌃V", Keys(&[CTRL, b'V' as u16])),
            cmd("Select All", "⌃A", Keys(&[CTRL, b'A' as u16])),
            Item::Sep,
            cmd("Find…", "⌃F", Keys(&[CTRL, b'F' as u16])),
        ],
        "View" if t.finder => vec![
            when(win, cmd("as Icons", "⌃⇧2", Keys(&[CTRL, SHIFT, b'2' as u16]))),
            when(win, cmd("as List", "⌃⇧6", Keys(&[CTRL, SHIFT, b'6' as u16]))),
            Item::Sep,
            when(win, cmd("Enter Full Screen", "F11", Keys(&[F11]))),
        ],
        "View" => vec![
            cmd("Actual Size", "⌃0", Keys(&[CTRL, b'0' as u16])),
            cmd("Zoom In", "⌃+", Keys(&[CTRL, PLUS])),
            cmd("Zoom Out", "⌃−", Keys(&[CTRL, MINUS])),
            Item::Sep,
            cmd("Enter Full Screen", "F11", Keys(&[F11])),
        ],
        "Go" => vec![
            when(win, cmd("Back", "⌥←", Keys(&[ALT, LEFT]))),
            when(win, cmd("Forward", "⌥→", Keys(&[ALT, RIGHT]))),
            when(win, cmd("Enclosing Folder", "⌥↑", Keys(&[ALT, UP]))),
            Item::Sep,
            cmd("Documents", "", Open("shell:Personal")),
            cmd("Desktop", "", Open("shell:Desktop")),
            cmd("Downloads", "", Open("shell:Downloads")),
            cmd("Home", "", Open("shell:Profile")),
            cmd("Computer", "", Open("shell:MyComputerFolder")),
            cmd("Network", "", Open("shell:NetworkPlacesFolder")),
            cmd("Applications", "", Open("shell:AppsFolder")),
        ],
        "Window" => vec![cmd("Minimize", "", Minimize), cmd("Zoom", "", Zoom)],
        "Help" => vec![cmd(format!("{} Help", t.name), "F1", Keys(&[F1]))],
        _ => Vec::new(),
    };
    // Without a window there is nothing to send keys to.
    items
        .into_iter()
        .map(|i| match i {
            Item::Cmd { act: Keys(_) | Minimize | Zoom, .. } if !win => when(false, i),
            _ => i,
        })
        .collect()
}

pub fn battery(b: &Battery) -> Vec<Item> {
    let source = match (b.plugged, b.charging) {
        (true, true) => "Power Source: Power Adapter (charging)",
        (true, false) => "Power Source: Power Adapter",
        _ => "Power Source: Battery",
    };
    vec![
        Item::Head(format!("Battery  {}%", b.percent)),
        Item::Note(source.into()),
        Item::Sep,
        cmd("Battery Settings…", "", Action::Open("ms-settings:powersleep")),
    ]
}

const QUIT: &str = "Quit Menu Bar and Dock";

pub fn dock_app(windows: &[isize], finder: bool) -> Vec<Item> {
    let mut m: Vec<Item> =
        windows.iter().take(12).map(|w| cmd(crate::sys::window_title(*w), "", Action::Show(*w))).collect();
    m.push(Item::Sep);
    m.push(cmd("Hide", "", Action::HideAppOf(windows[0])));
    if !finder {
        m.push(cmd("Quit", "", Action::QuitAppOf(windows[0])));
    }
    m
}

pub fn trash() -> Vec<Item> {
    vec![
        cmd("Open", "", Action::Open(crate::sys::TRASH)),
        Item::Sep,
        cmd("Empty Trash…", "", Action::EmptyTrash),
    ]
}

/// Right-click menu of the Dock itself.
pub fn dock(taskbar_hidden: bool, finder: bool) -> Vec<Item> {
    let folders = if finder { "Open Folders in File Explorer" } else { "Open Folders in Finder" };
    let label = if taskbar_hidden { "Show Windows Taskbar" } else { "Hide Windows Taskbar" };
    vec![
        cmd(label, "", Action::Taskbar(!taskbar_hidden)),
        cmd(folders, "", Action::Finder(!finder)),
        Item::Sep,
        cmd(QUIT, "", Action::QuitBar),
    ]
}

/// Right-click menu of the bar itself; the Mac has no counterpart.
pub fn bar() -> Vec<Item> {
    vec![cmd(QUIT, "", Action::QuitBar)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_title_has_a_menu() {
        for t in [Target::finder(), Target { hwnd: 1, pid: 1, name: "X".into(), finder: false }] {
            for title in titles(&t) {
                assert!(!named(title, &t).is_empty(), "{title}");
            }
        }
    }

    #[test]
    fn nothing_is_sent_without_a_window() {
        for title in titles(&Target::finder()) {
            for i in named(title, &Target::finder()) {
                if let Item::Cmd { act: Action::Keys(_), on, .. } = i {
                    assert!(!on);
                }
            }
        }
    }
}
