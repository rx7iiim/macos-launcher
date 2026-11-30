# Setup

How to build, install and run Menu Bar and Dock from nothing. For what the program does, see [README.md](README.md).

All commands are for PowerShell.

- **Already set up on this PC?** Go to [Build](#3-build).
- **New PC?** Start at [Requirements](#1-requirements).

## 1. Requirements

| What | Notes |
| --- | --- |
| Windows 11, 64-bit | The program uses Win32 and Direct2D. |
| Rust 1.101.0, `x86_64-pc-windows-gnu` | The version this project is built with. Installed in step 2. |
| `llvm-dlltool.exe` | Comes with the Android NDK. The copy in use is from NDK 27.0.12077973. |
| `ld.exe` | A renamed copy of `rust-lld.exe`, which comes with Rust. |
| Disk space | About 1.2 GB for Rust and the tools, and up to 3 GB for `target`. |
| Internet | For Rust and, on the first build, the crates. |

Visual Studio is not needed. The two extra tools replace the parts of it that Rust would otherwise use:

- Rust's GNU toolchain has no working `dlltool` of its own, so `.cargo/config.toml` points to LLVM's.
- GNU `ld` writes a broken import table from the libraries that `llvm-dlltool` makes, and the program then crashes at start. `build.rs` therefore makes the build use LLD. Rust's bundled gcc always runs a program named `ld`, which is why the copy has that name.

## 2. Install the tools

Everything goes under `D:\DevTools-OMEN\rust`:

```text
D:\DevTools-OMEN\rust
├── cargo\       CARGO_HOME: cargo, rustc and downloaded crates
├── rustup\      RUSTUP_HOME: the Rust toolchain
├── installer\   rustup-init.exe
└── tools\       llvm-dlltool.exe and ld.exe
```

To use another folder, change it in every command below **and** in the two project files listed under [Using another tools folder](#using-another-tools-folder).

### 2.1 Set the paths

These last until the PowerShell window is closed. Set them again in each new window you build from.

```powershell
$env:RUSTUP_HOME = 'D:\DevTools-OMEN\rust\rustup'
$env:CARGO_HOME = 'D:\DevTools-OMEN\rust\cargo'
$env:PATH = "D:\DevTools-OMEN\rust\cargo\bin;$env:PATH"
```

### 2.2 Install Rust

```powershell
New-Item -ItemType Directory -Force D:\DevTools-OMEN\rust\installer, D:\DevTools-OMEN\rust\tools
```

```powershell
Invoke-WebRequest https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-gnu/rustup-init.exe -OutFile D:\DevTools-OMEN\rust\installer\rustup-init.exe
```

```powershell
D:\DevTools-OMEN\rust\installer\rustup-init.exe -y --default-host x86_64-pc-windows-gnu --default-toolchain 1.101.0 --profile minimal --no-modify-path
```

### 2.3 Add `llvm-dlltool.exe`

Install the Android NDK (in Android Studio: SDK Manager > SDK Tools > NDK), then copy the tool out of it. Change the first path to where your NDK is:

```powershell
Copy-Item 'D:\DevTools-OMEN\android-sdk\ndk\27.0.12077973\toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-dlltool.exe' D:\DevTools-OMEN\rust\tools\
```

### 2.4 Add `ld.exe`

```powershell
Copy-Item "$(rustc --print sysroot)\lib\rustlib\x86_64-pc-windows-gnu\bin\rust-lld.exe" D:\DevTools-OMEN\rust\tools\ld.exe
```

Repeat this step after changing the Rust version, so that the two match.

### 2.5 Check

```powershell
rustc -vV
```

`host` must be `x86_64-pc-windows-gnu`.

```powershell
Get-ChildItem D:\DevTools-OMEN\rust\tools
```

Both `ld.exe` and `llvm-dlltool.exe` must be listed.

### Using another tools folder

The tools folder is written into two files. Change both, and keep the forward slashes:

| File | Line |
| --- | --- |
| `.cargo/config.toml` | `rustflags = ["-Cdlltool=D:/DevTools-OMEN/rust/tools/llvm-dlltool.exe"]` |
| `build.rs` | `const TOOLS: &str = "D:/DevTools-OMEN/rust/tools";` |

## 3. Build

1. If the program is running, right-click the bar and choose **Quit Menu Bar and Dock**, and close any open Finder and System Settings windows. Windows locks a running program, so the build cannot replace it.
2. Set the paths from [step 2.1](#21-set-the-paths) if this is a new PowerShell window.
3. Build from the project folder:

```powershell
Set-Location D:\menubar
```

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
Start-Process D:\menubar\target\release\menubar.exe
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

The `dock.txt` in the project lists the apps of the PC it was written on, so edit it on a new PC. Restart the program after a change.

### Icons

Put square PNG files in the `icons` folder, named after the Dock label, such as `Docker.png`. `Trash full.png` is shown when the Trash holds something. Restart the program after a change.

The folder is optional: without it, the program draws its own icons or uses each app's logo. Git ignores `icons`, so a fresh clone does not have it. The pictures are for personal use only; see `icons/CREDITS.md`.

### Settings files

The program keeps its choices in small files beside `menubar.exe`:

| File | Meaning |
| --- | --- |
| `show-windows-taskbar.txt` | The Windows taskbar stays visible. |
| `use-file-explorer.txt` | Folders open in File Explorer, not the Finder. |
| `finder-view.txt` | The Finder's last view, `icons` or `list`. |

Change these in the program: right-click the Dock's divider, or use System Settings > Desktop & Dock. `cargo clean` deletes them along with the rest of `target`.

### Font

Optional: install SF Pro or Inter. The program uses SF Pro if it is there, then Inter, then Segoe UI.

## 6. Start with Windows (optional)

The program does not do this by itself. This adds a shortcut to your Startup folder:

```powershell
$s = (New-Object -ComObject WScript.Shell).CreateShortcut("$([Environment]::GetFolderPath('Startup'))\Menu Bar and Dock.lnk"); $s.TargetPath = 'D:\menubar\target\release\menubar.exe'; $s.Save()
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
3. Delete the project folder and, if nothing else uses it, `D:\DevTools-OMEN\rust`.

## Troubleshooting

| Problem | Fix |
| --- | --- |
| `cargo` is not recognized | Set the paths from step 2.1 in this PowerShell window. |
| Build says access is denied to `menubar.exe` | It is still running. Quit it and close its Finder and System Settings windows. |
| Error about `dlltool` | `llvm-dlltool.exe` is missing, or `.cargo/config.toml` has the wrong path (step 2.3). |
| Linking fails, or the program crashes at start | `ld.exe` is missing, or `build.rs` has the wrong path (step 2.4). |
| The taskbar is still hidden after the program ended | Start the program again and quit it normally, or run `Stop-Process -Name explorer`; Windows starts Explorer again. |
| An app from `dock.txt` is missing | Check the path or app ID, then restart the program. |
| Menus or window buttons do nothing in one app | The app runs as administrator; the program cannot control it. |
