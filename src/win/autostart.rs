use std::path::PathBuf;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY_CURRENT_USER,
    KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const AUTOSTART_VALUE_NAME: &str = "JarvisV5";

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn build_autostart_command(exe_path: &PathBuf, minimized: bool) -> String {
    let raw = exe_path.display().to_string();
    let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    if minimized {
        format!("\"{clean}\" --minimized --boot-retry")
    } else {
        format!("\"{clean}\" --boot-retry")
    }
}

pub fn is_autostart_registered() -> bool {
    let sub = to_wide(RUN_SUBKEY);
    let val = to_wide(AUTOSTART_VALUE_NAME);
    let mut hkey = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) };
    if rc != ERROR_SUCCESS {
        return false;
    }
    let mut ty = 0u32;
    let mut len = 0u32;
    let q = unsafe {
        RegQueryValueExW(
            hkey,
            val.as_ptr(),
            std::ptr::null(),
            &mut ty,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    q == ERROR_SUCCESS && ty == REG_SZ && len > 2
}

pub fn sync_autostart(enabled: bool, minimized: bool) -> Result<(), String> {
    let sub = to_wide(RUN_SUBKEY);
    let val = to_wide(AUTOSTART_VALUE_NAME);
    let mut hkey = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) };
    if rc != ERROR_SUCCESS {
        return Err(format!("RegOpenKeyExW failed: {rc}"));
    }
    let res = if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let cmd = build_autostart_command(&exe, minimized);
        let cmd_w = to_wide(&cmd);
        let bytes = (cmd_w.len() * 2) as u32;
        let wr = unsafe {
            RegSetValueExW(
                hkey,
                val.as_ptr(),
                0,
                REG_SZ,
                cmd_w.as_ptr() as *const u8,
                bytes,
            )
        };
        if wr == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("RegSetValueExW failed: {wr}"))
        }
    } else {
        let dr = unsafe { RegDeleteValueW(hkey, val.as_ptr()) };
        if dr == ERROR_SUCCESS || dr == 2 {
            Ok(())
        } else {
            Err(format!("RegDeleteValueW failed: {dr}"))
        }
    };
    unsafe {
        RegCloseKey(hkey);
    }
    res
}
