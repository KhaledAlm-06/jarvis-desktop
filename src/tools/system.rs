use crate::config::app_data_dir;
use crate::tools::safety::canonicalize_path;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::UI::Shell::ShellExecuteW;

pub(crate) fn shell_execute_open(target: &str) -> Result<(), String> {
    let clean = target.trim();
    if clean.is_empty() || clean.contains('\0') {
        return Err("Invalid launch target".into());
    }
    let op: Vec<u16> = "open\0".encode_utf16().collect();
    let file: Vec<u16> = std::ffi::OsStr::new(clean)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    } as isize;
    if rc <= 32 {
        return Err(format!("Failed launching '{clean}' (ShellExecuteW rc={rc})"));
    }
    Ok(())
}

pub fn get_system_info_json() -> Value {
    let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) } != 0;
    let total_gb = if ok {
        (mem.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0) * 100.0).round() / 100.0
    } else {
        0.0
    };
    let free_gb = if ok {
        (mem.ullAvailPhys as f64 / (1024.0 * 1024.0 * 1024.0) * 100.0).round() / 100.0
    } else {
        0.0
    };
    let used_pct = if ok { mem.dwMemoryLoad } else { 0 };
    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    json!({
        "ok": true,
        "os": "Windows",
        "logicalCores": logical_cores,
        "totalRamGb": total_gb,
        "freeRamGb": free_gb,
        "ramLoadPercent": used_pct,
        "hostName": std::env::var("COMPUTERNAME").unwrap_or_default(),
        "user": std::env::var("USERNAME").unwrap_or_default(),
    })
}

pub fn set_clipboard_text(text: &str) -> Result<Value, String> {
    // Pipe via stdin so arbitrary text (`;`, quotes, `$()`, newlines) can NEVER execute as PS code.
    let ps = "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; $v = [Console]::In.ReadToEnd(); Set-Clipboard -Value $v";
    let mut child = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000)
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string());
    }
    Ok(json!({ "ok": true, "copiedChars": text.chars().count() }))
}

fn find_start_menu_shortcut(query_low: &str) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(pd) = std::env::var_os("ProgramData") {
        roots.push(PathBuf::from(pd).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Some(ad) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(ad).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    let mut stack: Vec<(PathBuf, usize)> = roots
        .into_iter()
        .filter(|p| p.is_dir())
        .map(|p| (p, 0))
        .collect();
    let mut starts_hit = None;
    let mut contains_hit = None;

    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 {
            continue;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                stack.push((path, depth + 1));
            } else if let Some(ext) = path.extension() {
                if ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("url") {
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_ascii_lowercase())
                        .unwrap_or_default();
                    if stem == query_low {
                        return Some(path);
                    } else if stem.starts_with(query_low) && starts_hit.is_none() {
                        starts_hit = Some(path);
                    } else if stem.contains(query_low) && contains_hit.is_none() {
                        contains_hit = Some(path);
                    }
                }
            }
        }
    }
    starts_hit.or(contains_hit)
}

pub fn launch_app_windows(query: &str) -> Result<Value, String> {
    let clean = query.trim();
    if clean.is_empty() || clean.contains('\0') {
        return Err("Application name is required".into());
    }
    if clean.chars().any(|c| matches!(c, '&' | '|' | ';' | '>' | '<' | '`' | '\n' | '\r')) {
        return Err("Application name contains unsafe shell characters".into());
    }
    let low = clean.to_ascii_lowercase();
    let known: Option<&str> = match low.as_str() {
        "spotify" => Some("spotify:"),
        "settings" | "windows settings" => Some("ms-settings:"),
        "apple music" => Some("music:"),
        "calculator" | "calc" => Some("calc.exe"),
        "notepad" => Some("notepad.exe"),
        "explorer" | "file explorer" => Some("explorer.exe"),
        "terminal" | "windows terminal" => Some("wt.exe"),
        "vscode" | "vs code" | "visual studio code" => Some("code"),
        _ => None,
    };

    if let Some(target) = known {
        shell_execute_open(target)?;
        return Ok(json!({ "ok": true, "launched": clean }));
    }
    if let Some(lnk) = find_start_menu_shortcut(&low) {
        let tgt = lnk.display().to_string();
        shell_execute_open(&tgt)?;
        return Ok(json!({ "ok": true, "launched": tgt }));
    }
    shell_execute_open(clean)?;
    Ok(json!({ "ok": true, "launched": clean }))
}

