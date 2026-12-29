# Setup

How to build, install and run Menu Bar and Dock from nothing. For what the program does, see [README.md](README.md).

All commands are for PowerShell. Run them from the project folder.

## 1. Requirements

Windows 11, 64-bit, up to 3 GB of free space for the build, and one of these two toolchains:

| | A. Visual Studio (MSVC) | B. Without Visual Studio (GNU) |
| --- | --- | --- |
| Rust | `x86_64-pc-windows-msvc`, the usual one | `x86_64-pc-windows-gnu` |
| Also needs | Visual Studio C++ Build Tools | `llvm-dlltool.exe` and `ld.exe`, set up by hand |
| Good for | Most people; the simplest setup | PCs without Visual Studio |

The project is developed with B and Rust 1.101.0. A is Rust's standard setup on Windows, but has not been tested with this project yet.

## 2. Install the tools

First get the code, if you do not have it yet:

```powershell
git clone https://github.com/rx7iiim/macos-launcher.git
```

```powershell
Set-Location macos-launcher
```

### 2.1 Option A: Visual Studio

1. Install the [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/) with the **Desktop development with C++** workload.
2. Install Rust from [rustup.rs](https://rustup.rs) with the default choices.
3. Open a new PowerShell window and go to [Build](#3-build). No project file needs changing.

### 2.2 Option B: without Visual Studio

These steps use `C:\menubar-tools` as the tools folder. Any folder without spaces in its path will do.

Two tools replace the parts of Visual Studio that Rust would otherwise use:

- Rust's GNU toolchain has no working `dlltool` of its own, so it is pointed at LLVM's.
- GNU `ld` writes a broken import table from the libraries that `llvm-dlltool` makes, and the program then crashes at start. The build therefore uses LLD. Rust's bundled gcc always runs a program named `ld`, which is why the copy below has that name.

**1. Install Rust** from [rustup.rs](https://rustup.rs), open a new PowerShell window, and add the GNU toolchain:

```powershell
rustup toolchain install 1.101.0-x86_64-pc-windows-gnu --profile minimal
```

**2. Use it for this project only:**

```powershell
rustup override set 1.101.0-x86_64-pc-windows-gnu
```

**3. Make the tools folder:**

```powershell
New-Item -ItemType Directory -Force C:\menubar-tools
```

**4. Add `llvm-dlltool.exe`.** It comes with the Android NDK (in Android Studio: SDK Manager > SDK Tools > NDK). NDK 27.0.12077973 is known to work. Change the path if your NDK is elsewhere:

```powershell
Copy-Item "$env:LOCALAPPDATA\Android\Sdk\ndk\27.0.12077973\toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-dlltool.exe" C:\menubar-tools\
```

**5. Add `ld.exe`,** a renamed copy of Rust's own `rust-lld.exe`. Repeat this after changing the Rust version:

```powershell
Copy-Item "$(rustc --print sysroot)\lib\rustlib\x86_64-pc-windows-gnu\bin\rust-lld.exe" C:\menubar-tools\ld.exe
```

**6. Tell the project where they are:**

```powershell
Copy-Item .cargo\config.example.toml .cargo\config.toml
```

If your tools folder is not `C:\menubar-tools`, change both paths in `.cargo\config.toml`. Keep the forward slashes. Git ignores this file, so your paths stay on your PC.

**7. Check:** `host` must be `x86_64-pc-windows-gnu`.

```powershell
rustc -vV
```

## 3. Build

If the program is running, right-click the bar and choose **Quit Menu Bar and Dock**, and close any open Finder and System Settings windows. Windows locks a running program, so the build cannot replace it.

```powershell
cargo build --release --locked
```

The result is `target\release\menubar.exe`. `--locked` uses exactly the crate versions in `Cargo.lock`.

### Tests

```powershell
cargo test --locked
```

Tests marked as ignored are left out on purpose: they write preview pictures, or change the sound and brightness for a moment.

## 4. Run

```powershell
Start-Process .\target\release\menubar.exe
```

The bar appears at the top of the main screen and the Dock at the bottom, and the Windows taskbar is hidden. Starting it a second time does nothing while it runs. Seeing two `menubar.exe` in Task Manager is normal: the Finder is a second process of the same program.

To stop it, right-click the bar and choose **Quit Menu Bar and Dock**. This also brings the taskbar back. Do not end it from Task Manager, because the taskbar then stays hidden.

## 5. Configure

### Apps in the Dock

The Dock shows your Windows taskbar pins, then the apps in `dock.txt`, one per line:

```text
Docker = C:\Program Files\Docker\Docker\Docker Desktop.exe
Terminal = Microsoft.WindowsTerminal_8wekyb3d8bbwe!App
```

Left of `=` is the label. Right of it is a program's full path or an app ID. To list the app IDs:

```powershell
Get-StartApps
```

The `dock.txt` in the project lists only apps that come with Windows. To keep your own list out of the project, put a `dock.txt` beside `menubar.exe`; that one is used instead. Restart the program after a change.

### Icons

Make an `icons` folder in the project folder, or beside `menubar.exe`, and put square PNG files in it, named after the Dock label, such as `Docker.png`. `Trash full.png` is shown when the Trash holds something. Restart the program after a change.

The folder is optional: without it, the program draws its own icons or uses each app's logo. Git ignores `icons`, so your pictures stay on your PC.

### Settings files

The program keeps its choices in small files beside `menubar.exe`:

| File | Meaning |
| --- | --- |
| `show-windows-taskbar.txt` | The Windows taskbar stays visible. |
| `use-file-explorer.txt` | Folders open in File Explorer, not the Finder. |
| `finder-view.txt` | The Finder's last view, `icons` or `list`. |

Change these in the program: right-click the Dock's divider, or use System Settings > Desktop & Dock. `cargo clean` deletes them, and a `dock.txt` you put there, along with the rest of `target`.

### Font

Optional: install SF Pro or Inter. The program uses SF Pro if it is there, then Inter, then Segoe UI.

## 6. Start with Windows (optional)

The program does not do this by itself. Run this from the project folder to add a shortcut to your Startup folder:

```powershell
$s = (New-Object -ComObject WScript.Shell).CreateShortcut("$([Environment]::GetFolderPath('Startup'))\Menu Bar and Dock.lnk"); $s.TargetPath = "$PWD\target\release\menubar.exe"; $s.Save()
```

To undo it:

```powershell
Remove-Item "$([Environment]::GetFolderPath('Startup'))\Menu Bar and Dock.lnk"
```

## 7. Move it elsewhere (optional)

To run the program outside the project, put these together in one folder you can write to:

```text
menubar.exe
dock.txt
icons\        (optional)
```

The program looks for `dock.txt` and `icons` beside itself, then in the folders above. If you made a Startup shortcut, point it to the new place.

## 8. Uninstall

1. Right-click the bar and choose **Quit Menu Bar and Dock**.
2. Remove the Startup shortcut, if you made one (step 6).
3. Delete the project folder and, if you made one, the tools folder.

## Troubleshooting

| Problem | Fix |
| --- | --- |
| `cargo` is not recognized | Open a new PowerShell window after installing Rust. |
| Build says access is denied to `menubar.exe` | It is still running. Quit it and close its Finder and System Settings windows. |
| "error calling dlltool 'dlltool.exe': program not found", or "The GNU toolchain needs .cargo/config.toml" | Do step 6 of option B, or use option A. |
| Another error about `dlltool` | `llvm-dlltool.exe` is missing, or `.cargo/config.toml` has the wrong path (option B, steps 4 and 6). |
| `link.exe` not found | The Visual Studio C++ Build Tools are missing (option A, step 1). |
| "There is no ld.exe in MENUBAR_TOOLS" | `ld.exe` is missing, or `.cargo/config.toml` has the wrong path (option B, steps 5 and 6). |
| The taskbar is still hidden after the program ended | Start the program again and quit it normally, or run `Stop-Process -Name explorer`; Windows starts Explorer again. |
| An app from `dock.txt` is missing | Check the path or app ID, then restart the program. |
| Menus or window buttons do nothing in one app | The app runs as administrator; the program cannot control it. |
