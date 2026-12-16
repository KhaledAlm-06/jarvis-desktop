use crate::audio::device_display_name;
use crate::config::AppConfig;
use crate::tools::system::manage_windows_action;
use crate::triggers::hotkeys::{validate_hotkey_bindings, HotkeyBindings};
use cpal::traits::HostTrait;
use serde_json::{json, Value};
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows_sys::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
    fn GetProcAddress(hModule: *mut c_void, lpProcName: *const u8) -> *const c_void;
    fn FreeLibrary(hLibModule: *mut c_void) -> i32;
}

#[repr(C)]
struct PhysicalMonitor {
    h_physical_monitor: *mut c_void,
    sz_physical_monitor_description: [u16; 128],
}

type FnGetNumberOfPhysicalMonitors =
    unsafe extern "system" fn(HMONITOR, *mut u32) -> i32;
type FnGetPhysicalMonitors =
    unsafe extern "system" fn(HMONITOR, u32, *mut PhysicalMonitor) -> i32;
type FnGetMonitorBrightness =
    unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32, *mut u32) -> i32;
type FnSetMonitorBrightness = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type FnDestroyPhysicalMonitors =
    unsafe extern "system" fn(u32, *const PhysicalMonitor) -> i32;
type FnLockWorkStation = unsafe extern "system" fn() -> i32;
type FnSetSuspendState = unsafe extern "system" fn(u8, u8, u8) -> u8;

unsafe extern "system" fn collect_hmonitors_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _lprc: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let vec_ptr = lparam as *mut Vec<HMONITOR>;
    if !vec_ptr.is_null() {
        (*vec_ptr).push(hmon);
    }
    1
}