pub fn media_and_volume_windows(action: &str, steps: u32) -> Result<Value, String> {
    let vk: u16 = match action.trim().to_ascii_lowercase().as_str() {
        "play_pause" | "play" | "pause" | "resume" | "toggle" => 0xB3,
        "next_track" | "next" => 0xB0,
        "prev_track" | "prev" | "previous" => 0xB1,
        "stop_media" | "stop" => 0xB2,
        "volume_mute" | "mute" | "unmute" => 0xAD,
        "volume_down" | "down" => 0xAE,
        "volume_up" | "up" => 0xAF,
        other => return Err(format!("Unsupported media action: {other}")),
    };
    let count = steps.clamp(1, 15);
    let script = format!(
        "Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public class K {{ [DllImport(\"user32.dll\")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo); }}'; for($i=0;$i -lt {count};$i++){{ [K]::keybd_event({vk},0,0,[UIntPtr]::Zero); [K]::keybd_event({vk},0,2,[UIntPtr]::Zero); }}"
    );
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string());
    }
    Ok(json!({ "ok": true, "action": action, "steps": count }))
}

pub fn manage_windows_action(action: &str, query: Option<&str>) -> Result<Value, String> {
    let act = action.trim().to_ascii_lowercase();
    let q_raw = query.unwrap_or("").trim();
    if matches!(act.as_str(), "close" | "focus" | "minimize" | "maximize") && q_raw.is_empty() {
        return Err(format!("Window query is required for action '{act}'"));
    }
    let q = q_raw.replace('\'', "''");
    let script = match act.as_str() {
        "list" => "Get-Process | Where-Object { $_.MainWindowTitle } | Select-Object -First 20 ProcessName, MainWindowTitle, Id | ConvertTo-Json -Compress".to_string(),
        "close" => format!(
            "$p = Get-Process | Where-Object {{ $_.MainWindowHandle -ne 0 -and ($_.MainWindowTitle -like '*{q}*' -or $_.ProcessName -like '*{q}*') }} | Select-Object -First 1; if (-not $p) {{ throw 'Window not found' }}; $closed = $p.CloseMainWindow(); if (-not $closed) {{ throw 'CloseMainWindow declined' }}; $p.ProcessName"
        ),
        "focus" | "minimize" | "maximize" => {
            let sw = match act.as_str() { "minimize" => 6, "maximize" => 3, _ => 9 };
            format!(
                "Add-Type -Name W -Namespace N -MemberDefinition '[DllImport(\"user32.dll\")] public static extern bool ShowWindow(IntPtr h, int c); [DllImport(\"user32.dll\")] public static extern bool SetForegroundWindow(IntPtr h);'; $p = Get-Process | Where-Object {{ $_.MainWindowHandle -ne 0 -and ($_.MainWindowTitle -like '*{q}*' -or $_.ProcessName -like '*{q}*') }} | Select-Object -First 1; if ($p) {{ [N.W]::ShowWindow($p.MainWindowHandle, {sw}) | Out-Null; if ({sw} -eq 9) {{ [N.W]::SetForegroundWindow($p.MainWindowHandle) | Out-Null }}; $p.MainWindowTitle }} else {{ throw 'Window not found' }}"
            )
        }
        other => return Err(format!("Unsupported window action: {other}")),
    };
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(json!({ "ok": true, "action": act, "output": String::from_utf8_lossy(&out.stdout).trim() }))
}

