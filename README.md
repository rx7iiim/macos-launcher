# Menu Bar and Dock

A macOS-style menu bar, Dock and window buttons for Windows 11, written in Rust with Win32 and Direct2D.

- Apple menu, the active app's name, and File / Edit / View / Window / Help menus. The Finder and the desktop have a Go menu.
- Battery, Wi-Fi, search, Control Center and clock on the right, each with its own panel (see below).
- The bar shows a blurred strip of your wallpaper and picks white or black text to suit it. Menus follow the Windows light or dark app mode.
- It reserves its space at the top of the main screen, so maximized windows start below it, and it steps behind full-screen apps.

Right-click the bar and choose **Quit Menu Bar and Dock** to close both.

## Panels

- **Wi-Fi**: the switch and the networks nearby. A network that Windows already knows is joined with a click; for a new one, Windows' own list opens to ask for the password.
- **Control Center**: Wi-Fi, Bluetooth, the current song, screen brightness and sound. Focus, screen mirroring, sharing, screenshot and calculator open the Windows tool. Brightness works on the laptop's own screen only.
- **Clock**: a clock, the date and a calendar. **Show Notifications** opens the Windows notification center.
- **Search**: finds apps as you type. The last two rows look for files in the Finder and search Google.

## Finder

Folders open in a Finder window instead of File Explorer. It has a sidebar, icon and list views, search, renaming, copying, moving and deleting to the Recycle Bin.

When another program opens a folder in File Explorer, that window is visible for a moment before the Finder replaces it. The Recycle Bin, ZIP files, the Control Panel and Explorer windows with several tabs stay in File Explorer. To use File Explorer for everything, switch off **Open Folders in Finder** in System Settings, under Desktop & Dock, or right-click the Dock's divider.

## Apps

The Apps icon in the Dock opens a window with every installed app, a search field and categories. Windows does not say what kind of app something is, so the categories are guessed from the names.

## System Settings

Opens from the Apple menu, the Dock, Apps and search. Wi-Fi, Bluetooth, sound, brightness, light or dark appearance, pointer speed, key repeat, the Dock and the Finder are changed right there. Rows with an arrow open the matching page of the Windows settings.

## Notes

Opens from the Notes icon in the Dock or in Apps. Folders are on the left, the list of notes in the middle and the note on the right. Changes are saved as you type.

- **Aa** has the title, heading, body and list styles; the buttons beside it make a checklist or a table. Click a circle to tick it.
- Right-click a note to pin, duplicate, move or delete it, or drag it onto a folder. Right-click a folder to rename or delete it.
- Search looks through all folders.
- Deleted notes go to **Recently Deleted** and stay there until you delete them again, which moves them to the Recycle Bin.

Each note is an RTF file in `Documents\Notes`, which WordPad and Word can open too. Sharing, locking, drawing, tags and iCloud are not there. Notes and folders that you add with another program show up the next time Notes is opened.

## Dock

The Dock shows Finder, Apps, your Windows taskbar pins, the apps listed in `dock.txt`, any other running app, and the Trash (Recycle Bin). It floats over your windows, which use the full height below the menu bar. The Dock and the menu bar disappear while a movie, game or other window is in full screen. A dot marks a running app. To change the pinned apps, edit `dock.txt` or change the pins on the Windows taskbar, then restart the program. Microsoft Store apps pinned to the taskbar may be missing, because Windows does not keep an ordinary shortcut for them; add those to `dock.txt`.

Right-click an app for its windows, **Hide** and **Quit**.

### Icons

Finder, Apps, Trash, Settings, Terminal, Notes and Calculator are drawn by this program in the style of the Mac (`src/art.rs`); they are not Apple's files. Other apps keep their own logo on a rounded tile.

Pictures in an `icons` folder replace those drawings. The project does not include any.

To use another picture, put a square PNG in an `icons` folder beside the program or in the project folder, named after the label in the Dock, such as `Finder.png` or `Brave.png`. `Trash full.png` is shown when the Trash holds something. Then restart the program.

The Windows taskbar is hidden while the Dock runs and returns when you quit. To keep both, right-click Apps or the divider and choose **Show Windows Taskbar**; the choice is remembered. If the program is ended from Task Manager, the taskbar stays hidden: start the program again and quit normally, or restart Windows Explorer.

With the taskbar hidden, its system tray icons are out of reach.

## Notifications

Notifications slide in at the top right as on the Mac. Point at one for its buttons and for the round button that removes it, click it to open it, or push it to the right to put it away. Click the clock for earlier ones. Windows still decides what appears, so Do Not Disturb and the settings of each app keep working. Its own pop-up is only made invisible.

A field for typing a reply and pictures inside a notification are not shown; click the notification to answer in the app. To see the pop-ups of Windows again, switch off **Mac-Style Notifications** in System Settings, under Notifications. If the program is ended from Task Manager, no pop-ups appear until you start it again or sign out.

## Window buttons

Red closes, yellow minimizes, and green maximizes or restores. They cover each app's own buttons at the top right, because the top left of many apps holds tabs or menus. Point at them to see their symbols. They turn grey in windows that are not active.

Nothing is changed inside the apps, and quitting brings the normal buttons back. Apps running as administrator keep their own buttons, and so do apps that draw buttons without telling Windows where they are. Windows' snap layout pop-up does not appear over the green button; use Win+Z.

## How the menus work

Windows has no shared menu system like the Mac's, so the bar cannot read an app's own menus. Its commands press the usual shortcut in the active app, such as Ctrl+S for **Save**. An app that uses a different shortcut will not respond as labelled. Apps running as administrator ignore these key presses.

## Font

San Francisco is not included. The bar uses SF Pro if it is installed, then Inter, then Segoe UI.

## Build

```powershell
cargo build --release --locked
```

The result is `target\release\menubar.exe`. Quit the bar first, since Windows locks a running program.

This needs Rust and the Visual Studio C++ Build Tools. It can also be built without Visual Studio, using Rust's GNU toolchain and two extra tools. [setup.md](setup.md) explains both, and how to configure the program.

## Code

| File | Contents |
| --- | --- |
| `src/main.rs` | Windows, layout, mouse and keyboard |
| `src/dock.rs` | The Dock |
| `src/art.rs` | Dock icon drawings and tiles |
| `src/lights.rs` | The window buttons |
| `src/notes.rs`, `src/editor.rs`, `src/notebook.rs` | Notes: the window, its text field and its files |
| `src/notify.rs` | Notifications |
| `src/menus.rs` | What each menu contains |
| `src/panels.rs` | The Wi-Fi, Control Center and clock panels |
| `src/controls.rs` | Radios, networks, sound, brightness and music |
| `src/finder.rs` | The Finder window |
| `src/files.rs` | Listing folders, and file operations |
| `src/popup.rs` | The Finder's right-click menus |
| `src/takeover.rs` | Opens File Explorer's folders in the Finder |
| `src/apps.rs` | The Apps window and the search field |
| `src/settings.rs` | The System Settings window |
| `src/chrome.rs` | Frame and lights of our own windows |
| `src/sys.rs` | Active app, clock, battery, network, and what commands do |
| `src/icons.rs` | Icon shapes |
| `src/backdrop.rs` | Wallpaper blur and menu glass |
| `src/gfx.rs` | Direct2D and text |

Sizes are constants at the top of `src/main.rs`; `BAR_H` is the bar height.

## License

[MIT](LICENSE). This project is not affiliated with Apple or Microsoft.
