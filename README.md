# Menu Bar and Dock

A macOS-style menu bar, Dock and window buttons for Windows 11, written in Rust with Win32 and Direct2D.

## Panels

- **Wi-Fi**: the switch and the networks nearby. A network that Windows already knows is joined with a click; for a new one, Windows' own list opens to ask for the password.
- **Control Center**: Wi-Fi, Bluetooth, the current song, screen brightness and sound. Focus, screen mirroring, sharing, screenshot and calculator open the Windows tool. Brightness works on the laptop's own screen only.
- **Clock**: a clock, the date and a calendar. **Show Notifications** opens the Windows notification center.
- **Search**: finds apps as you type. The last two rows look for files in the Finder and search Google.

## Window buttons

Red closes, yellow minimizes, and green maximizes or restores. They cover each app's own buttons at the top right, because the top left of many apps holds tabs or menus. Point at them to see their symbols. They turn grey in windows that are not active.

Nothing is changed inside the apps, and quitting brings the normal buttons back. Apps running as administrator keep their own buttons, and so do apps that draw buttons without telling Windows where they are. Windows' snap layout pop-up does not appear over the green button; use Win+Z.

## How the menus work

Windows has no shared menu system like the Mac's, so the bar cannot read an app's own menus. Its commands press the usual shortcut in the active app, such as Ctrl+S for **Save**. An app that uses a different shortcut will not respond as labelled. Apps running as administrator ignore these key presses.

## Font

San Francisco is not included. The bar uses SF Pro if it is installed, then Inter, then Segoe UI.