pub fn get_now_playing_windows() -> Value {
    let script = "Add-Type -AssemblyName System.Runtime.WindowsRuntime; $asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]; function Await($op, $t) { $m = $asTask.MakeGenericMethod($t); $tsk = $m.Invoke($null, @($op)); $tsk.Wait(-1) | Out-Null; $tsk.Result }; try { $tMgr = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager,Windows.Media.Control,ContentType=WindowsRuntime]; $mgr = Await ($tMgr::RequestAsync()) $tMgr; $s = $mgr.GetCurrentSession(); if ($s) { $tProps = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionMediaProperties,Windows.Media.Control,ContentType=WindowsRuntime]; $m = Await ($s.TryGetMediaPropertiesAsync()) $tProps; \"$($m.Title) — $($m.Artist)\" } else { 'Nothing playing' } } catch { 'Unavailable' }";
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(0x0800_0000)
        .output();
    match out {
        Ok(o) => json!({ "ok": true, "nowPlaying": String::from_utf8_lossy(&o.stdout).trim() }),
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}

async fn read_capped_stream<R: tokio::io::AsyncRead + Unpin>(
    mut reader: Option<R>,
    cap_bytes: usize,
) -> Vec<u8> {
    let mut out = Vec::new();
    let Some(ref mut r) = reader else { return out; };
    let mut buf = [0u8; 4096];
    while let Ok(n) = r.read(&mut buf).await {
        if n == 0 {
            break;
        }
        let rem = cap_bytes.saturating_sub(out.len());
        if rem > 0 {
            out.extend_from_slice(&buf[..n.min(rem)]);
        }
    }
    out
}

pub async fn run_powershell_command(
    command: &str,
    cwd: Option<&str>,
    timeout_ms: u64,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", command])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000);
    if let Some(dir) = cwd {
        if !dir.trim().is_empty() {
            let can = canonicalize_path(dir);
            if !can.is_dir() {
                return Err(format!("Working directory does not exist: {}", can.display()));
            }
            cmd.current_dir(can);
        }
    }
    let mut child = cmd.spawn().map_err(|e| format!("PowerShell spawn failed: {e}"))?;
    let pid = child.id();
    let dur = Duration::from_millis(timeout_ms.clamp(1000, 120_000));
    let stdout_handle = tokio::spawn(read_capped_stream(child.stdout.take(), 65_536));
    let stderr_handle = tokio::spawn(read_capped_stream(child.stderr.take(), 16_384));

    let res = tokio::select! {
        _ = cancel.cancelled() => {
            if let Some(p) = pid {
                let _ = tokio::process::Command::new("taskkill")
                    .args(["/PID", &p.to_string(), "/T", "/F"])
                    .creation_flags(0x0800_0000)
                    .output()
                    .await;
            }
            stdout_handle.abort();
            stderr_handle.abort();
            return Err("Cancelled".into());
        }
        w = tokio::time::timeout(dur, child.wait()) => w,
    };

    match res {
        Ok(Ok(status)) => {
            let out_bytes = stdout_handle.await.unwrap_or_default();
            let err_bytes = stderr_handle.await.unwrap_or_default();
            let stdout: String = String::from_utf8_lossy(&out_bytes).chars().take(12_000).collect();
            let stderr: String = String::from_utf8_lossy(&err_bytes).chars().take(4_000).collect();
            Ok(json!({
                "ok": status.success(),
                "exitCode": status.code(),
                "stdout": stdout.trim(),
                "stderr": stderr.trim(),
            }))
        }
        Ok(Err(e)) => {
            stdout_handle.abort();
            stderr_handle.abort();
            Err(format!("Command error: {e}"))
        }
        Err(_) => {
            if let Some(p) = pid {
                let _ = tokio::process::Command::new("taskkill")
                    .args(["/PID", &p.to_string(), "/T", "/F"])
                    .creation_flags(0x0800_0000)
                    .output()
                    .await;
            }
            stdout_handle.abort();
            stderr_handle.abort();
            Err(format!("Command timed out after {} ms", dur.as_millis()))
        }
    }
}

pub fn capture_screen_jpeg_b64() -> Result<String, String> {
    let script = "Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public class Dpi { [DllImport(\"user32.dll\")] public static extern bool SetProcessDPIAware(); }'; [Dpi]::SetProcessDPIAware() | Out-Null; Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $b=[System.Windows.Forms.Screen]::PrimaryScreen.Bounds; $bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height; $g=[System.Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($b.Location,[System.Drawing.Point]::Empty,$b.Size); $ms=New-Object System.IO.MemoryStream; $bmp.Save($ms,[System.Drawing.Imaging.ImageFormat]::Jpeg); $g.Dispose(); $bmp.Dispose(); [Convert]::ToBase64String($ms.ToArray())";
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string());
    }
    let b64 = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if b64.is_empty() {
        return Err("Screen capture produced empty image".into());
    }
    Ok(b64)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerEntry {
    pub id: String,
    pub label: String,
    pub fire_at_epoch_ms: u64,
    pub dedup_key: String,
}

