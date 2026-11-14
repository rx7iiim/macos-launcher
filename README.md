# Menu Bar and Dock

A macOS-style menu bar, Dock and window buttons for Windows 11, written in Rust with Win32 and Direct2D.

## How the menus work

Windows has no shared menu system like the Mac's, so the bar cannot read an app's own menus. Its commands press the usual shortcut in the active app, such as Ctrl+S for **Save**. An app that uses a different shortcut will not respond as labelled. Apps running as administrator ignore these key presses.

## Font

San Francisco is not included. The bar uses SF Pro if it is installed, then Inter, then Segoe UI.