/// Read current clipboard text (`local_private`). Truncates safely at 4,000 characters.
pub fn get_clipboard_text() -> Result<Value, String> {
    let ps = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $t = Get-Clipboard -Format Text -Raw; if ($null -eq $t) { '' } else { $t }";
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("Clipboard read failed: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let raw = String::from_utf8_lossy(&out.stdout).to_string();
    let trimmed: String = raw.chars().take(4_000).collect();
    Ok(json!({
        "ok": true,
        "text": trimmed.trim_end_matches(&['\r', '\n'][..]),
        "charCount": trimmed.chars().count(),
        "localOnly": true
    }))
}

/// Detailed Windows SMTC now-playing query (title, artist, album, playbackStatus, sourceApp).
pub fn get_now_playing_detailed() -> Value {
    let script = concat!(
        "Add-Type -AssemblyName System.Runtime.WindowsRuntime; ",
        "$asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]; ",
        "function Await($op, $t) { $m = $asTask.MakeGenericMethod($t); $tsk = $m.Invoke($null, @($op)); $tsk.Wait(-1) | Out-Null; $tsk.Result }; ",
        "try { ",
        "$tMgr = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager,Windows.Media.Control,ContentType=WindowsRuntime]; ",
        "$mgr = Await ($tMgr::RequestAsync()) $tMgr; ",
        "$s = $mgr.GetCurrentSession(); ",
        "if (-not $s) { @{ ok=$true; playing=$false; nowPlaying='Nothing playing' } | ConvertTo-Json -Compress; exit 0 }; ",
        "$tProps = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionMediaProperties,Windows.Media.Control,ContentType=WindowsRuntime]; ",
        "$m = Await ($s.TryGetMediaPropertiesAsync()) $tProps; ",
        "$pb = $s.GetPlaybackInfo(); ",
        "$st = if ($pb) { $pb.PlaybackStatus.ToString() } else { 'Unknown' }; ",
        "@{ ok=$true; playing=($st -eq 'Playing'); playbackStatus=$st; sourceApp=$s.SourceAppUserModelId; title=$m.Title; artist=$m.Artist; album=$m.AlbumTitle; nowPlaying=\"$($m.Title) — $($m.Artist)\" } | ConvertTo-Json -Compress ",
        "} catch { @{ ok=$true; playing=$false; nowPlaying='Nothing playing'; note=$_.Exception.Message } | ConvertTo-Json -Compress }"
    );
    match Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
    {
        Ok(o) => {
            let txt = String::from_utf8_lossy(&o.stdout).trim().to_string();
            serde_json::from_str::<Value>(&txt).unwrap_or_else(|_| {
                json!({ "ok": true, "playing": false, "nowPlaying": if txt.is_empty() { "Nothing playing" } else { &txt } })
            })
        }
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}

/// Enhanced window management (`list`, `focus`, `minimize`, `maximize`, `snap_left`, `snap_right`,
/// graceful `close`, and force `kill`). Tiering is enforced in `tools/safety.rs`.
pub fn manage_windows_enhanced(action: &str, query: Option<&str>) -> Result<Value, String> {
    let act = action.trim().to_ascii_lowercase();
    let q_raw = query.unwrap_or("").trim();
    match act.as_str() {
        "list" | "focus" | "minimize" | "maximize" | "close" => {
            manage_windows_action(&act, query)
        }
        "snap_left" | "snap_right" => {
            if q_raw.is_empty() {
                return Err(format!("Window query is required for '{act}'"));
            }
            let q = q_raw.replace('\'', "''");
            let right_flag = if act == "snap_right" { "$true" } else { "$false" };
            let script = format!(
                concat!(
                    "Add-Type -TypeDefinition @'\n",
                    "using System;\n",
                    "using System.Runtime.InteropServices;\n",
                    "public class WinSnap {{\n",
                    "  [StructLayout(LayoutKind.Sequential)] public struct RECT {{ public int Left, Top, Right, Bottom; }}\n",
                    "  [StructLayout(LayoutKind.Sequential)] public struct MONITORINFO {{ public int cbSize; public RECT rcMonitor; public RECT rcWork; public uint dwFlags; }}\n",
                    "  [DllImport(\"user32.dll\")] public static extern bool ShowWindow(IntPtr h, int c);\n",
                    "  [DllImport(\"user32.dll\")] public static extern bool SetForegroundWindow(IntPtr h);\n",
                    "  [DllImport(\"user32.dll\")] public static extern IntPtr MonitorFromWindow(IntPtr h, uint dwFlags);\n",
                    "  [DllImport(\"user32.dll\")] public static extern bool GetMonitorInfo(IntPtr hMon, ref MONITORINFO lpmi);\n",
                    "  [DllImport(\"user32.dll\")] public static extern bool SetWindowPos(IntPtr h, IntPtr hAfter, int X, int Y, int cx, int cy, uint flags);\n",
                    "}}\n",
                    "'@; ",
                    "$p = Get-Process | Where-Object {{ $_.MainWindowHandle -ne 0 -and ($_.MainWindowTitle -like '*{q}*' -or $_.ProcessName -like '*{q}*') }} | Select-Object -First 1; ",
                    "if (-not $p) {{ throw 'Window not found' }}; ",
                    "$h = $p.MainWindowHandle; ",
                    "[WinSnap]::ShowWindow($h, 9) | Out-Null; ",
                    "$mon = [WinSnap]::MonitorFromWindow($h, 2); ",
                    "$mi = New-Object WinSnap+MONITORINFO; $mi.cbSize = [System.Runtime.InteropServices.Marshal]::SizeOf([type]'WinSnap+MONITORINFO'); ",
                    "[WinSnap]::GetMonitorInfo($mon, [ref]$mi) | Out-Null; ",
                    "$w = $mi.rcWork.Right - $mi.rcWork.Left; $ht = $mi.rcWork.Bottom - $mi.rcWork.Top; $half = [int]($w / 2); ",
                    "$x = if ({right_flag}) {{ $mi.rcWork.Left + $half }} else {{ $mi.rcWork.Left }}; ",
                    "[WinSnap]::SetWindowPos($h, [IntPtr]::Zero, $x, $mi.rcWork.Top, $half, $ht, 0x0044) | Out-Null; ",
                    "[WinSnap]::SetForegroundWindow($h) | Out-Null; ",
                    "$p.MainWindowTitle"
                ),
                q = q,
                right_flag = right_flag
            );
            let out = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .creation_flags(0x0800_0000)
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
            }
            Ok(json!({
                "ok": true,
                "action": act,
                "window": String::from_utf8_lossy(&out.stdout).trim()
            }))
        }
        "kill" => kill_process_action(q_raw),
        other => Err(format!("Unsupported window action: {other}")),
    }
}

/// Hard force-kill of matching process (`Tier 2` click-only confirmation required before reaching here).
pub fn kill_process_action(query: &str) -> Result<Value, String> {
    let raw = query.trim();
    if raw.is_empty() {
        return Err("Process name or PID is required".into());
    }
    let clean = raw
        .trim_end_matches(".exe")
        .trim_end_matches(".EXE")
        .to_ascii_lowercase();
    if matches!(
        clean.as_str(),
        "csrss" | "wininit" | "lsass" | "smss" | "services" | "winlogon" | "system" | "dwm"
    ) {
        return Err(format!("Refusing to terminate critical Windows OS process '{clean}'"));
    }
    let q = clean.replace('\'', "''");
    let script = if raw.chars().all(|c| c.is_ascii_digit()) {
        format!(
            "$p = Get-Process -Id {raw} -ErrorAction Stop; $name = $p.ProcessName; Stop-Process -Id {raw} -Force -ErrorAction Stop; $name"
        )
    } else {
        format!(
            "$procs = Get-Process | Where-Object {{ $_.ProcessName -ieq '{q}' -or $_.ProcessName -like '*{q}*' }}; if (-not $procs) {{ throw 'Process not found' }}; $names = @($procs | ForEach-Object {{ $_.ProcessName }}); $procs | Stop-Process -Force -ErrorAction Stop; ($names | Select-Object -Unique) -join ', '"
        )
    };
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(json!({
        "ok": true,
        "killed": String::from_utf8_lossy(&out.stdout).trim()
    }))
}

pub fn list_audio_devices_json() -> Result<Value, String> {
    let host = cpal::default_host();
    let def_in = host.default_input_device().and_then(|d| device_display_name(&d));
    let def_out = host.default_output_device().and_then(|d| device_display_name(&d));
    let inputs: Vec<String> = host
        .input_devices()
        .map(|it| it.filter_map(|d| device_display_name(&d)).collect())
        .unwrap_or_default();
    let outputs: Vec<String> = host
        .output_devices()
        .map(|it| it.filter_map(|d| device_display_name(&d)).collect())
        .unwrap_or_default();
    Ok(json!({
        "ok": true,
        "defaultInput": def_in,
        "defaultOutput": def_out,
        "inputs": inputs,
        "outputs": outputs
    }))
}

const CORE_AUDIO_CS: &str = r#"
using System;
using System.Runtime.InteropServices;

[Guid("BCDE0395-E52F-467C-8E3D-C4579291692E"), ComImport]
public class MMDeviceEnumeratorCom {}

[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDeviceEnumerator {
    int EnumAudioEndpoints(int dataFlow, int dwStateMask, out IMMDeviceCollection ppDevices);
    int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice ppEndpoint);
}

[Guid("0BD7A1BE-7A1A-44DB-8397-CC5392387B5E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDeviceCollection {
    int GetCount(out uint pcDevices);
    int Item(uint nDevice, out IMMDevice ppDevice);
}

[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IMMDevice {
    int Activate(ref Guid iid, uint dwClsCtx, IntPtr pActivationParams, [MarshalAs(UnmanagedType.IUnknown)] out object ppInterface);
    int OpenPropertyStore(int stgmAccess, out IPropertyStore ppProperties);
    int GetId([MarshalAs(UnmanagedType.LPWStr)] out string ppstrId);
}

[StructLayout(LayoutKind.Sequential)]
public struct PROPERTYKEY { public Guid fmtid; public uint pid; }

[StructLayout(LayoutKind.Sequential)]
public struct PROPVARIANT { public ushort vt, r1, r2, r3; public IntPtr p1, p2; }

[Guid("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IPropertyStore {
    int GetCount(out uint cProps);
    int GetAt(uint iProp, out PROPERTYKEY pkey);
    int GetValue(ref PROPERTYKEY key, out PROPVARIANT pv);
}

[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IAudioEndpointVolume {
    int RegisterControlChangeNotify(IntPtr pNotify);
    int UnregisterControlChangeNotify(IntPtr pNotify);
    int GetChannelCount(out uint pnChannelCount);
    int SetMasterVolumeLevel(float fLevelDB, ref Guid pguidEventContext);
    int SetMasterVolumeLevelScalar(float fLevel, ref Guid pguidEventContext);
    int GetMasterVolumeLevel(out float pfLevelDB);
    int GetMasterVolumeLevelScalar(out float pfLevel);
    int SetChannelVolumeLevel(uint nChannel, float fLevelDB, ref Guid pguidEventContext);
    int SetChannelVolumeLevelScalar(uint nChannel, float fLevel, ref Guid pguidEventContext);
    int GetChannelVolumeLevel(uint nChannel, out float pfLevelDB);
    int GetChannelVolumeLevelScalar(uint nChannel, out float pfLevel);
    int SetMute([MarshalAs(UnmanagedType.Bool)] bool bMute, ref Guid pguidEventContext);
    int GetMute([MarshalAs(UnmanagedType.Bool)] out bool pbMute);
}

[Guid("77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IAudioSessionManager2 {
    int GetAudioSessionControl(IntPtr AudioSessionGuid, uint StreamFlags, IntPtr SessionControl);
    int GetSimpleAudioVolume(IntPtr AudioSessionGuid, uint StreamFlags, IntPtr AudioVolume);
    int GetSessionEnumerator(out IAudioSessionEnumerator SessionEnum);
}

[Guid("E2F5BB11-0570-40CA-ACDD-3AA01277DEE8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IAudioSessionEnumerator {
    int GetCount(out int SessionCount);
    int GetSession(int SessionCount, out IAudioSessionControl2 Session);
}

[Guid("BFB7FF88-7239-4FC9-8FA2-07C950BE9C6D"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IAudioSessionControl2 {
    int NotImpl0(); int NotImpl1(); int NotImpl2(); int NotImpl3(); int NotImpl4(); int NotImpl5(); int NotImpl6(); int NotImpl7(); int NotImpl8();
    int GetSessionIdentifier([MarshalAs(UnmanagedType.LPWStr)] out string pRetVal);
    int GetSessionInstanceIdentifier([MarshalAs(UnmanagedType.LPWStr)] out string pRetVal);
    int GetProcessId(out uint pRetVal);
}

[Guid("87CE5498-68D6-44E5-9215-6DA47EF883D8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ISimpleAudioVolume {
    int SetMasterVolume(float fLevel, ref Guid EventContext);
    int GetMasterVolume(out float pfLevel);
    int SetMute([MarshalAs(UnmanagedType.Bool)] bool bMute, ref Guid EventContext);
    int GetMute([MarshalAs(UnmanagedType.Bool)] out bool pbMute);
}

[Guid("870af99c-171d-4f9e-af0d-e63df40c2bc9"), ComImport]
public class PolicyConfigClientCom {}

[Guid("f8679f50-850a-41cf-9c72-430f290290c8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IPolicyConfig {
    int GetMixFormat(string a, IntPtr b);
    int GetDeviceFormat(string a, int b, IntPtr c);
    int ResetDeviceFormat(string a);
    int SetDeviceFormat(string a, IntPtr b, IntPtr c);
    int GetProcessingPeriod(string a, int b, IntPtr c, IntPtr d);
    int SetProcessingPeriod(string a, IntPtr b);
    int GetShareMode(string a, IntPtr b);
    int SetShareMode(string a, IntPtr b);
    int GetPropertyValue(string a, int b, IntPtr c, IntPtr d);
    int SetPropertyValue(string a, int b, IntPtr c, IntPtr d);
    int SetDefaultEndpoint([MarshalAs(UnmanagedType.LPWStr)] string wszDeviceId, int eRole);
}

public static class CoreAudioHelper {
    static Guid IID_IAudioEndpointVolume = new Guid("5CDF2C82-841E-4546-9722-0CF74078229A");
    static Guid IID_IAudioSessionManager2 = new Guid("77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F");

    public static void GetMaster(out int pct, out bool muted) {
        var enumr = (IMMDeviceEnumerator)new MMDeviceEnumeratorCom();
        IMMDevice dev; enumr.GetDefaultAudioEndpoint(0, 1, out dev);
        object obj; dev.Activate(ref IID_IAudioEndpointVolume, 23, IntPtr.Zero, out obj);
        var ep = (IAudioEndpointVolume)obj;
        float lvl; ep.GetMasterVolumeLevelScalar(out lvl);
        ep.GetMute(out muted);
        pct = (int)Math.Round(lvl * 100.0);
    }

    public static void SetMaster(int pct) {
        var enumr = (IMMDeviceEnumerator)new MMDeviceEnumeratorCom();
        IMMDevice dev; enumr.GetDefaultAudioEndpoint(0, 1, out dev);
        object obj; dev.Activate(ref IID_IAudioEndpointVolume, 23, IntPtr.Zero, out obj);
        var ep = (IAudioEndpointVolume)obj;
        Guid g = Guid.Empty;
        float s = Math.Max(0f, Math.Min(1f, pct / 100.0f));
        ep.SetMasterVolumeLevelScalar(s, ref g);
    }

    public static bool SetMasterMute(int mode) { // 0=unmute, 1=mute, 2=toggle
        var enumr = (IMMDeviceEnumerator)new MMDeviceEnumeratorCom();
        IMMDevice dev; enumr.GetDefaultAudioEndpoint(0, 1, out dev);
        object obj; dev.Activate(ref IID_IAudioEndpointVolume, 23, IntPtr.Zero, out obj);
        var ep = (IAudioEndpointVolume)obj;
        bool cur; ep.GetMute(out cur);
        bool next = (mode == 2) ? !cur : (mode == 1);
        Guid g = Guid.Empty;
        ep.SetMute(next, ref g);
        return next;
    }

    public static int SetAppVolume(string appQuery, int pct) {
        var enumr = (IMMDeviceEnumerator)new MMDeviceEnumeratorCom();
        IMMDevice dev; enumr.GetDefaultAudioEndpoint(0, 1, out dev);
        object obj; dev.Activate(ref IID_IAudioSessionManager2, 23, IntPtr.Zero, out obj);
        var mgr = (IAudioSessionManager2)obj;
        IAudioSessionEnumerator en; mgr.GetSessionEnumerator(out en);
        int cnt; en.GetCount(out cnt);
        int updated = 0;
        float scalar = Math.Max(0f, Math.Min(1f, pct / 100.0f));
        Guid g = Guid.Empty;
        for (int i = 0; i < cnt; i++) {
            IAudioSessionControl2 s2; en.GetSession(i, out s2);
            uint pid = 0; s2.GetProcessId(out pid);
            string sid = ""; try { s2.GetSessionIdentifier(out sid); } catch {}
            string pname = "";
            if (pid > 0) { try { pname = System.Diagnostics.Process.GetProcessById((int)pid).ProcessName; } catch {} }
            if ((pname != null && pname.IndexOf(appQuery, StringComparison.OrdinalIgnoreCase) >= 0) ||
                (sid != null && sid.IndexOf(appQuery, StringComparison.OrdinalIgnoreCase) >= 0)) {
                var sav = (ISimpleAudioVolume)s2;
                sav.SetMasterVolume(scalar, ref g);
                updated++;
            }
        }
        return updated;
    }

    public static string SwitchDefaultDevice(string nameQuery, int dataFlow) {
        var enumr = (IMMDeviceEnumerator)new MMDeviceEnumeratorCom();
        IMMDeviceCollection col; enumr.EnumAudioEndpoints(dataFlow, 1, out col);
        uint cnt; col.GetCount(out cnt);
        var pk = new PROPERTYKEY { fmtid = new Guid("a45c254e-df1c-4efd-8020-67d146a850e0"), pid = 14 };
        string matchedId = null; string matchedName = null;
        for (uint i = 0; i < cnt; i++) {
            IMMDevice d; col.Item(i, out d);
            string id; d.GetId(out id);
            IPropertyStore ps; d.OpenPropertyStore(0, out ps);
            PROPVARIANT pv; ps.GetValue(ref pk, out pv);
            string fname = (pv.vt == 31 && pv.p1 != IntPtr.Zero) ? Marshal.PtrToStringUni(pv.p1) : id;
            if (fname != null && fname.IndexOf(nameQuery, StringComparison.OrdinalIgnoreCase) >= 0) {
                matchedId = id; matchedName = fname; break;
            }
        }
        if (matchedId == null) throw new Exception("No active audio endpoint matched '" + nameQuery + "'");
        var pc = (IPolicyConfig)new PolicyConfigClientCom();
        for (int role = 0; role < 3; role++) {
            int hr = pc.SetDefaultEndpoint(matchedId, role);
            if (hr != 0) throw new Exception("PolicyConfig SetDefaultEndpoint hr=" + hr);
        }
        return matchedName;
    }
}
"#;

/// CoreAudio master/per-app volume, mute, device listing, and best-effort default device switching.
pub fn audio_control_action(action: &str, args: &Value) -> Result<Value, String> {
    let act = action.trim().to_ascii_lowercase();
    if act == "list_devices" {
        return list_audio_devices_json();
    }
    let level = args
        .get("level")
        .and_then(|v| v.as_i64())
        .unwrap_or(50)
        .clamp(0, 100);
    let app_q = args
        .get("appName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .replace('\'', "''");
    let dev_q = args
        .get("deviceName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .replace('\'', "''");

    let op_ps = match act.as_str() {
        "get_master" => "$p=0; $m=$false; [CoreAudioHelper]::GetMaster([ref]$p,[ref]$m); @{ ok=$true; volumePercent=$p; muted=$m } | ConvertTo-Json -Compress".to_string(),
        "set_master" => format!("[CoreAudioHelper]::SetMaster({level}); @{{ ok=$true; volumePercent={level} }} | ConvertTo-Json -Compress"),
        "mute" => "$m = [CoreAudioHelper]::SetMasterMute(1); @{ ok=$true; muted=$m } | ConvertTo-Json -Compress".to_string(),
        "unmute" => "$m = [CoreAudioHelper]::SetMasterMute(0); @{ ok=$true; muted=$m } | ConvertTo-Json -Compress".to_string(),
        "toggle_mute" => "$m = [CoreAudioHelper]::SetMasterMute(2); @{ ok=$true; muted=$m } | ConvertTo-Json -Compress".to_string(),
        "set_app_volume" => {
            if app_q.is_empty() {
                return Err("appName is required for set_app_volume".into());
            }
            format!("$n = [CoreAudioHelper]::SetAppVolume('{app_q}', {level}); if ($n -eq 0) {{ @{{ ok=$false; error=\"No active audio session matched '{app_q}'\" }} | ConvertTo-Json -Compress }} else {{ @{{ ok=$true; app='{app_q}'; volumePercent={level}; sessionsUpdated=$n }} | ConvertTo-Json -Compress }}")
        }
        "switch_output" | "switch_input" => {
            if dev_q.is_empty() {
                return Err(format!("deviceName is required for {act}"));
            }
            let flow = if act == "switch_input" { 1 } else { 0 };
            format!("try {{ $n = [CoreAudioHelper]::SwitchDefaultDevice('{dev_q}', {flow}); @{{ ok=$true; switchedTo=$n; bestEffort=$true }} | ConvertTo-Json -Compress }} catch {{ @{{ ok=$false; bestEffortUnsupported=$true; error=('Best-effort audio device switch failed: ' + $_.Exception.Message) }} | ConvertTo-Json -Compress }}")
        }
        other => return Err(format!("Unsupported audio_control action: {other}")),
    };

    let full_ps = format!("Add-Type -TypeDefinition @'\n{CORE_AUDIO_CS}\n'@; {op_ps}");
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &full_ps])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("CoreAudio execution failed: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    serde_json::from_str::<Value>(&stdout)
        .map_err(|e| format!("Invalid CoreAudio JSON '{stdout}': {e}"))
}

/// System power control (`lock` is Tier 1; `sleep`/`restart`/`shutdown` are Tier 2 click-only).
pub fn system_power_action(action: &str) -> Result<Value, String> {
    let act = action.trim().to_ascii_lowercase();
    match act.as_str() {
        "lock" => unsafe {
            let name: Vec<u16> = "user32.dll\0".encode_utf16().collect();
            let hmod = LoadLibraryW(name.as_ptr());
            if hmod.is_null() {
                return Err("Failed loading user32.dll".into());
            }
            let proc = GetProcAddress(hmod, b"LockWorkStation\0".as_ptr());
            let ok = if !proc.is_null() {
                let func: FnLockWorkStation = std::mem::transmute(proc);
                func() != 0
            } else {
                false
            };
            FreeLibrary(hmod);
            if ok {
                Ok(json!({ "ok": true, "action": "lock" }))
            } else {
                Err("LockWorkStation call failed".into())
            }
        },
        "sleep" => unsafe {
            let name: Vec<u16> = "powrprof.dll\0".encode_utf16().collect();
            let hmod = LoadLibraryW(name.as_ptr());
            if hmod.is_null() {
                return Err("Failed loading powrprof.dll".into());
            }
            let proc = GetProcAddress(hmod, b"SetSuspendState\0".as_ptr());
            let ok = if !proc.is_null() {
                let func: FnSetSuspendState = std::mem::transmute(proc);
                func(0, 0, 0) != 0
            } else {
                false
            };
            FreeLibrary(hmod);
            if ok {
                Ok(json!({ "ok": true, "action": "sleep" }))
            } else {
                Err("SetSuspendState rejected sleep request".into())
            }
        },
        "restart" => {
            let status = Command::new("shutdown.exe")
                .args(["/r", "/t", "5"])
                .creation_flags(0x0800_0000)
                .status()
                .map_err(|e| e.to_string())?;
            if status.success() {
                Ok(json!({ "ok": true, "action": "restart", "delaySeconds": 5 }))
            } else {
                Err("shutdown.exe /r failed".into())
            }
        }
        "shutdown" => {
            let status = Command::new("shutdown.exe")
                .args(["/s", "/t", "5"])
                .creation_flags(0x0800_0000)
                .status()
                .map_err(|e| e.to_string())?;
            if status.success() {
                Ok(json!({ "ok": true, "action": "shutdown", "delaySeconds": 5 }))
            } else {
                Err("shutdown.exe /s failed".into())
            }
        }
        other => Err(format!("Unsupported power action: {other}")),
    }
}

/// Native Windows DDC/CI external monitor brightness (`get` Tier 0, `set` Tier 1) using dynamic `dxva2.dll`.
pub fn monitor_brightness_action(action: &str, level: Option<u32>) -> Result<Value, String> {
    let act = action.trim().to_ascii_lowercase();
    if act != "get" && act != "set" {
        return Err(format!("Unsupported monitor_brightness action '{act}' (expected get|set)"));
    }
    if act == "set" && level.is_none() {
        return Err("level (0-100) is required when action='set'".into());
    }
    let mut hmons: Vec<HMONITOR> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(collect_hmonitors_cb),
            (&mut hmons as *mut Vec<HMONITOR>) as LPARAM,
        );
    }
    if hmons.is_empty() {
        return Err("No active display monitors enumerated".into());
    }

    unsafe {
        let dll_name: Vec<u16> = "dxva2.dll\0".encode_utf16().collect();
        let hdxva = LoadLibraryW(dll_name.as_ptr());
        if hdxva.is_null() {
            return Err("DDC/CI unavailable: dxva2.dll failed to load".into());
        }
        let p_get_num = GetProcAddress(hdxva, b"GetNumberOfPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_get_mons = GetProcAddress(hdxva, b"GetPhysicalMonitorsFromHMONITOR\0".as_ptr());
        let p_get_br = GetProcAddress(hdxva, b"GetMonitorBrightness\0".as_ptr());
        let p_set_br = GetProcAddress(hdxva, b"SetMonitorBrightness\0".as_ptr());
        let p_destroy = GetProcAddress(hdxva, b"DestroyPhysicalMonitors\0".as_ptr());
        if p_get_num.is_null()
            || p_get_mons.is_null()
            || p_get_br.is_null()
            || p_set_br.is_null()
            || p_destroy.is_null()
        {
            FreeLibrary(hdxva);
            return Err("DDC/CI functions missing from dxva2.dll".into());
        }
        let fn_num: FnGetNumberOfPhysicalMonitors = std::mem::transmute(p_get_num);
        let fn_mons: FnGetPhysicalMonitors = std::mem::transmute(p_get_mons);
        let fn_get: FnGetMonitorBrightness = std::mem::transmute(p_get_br);
        let fn_set: FnSetMonitorBrightness = std::mem::transmute(p_set_br);
        let fn_destroy: FnDestroyPhysicalMonitors = std::mem::transmute(p_destroy);

        let mut results = Vec::new();
        for hmon in hmons {
            let mut count = 0u32;
            if fn_num(hmon, &mut count) == 0 || count == 0 {
                continue;
            }
            let mut phys: Vec<PhysicalMonitor> = (0..count)
                .map(|_| PhysicalMonitor {
                    h_physical_monitor: std::ptr::null_mut(),
                    sz_physical_monitor_description: [0u16; 128],
                })
                .collect();
            if fn_mons(hmon, count, phys.as_mut_ptr()) == 0 {
                continue;
            }
            for pm in &phys {
                let len = pm
                    .sz_physical_monitor_description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(128);
                let desc = String::from_utf16_lossy(&pm.sz_physical_monitor_description[..len]);
                let (mut min_v, mut cur_v, mut max_v) = (0u32, 0u32, 0u32);
                if fn_get(pm.h_physical_monitor, &mut min_v, &mut cur_v, &mut max_v) != 0 {
                    if act == "set" {
                        let req = level.unwrap_or(cur_v).clamp(0, 100);
                        let target = if max_v > min_v {
                            min_v + ((max_v - min_v) * req) / 100
                        } else {
                            req
                        };
                        let set_ok = fn_set(pm.h_physical_monitor, target) != 0;
                        results.push(json!({
                            "description": desc,
                            "supported": true,
                            "previous": cur_v,
                            "current": target,
                            "min": min_v,
                            "max": max_v,
                            "updated": set_ok
                        }));
                    } else {
                        results.push(json!({
                            "description": desc,
                            "supported": true,
                            "current": cur_v,
                            "min": min_v,
                            "max": max_v
                        }));
                    }
                }
            }
            fn_destroy(count, phys.as_ptr());
        }
        FreeLibrary(hdxva);

        if results.is_empty() {
            return Ok(json!({
                "ok": false,
                "supported": false,
                "error": "No connected monitor reported DDC/CI brightness support"
            }));
        }
        Ok(json!({
            "ok": true,
            "supported": true,
            "monitors": results
        }))
    }
}

/// Applies safe live-reloadable UX settings on `AppConfig`. Hard-refuses any attempt to modify
/// safety, privacy, tiers, Gemini-allowed permissions, secrets, autostart, or Google links.
pub fn apply_safe_ux_settings(cfg: &mut AppConfig, args: &Value) -> Result<Vec<String>, String> {
    let Some(obj) = args.as_object() else {
        return Err("update_jarvis_settings requires a JSON object of settings".into());
    };
    let forbidden_prefixes = [
        "relaxed_tier",
        "relaxedtier",
        "gemini_allow",
        "geminiallow",
        "google_gemini",
        "googlegemini",
        "api_key",
        "apikey",
        "google_",
        "github_",
        "stream_deck",
        "streamdeck",
        "autostart",
        "start_with_windows",
        "startwithwindows",
        "launch_at_login",
        "launchatlogin",
        "start_minimized",
        "privacy",
        "safety",
        "tier",
        "token",
        "secret",
    ];
    for k in obj.keys() {
        let low = k.trim().to_ascii_lowercase();
        if forbidden_prefixes.iter().any(|p| low.contains(p)) {
            return Err(format!(
                "Security policy: '{k}' controls safety, privacy, secrets, autostart, or cloud permissions and can only be changed by clicking in Settings."
            ));
        }
    }

    let mut changed = Vec::new();
    for (k, v) in obj {
        match k.trim().to_ascii_lowercase().as_str() {
            "theme" => {
                if let Some(s) = v.as_str() {
                    let norm = match s.trim().to_ascii_lowercase().as_str() {
                        "dark" => "dark",
                        "light" => "light",
                        other => return Err(format!("Unsupported theme '{other}' (expected 'light' or 'dark')")),
                    };
                    cfg.theme = norm.to_string();
                    changed.push(format!("theme={norm}"));
                }
            }
            "tts_speed" | "ttsspeed" | "voice_speed" | "voicespeed" => {
                if let Some(f) = v.as_f64() {
                    let clamped = (f as f32).clamp(0.6, 1.8);
                    cfg.tts_speed = clamped;
                    changed.push(format!("tts_speed={clamped:.2}"));
                }
            }
            "tts_voice" | "ttsvoice" | "voice" => {
                if let Some(s) = v.as_str() {
                    let clean = s.trim();
                    if !clean.is_empty() {
                        cfg.gemini_voice = clean.to_string();
                        changed.push(format!("gemini_voice={clean}"));
                    }
                }
            }
            "volume" | "tts_volume" | "ttsvolume" => {
                if let Some(f) = v.as_f64() {
                    let norm = if f > 1.5 { (f / 100.0) as f32 } else { f as f32 };
                    cfg.tts_volume = norm.clamp(0.05, 1.5);
                    changed.push(format!("tts_volume={:.2}", cfg.tts_volume));
                }
            }
            "wake_sensitivity" | "wakesensitivity" | "wake_threshold" => {
                if let Some(f) = v.as_f64() {
                    cfg.wake_sensitivity = (f as f32).clamp(0.15, 0.95);
                    changed.push(format!("wake_sensitivity={:.2}", cfg.wake_sensitivity));
                }
            }
            "sleep_timeout_secs" | "sleeptimeoutsecs" | "sleep_gpu_grace_minutes" => {
                if let Some(u) = v.as_u64() {
                    let mins = if k.to_ascii_lowercase().contains("minutes") {
                        (u as u32).clamp(1, 180)
                    } else {
                        ((u as u32) / 60).clamp(1, 180)
                    };
                    cfg.sleep_gpu_grace_minutes = mins;
                    changed.push(format!("sleep_gpu_grace_minutes={mins}"));
                }
            }
            "follow_up_timeout_secs" | "followuptimeoutsecs" | "discussion_followup_sec" => {
                if let Some(u) = v.as_u64() {
                    cfg.discussion_followup_sec = (u as u32).clamp(0, 30);
                    changed.push(format!("discussion_followup_sec={}", cfg.discussion_followup_sec));
                }
            }
            "thinking_mode" | "thinkingmode" => {
                if let Some(s) = v.as_str() {
                    let norm = match s.trim().to_ascii_lowercase().as_str() {
                        "on" | "off" | "auto" => s.trim().to_ascii_lowercase(),
                        other => return Err(format!("Unsupported thinking_mode '{other}'")),
                    };
                    cfg.thinking_mode = norm.clone();
                    changed.push(format!("thinking_mode={norm}"));
                }
            }
            "persona_humor" | "personahumor" | "custom_instructions" => {
                if let Some(s) = v.as_str() {
                    cfg.custom_instructions = s.trim().chars().take(400).collect();
                    changed.push("custom_instructions".into());
                }
            }
            "response_sync_mode" | "responsesyncmode" => {
                if let Some(s) = v.as_str() {
                    let norm = match s.trim().to_ascii_lowercase().as_str() {
                        "stream_immediate" | "immediate" => "stream_immediate",
                        "sync_voice" | "sync" => "sync_voice",
                        other => return Err(format!("Unsupported response_sync_mode '{other}'")),
                    };
                    cfg.response_sync_mode = norm.to_string();
                    changed.push(format!("response_sync_mode={norm}"));
                }
            }
            "goodbye_signoff_enabled" | "goodbyesignoffenabled" => {
                if let Some(b) = v.as_bool() {
                    cfg.goodbye_signoff_enabled = b;
                    changed.push(format!("goodbye_signoff_enabled={b}"));
                }
            }
            "hotkey" | "toggle_shortcut" | "wake_hotkey" => {
                if let Some(s) = v.as_str() {
                    let norm = s.trim().to_string();
                    let bindings = HotkeyBindings {
                        enabled: cfg.hotkey_enabled,
                        toggle: norm.clone(),
                        voice: cfg.voice_shortcut.clone(),
                        kill: cfg.kill_switch_shortcut.clone(),
                    };
                    validate_hotkey_bindings(&bindings)?;
                    cfg.toggle_shortcut = norm.clone();
                    changed.push(format!("toggle_shortcut={norm}"));
                }
            }
            other => {
                return Err(format!("Unknown or non-voice-editable setting '{other}'"));
            }
        }
    }
    if changed.is_empty() {
        return Err("No valid safe settings provided".into());
    }
    Ok(changed)
}