#[derive(Clone)]
pub struct TimerManager {
    inner: Arc<Mutex<Vec<TimerEntry>>>,
    recent_keys: Arc<Mutex<HashMap<String, Instant>>>,
    store_path: PathBuf,
}

impl TimerManager {
    pub fn load_default() -> Self {
        Self::new(app_data_dir().join("timers.json"))
    }

    pub fn new(store_path: PathBuf) -> Self {
        let initial = fs::read_to_string(&store_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<TimerEntry>>(&s).ok())
            .unwrap_or_default();
        Self {
            inner: Arc::new(Mutex::new(initial)),
            recent_keys: Arc::new(Mutex::new(HashMap::new())),
            store_path,
        }
    }

    fn persist(&self, list: &[TimerEntry]) {
        if let Some(p) = self.store_path.parent() {
            let _ = fs::create_dir_all(p);
        }
        if let Ok(json) = serde_json::to_string_pretty(list) {
            let _ = fs::write(&self.store_path, json);
        }
    }

    /// Idempotent timer/reminder creation: retries within 60 s with the same normalized label + delay return
    /// the existing timer instead of spawning duplicates.
    pub fn set_timer(&self, label: &str, delay_seconds: u64) -> Result<(TimerEntry, bool), String> {
        let clean_label = label.trim();
        if clean_label.is_empty() {
            return Err("Timer label is required".into());
        }
        let secs = delay_seconds.clamp(1, 86_400);
        let dedup_key = format!("{}::{}", clean_label.to_ascii_lowercase(), secs);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut keys = self.recent_keys.lock().unwrap_or_else(|e| e.into_inner());
        keys.retain(|_, t| t.elapsed() < Duration::from_secs(60));
        if keys.contains_key(&dedup_key) {
            if let Some(existing) = guard
                .iter()
                .find(|t| t.dedup_key == dedup_key && t.fire_at_epoch_ms > now_ms)
            {
                return Ok((existing.clone(), true));
            }
        }
        keys.insert(dedup_key.clone(), Instant::now());

        let entry = TimerEntry {
            id: uuid::Uuid::new_v4().to_string(),
            label: clean_label.to_string(),
            fire_at_epoch_ms: now_ms + secs * 1000,
            dedup_key,
        };
        guard.push(entry.clone());
        self.persist(&guard);
        Ok((entry, false))
    }

    pub fn take_due(&self) -> Vec<TimerEntry> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut due = Vec::new();
        let mut kept = Vec::with_capacity(guard.len());
        for t in guard.drain(..) {
            if t.fire_at_epoch_ms <= now_ms {
                due.push(t);
            } else {
                kept.push(t);
            }
        }
        *guard = kept;
        if !due.is_empty() {
            self.persist(&guard);
        }
        due
    }

    pub fn list_timers(&self) -> Vec<TimerEntry> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        guard.retain(|t| t.fire_at_epoch_ms > now_ms);
        if guard.len() != before {
            self.persist(&guard);
        }
        guard.clone()
    }

    pub fn cancel_timer(&self, id: &str) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        guard.retain(|t| t.id != id);
        let removed = guard.len() < before;
        if removed {
            self.persist(&guard);
        }
        removed
    }
}
