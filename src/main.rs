#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! A macOS-style menu bar for Windows.

mod backdrop;
mod controls;
mod gfx;
mod icons;
mod menus;
mod panels;
mod sys;

use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::*;
use windows::core::*;

fn main() -> Result<()> {
    unsafe {
        let _once = CreateMutexW(None, false, w!("Local\\MacMenuBarForWindows"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    Ok(())
}
