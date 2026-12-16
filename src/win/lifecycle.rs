use libloading::Library;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    DETACHED_PROCESS, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// Ensures working-directory-independent execution even when launched via Task Scheduler / Run key / Explorer.
pub fn set_cwd_to_exe_dir() {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let _ = std::env::set_current_dir(dir);
        }
    }
}

pub fn wait_for_parent_exit(pid: u32, max_wait: Duration) {
    let handle = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if !handle.is_null() {
        let mut is_jarvis = false;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) } != 0 {
            let image = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
            is_jarvis = image.ends_with("\\jarvis-v5.exe") || image.contains("jarvis-v5");
        }
        let ms = max_wait.as_millis().min(10_000) as u32;
        let rc = unsafe { WaitForSingleObject(handle, ms) };
        if rc != 0 && is_jarvis {
            unsafe {
                TerminateProcess(handle, 1);
                WaitForSingleObject(handle, 1000);
            }
        }
        unsafe {
            CloseHandle(handle);
        }
    }
}

pub fn wait_for_parent_exit_if_relaunching() {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--relaunch-wait" {
            if let Some(pid_str) = args.next() {
                if let Ok(pid) = pid_str.parse::<u32>() {
                    wait_for_parent_exit(pid, Duration::from_millis(4500));
                }
            }
            break;
        }
    }
}

pub fn spawn_clean_relaunch(minimized: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let pid = std::process::id().to_string();
    let mut cmd = Command::new(&exe);
    if let Some(parent) = exe.parent() {
        cmd.current_dir(parent);
    }
    cmd.arg("--relaunch-wait").arg(&pid).arg("--boot-retry");
    if minimized {
        cmd.arg("--minimized");
    }
    cmd.creation_flags(DETACHED_PROCESS | 0x0800_0000);
    cmd.spawn().map_err(|e| e.to_string())?;
    Ok(())
}

/// Disables Windows 11 DWM compositor corner rounding (`DWMWA_WINDOW_CORNER_PREFERENCE = 33`,
/// `DWMWCP_DONOTROUND = 1`) so CSS `border-radius: 14px` provides one clean rounded layer with zero square bleed.
pub fn disable_dwm_corner_rounding(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    type DwmSetWindowAttributeFn =
        unsafe extern "system" fn(isize, u32, *const c_void, u32) -> i32;
    if let Ok(lib) = unsafe { Library::new("dwmapi.dll") } {
        if let Ok(func) = unsafe { lib.get::<DwmSetWindowAttributeFn>(b"DwmSetWindowAttribute\0") }
        {
            let pref: u32 = 1; // DWMWCP_DONOTROUND
            unsafe {
                let _ = func(hwnd, 33, (&pref as *const u32).cast(), 4);
            }
        }
    }
}

/// Computes DPI-aware top-centre coordinates `(x, y)` on the active monitor (where the cursor currently sits).
pub fn active_monitor_top_center_pos(win_width_px: i32, top_offset_px: i32) -> (i32, i32) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            let work = mi.rcWork;
            let mon_w = work.right - work.left;
            let x = work.left + ((mon_w - win_width_px) / 2).max(0);
            let y = work.top + top_offset_px.max(12);
            return (x, y);
        }
    }
    (400, 48)
}
