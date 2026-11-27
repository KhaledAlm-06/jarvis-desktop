import { spawn } from 'node:child_process';

export type MediaAction =
  | 'play_pause'
  | 'next_track'
  | 'prev_track'
  | 'stop_media'
  | 'volume_mute'
  | 'volume_up'
  | 'volume_down';

export type WindowAction = 'list' | 'focus' | 'minimize' | 'maximize' | 'close';

export interface WindowSummary {
  pid: number;
  processName: string;
  title: string;
}

export interface NowPlayingInfo {
  ok: boolean;
  active: boolean;
  app?: string;
  title?: string;
  artist?: string;
  album?: string;
  status?: string;
  error?: string;
}

export interface DesktopAdapter {
  controlMediaAndVolume(action: MediaAction, steps?: number): Promise<{ ok: boolean; message?: string; error?: string }>;
  launchWindowsApp(appName: string, args?: string): Promise<{ ok: boolean; launched?: string; error?: string }>;
  manageWindows(
    action: WindowAction,
    query?: string,
  ): Promise<{ ok: boolean; windows?: WindowSummary[]; message?: string; error?: string }>;
  getNowPlaying(): Promise<NowPlayingInfo>;
}

const MEDIA_VK_MAP: Record<MediaAction, number> = {
  volume_mute: 0xad,
  volume_down: 0xae,
  volume_up: 0xaf,
  next_track: 0xb0,
  prev_track: 0xb1,
  stop_media: 0xb2,
  play_pause: 0xb3,
};

const APP_ALIASES: Record<string, { target: string; isUri?: boolean }> = {
  spotify: { target: 'Spotify' },
  'apple music': { target: 'music:', isUri: true },
  music: { target: 'music:', isUri: true },
  chrome: { target: 'chrome' },
  'google chrome': { target: 'chrome' },
  edge: { target: 'msedge' },
  'microsoft edge': { target: 'msedge' },
  firefox: { target: 'firefox' },
  vscode: { target: 'code' },
  'vs code': { target: 'code' },
  code: { target: 'code' },
  discord: { target: 'Discord' },
  steam: { target: 'Steam' },
  notepad: { target: 'notepad' },
  calc: { target: 'calc' },
  calculator: { target: 'calc' },
  explorer: { target: 'explorer' },
  'file explorer': { target: 'explorer' },
  terminal: { target: 'wt' },
  'windows terminal': { target: 'wt' },
  wt: { target: 'wt' },
  powershell: { target: 'powershell' },
  settings: { target: 'ms-settings:', isUri: true },
  taskmgr: { target: 'taskmgr' },
  'task manager': { target: 'taskmgr' },
  paint: { target: 'mspaint' },
  mspaint: { target: 'mspaint' },
  word: { target: 'winword' },
  excel: { target: 'excel' },
  outlook: { target: 'outlook' },
  snipping: { target: 'ms-screenclip:', isUri: true },
};

function spawnDetachedProcess(command: string, args: string[] = []): void {
  const child = spawn(command, args, {
    detached: true,
    stdio: 'ignore',
    windowsHide: true,
  });
  child.on('error', () => {});
  child.unref();
}

function psSingleQuote(value: string): string {
  return `'${value.replace(/'/g, "''")}'`;
}

function runPowerShellEncoded(
  script: string,
  timeoutMs = 10_000,
): Promise<{ exitCode: number | null; stdout: string; stderr: string }> {
  return new Promise((resolve) => {
    const encoded = Buffer.from(script, 'utf16le').toString('base64');
    const child = spawn(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-EncodedCommand', encoded],
      { windowsHide: true },
    );

    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => child.kill(), timeoutMs);

    child.stdout.on('data', (chunk: Buffer) => {
      stdout += chunk.toString('utf8');
    });
    child.stderr.on('data', (chunk: Buffer) => {
      stderr += chunk.toString('utf8');
    });
    child.on('error', (err) => {
      clearTimeout(timer);
      resolve({ exitCode: -1, stdout, stderr: err.message });
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ exitCode: code, stdout: stdout.trim(), stderr: stderr.trim() });
    });
  });
}

export class WindowsDesktopAdapter implements DesktopAdapter {
  async controlMediaAndVolume(
    action: MediaAction,
    steps = 3,
  ): Promise<{ ok: boolean; message?: string; error?: string }> {
    const vk = MEDIA_VK_MAP[action];
    if (!vk) {
      return { ok: false, error: `Unknown media action: ${action}` };
    }
    const repeat =
      action === 'volume_up' || action === 'volume_down'
        ? Math.min(Math.max(Math.round(steps), 1), 25)
        : 1;

    const script = `
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class JarvisMediaKey {
  [DllImport("user32.dll")]
  public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);
}
"@
for ($i = 0; $i -lt ${repeat}; $i++) {
  [JarvisMediaKey]::keybd_event(${vk}, 0, 0, [UIntPtr]::Zero)
  [JarvisMediaKey]::keybd_event(${vk}, 0, 2, [UIntPtr]::Zero)
  if (${repeat} -gt 1) { Start-Sleep -Milliseconds 30 }
}
`;
    const res = await runPowerShellEncoded(script, 6000);
    if (res.exitCode !== 0) {
      return { ok: false, error: res.stderr || 'Failed to send media key event.' };
    }
    return { ok: true, message: `Executed ${action}${repeat > 1 ? ` (${repeat} steps)` : ''}.` };
  }

  async launchWindowsApp(
    appName: string,
    args?: string,
  ): Promise<{ ok: boolean; launched?: string; error?: string }> {
    const cleaned = appName.trim();
    if (!cleaned) {
      return { ok: false, error: 'Application name cannot be empty.' };
    }

    const alias = APP_ALIASES[cleaned.toLowerCase()];
    const target = alias?.target ?? cleaned;

    if (alias?.isUri) {
      spawnDetachedProcess('explorer.exe', [target]);
      return { ok: true, launched: target };
    }

    const resolveScript = `
$ProgressPreference = 'SilentlyContinue'
$target = ${psSingleQuote(target)}
$search = ${psSingleQuote(cleaned)}

$cmd = Get-Command $target -ErrorAction SilentlyContinue | Where-Object { $_.CommandType -eq 'Application' } | Select-Object -First 1
if ($cmd -and $cmd.Source) {
  [PSCustomObject]@{ kind = 'exe'; value = $cmd.Source; name = $cmd.Name } | ConvertTo-Json -Compress
  exit 0
}

$apps = @(Get-StartApps)
$exact = $apps | Where-Object { $_.Name -ieq $search -or $_.Name -ieq $target } | Select-Object -First 1
if (-not $exact) {
  $exact = $apps | Where-Object { $_.Name -ilike "$search*" } | Select-Object -First 1
}
if (-not $exact) {
  $exact = $apps | Where-Object { $_.Name -ilike "*$search*" } | Select-Object -First 1
}
if ($exact) {
  [PSCustomObject]@{ kind = 'appid'; value = $exact.AppID; name = $exact.Name } | ConvertTo-Json -Compress
  exit 0
}

foreach ($hive in @('HKCU', 'HKLM')) {
  $regPath = "$hive\`:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\$target.exe"
  $item = Get-ItemProperty $regPath -ErrorAction SilentlyContinue
  if ($item -and $item.'(default)') {
    [PSCustomObject]@{ kind = 'exe'; value = $item.'(default)'; name = $target } | ConvertTo-Json -Compress
    exit 0
  }
}

Write-Output '{"kind":"not_found"}'
`;

    const res = await runPowerShellEncoded(resolveScript, 7000);
    const jsonLine = res.stdout.split(/\r?\n/).find((l) => l.trim().startsWith('{'));
    if (jsonLine) {
      try {
        const resolved = JSON.parse(jsonLine) as { kind: string; value?: string; name?: string };
        if (resolved.kind === 'appid' && resolved.value) {
          spawnDetachedProcess('explorer.exe', [`shell:AppsFolder\\${resolved.value}`]);
          return { ok: true, launched: resolved.name || cleaned };
        }
        if (resolved.kind === 'exe' && resolved.value) {
          const parsedArgs = args?.trim() ? [args.trim()] : [];
          spawnDetachedProcess(resolved.value, parsedArgs);
          return { ok: true, launched: resolved.name || resolved.value };
        }
      } catch {
        // Fall through to error
      }
    }

    return { ok: false, error: `Could not find application "${cleaned}" on this PC.` };
  }

  async manageWindows(
    action: WindowAction,
    query?: string,
  ): Promise<{ ok: boolean; windows?: WindowSummary[]; message?: string; error?: string }> {
    if (action === 'list') {
      const script = `
$wins = @(Get-Process | Where-Object { $_.MainWindowTitle -and $_.MainWindowHandle -ne 0 } |
  Select-Object @{N='pid';E={$_.Id}}, @{N='processName';E={$_.ProcessName}}, @{N='title';E={$_.MainWindowTitle}})
$wins | ConvertTo-Json -Compress
`;
      const res = await runPowerShellEncoded(script, 6000);
      if (res.exitCode !== 0) {
        return { ok: false, error: res.stderr || 'Failed to list open windows.' };
      }
      if (!res.stdout) {
        return { ok: true, windows: [] };
      }
      try {
        const parsed = JSON.parse(res.stdout) as WindowSummary | WindowSummary[];
        const windows = Array.isArray(parsed) ? parsed : [parsed];
        return { ok: true, windows };
      } catch {
        return { ok: false, error: 'Failed to parse window list.' };
      }
    }

    const q = (query ?? '').trim();
    if (!q) {
      return { ok: false, error: `A window/app query is required for action "${action}".` };
    }

    const quotedQuery = psSingleQuote(q);

    if (action === 'close') {
      const script = `
$q = ${quotedQuery}
$p = Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and ($_.ProcessName -like "*$q*" -or $_.MainWindowTitle -like "*$q*") } | Select-Object -First 1
if (-not $p) { Write-Error "No matching window found for: $q"; exit 1 }
$closed = $p.CloseMainWindow()
Write-Output ("CLOSED:" + $p.ProcessName + " - " + $p.MainWindowTitle)
`;
      const res = await runPowerShellEncoded(script, 6000);
      if (res.exitCode !== 0) {
        return { ok: false, error: res.stderr || `No matching window found for "${q}".` };
      }
      return { ok: true, message: res.stdout.replace(/^CLOSED:/, '').trim() };
    }

    const swCode = action === 'minimize' ? 6 : action === 'maximize' ? 3 : 9; // SW_RESTORE = 9
    const focusLine = action === 'focus' ? '[void][JarvisWin]::SetForegroundWindow($p.MainWindowHandle)' : '';
    const script = `
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class JarvisWin {
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
}
"@
$q = ${quotedQuery}
$p = Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and ($_.ProcessName -like "*$q*" -or $_.MainWindowTitle -like "*$q*") } | Select-Object -First 1
if (-not $p) { Write-Error "No matching window found for: $q"; exit 1 }
[void][JarvisWin]::ShowWindow($p.MainWindowHandle, ${swCode})
${focusLine}
Write-Output ($p.ProcessName + " - " + $p.MainWindowTitle)
`;
    const res = await runPowerShellEncoded(script, 6000);
    if (res.exitCode !== 0) {
      return { ok: false, error: res.stderr || `No matching window found for "${q}".` };
    }
    return { ok: true, message: `${action}: ${res.stdout}` };
  }

  async getNowPlaying(): Promise<NowPlayingInfo> {
    const script = `
$ProgressPreference = 'SilentlyContinue'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation\`1' })[0]
Function Await($WinRtTask, $ResultType) {
  $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
  $netTask = $asTask.Invoke($null, @($WinRtTask))
  $netTask.Wait(-1) | Out-Null
  $netTask.Result
}
[Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager,Windows.Media.Control,ContentType=WindowsRuntime] | Out-Null
$mgr = Await ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])
$session = $mgr.GetCurrentSession()
if ($session) {
  $props = Await ($session.TryGetMediaPropertiesAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionMediaProperties])
  $pb = $session.GetPlaybackInfo()
  [PSCustomObject]@{
    ok = $true
    active = $true
    app = $session.SourceAppUserModelId
    title = $props.Title
    artist = $props.Artist
    album = $props.AlbumTitle
    status = $pb.PlaybackStatus.ToString()
  } | ConvertTo-Json -Compress
} else {
  Write-Output '{"ok":true,"active":false}'
}
`;
    const res = await runPowerShellEncoded(script, 7000);
    if (res.exitCode !== 0 || !res.stdout) {
      return { ok: false, active: false, error: res.stderr || 'Could not query media playback state.' };
    }
    try {
      const jsonLine = res.stdout.split(/\r?\n/).find((l) => l.trim().startsWith('{')) ?? res.stdout;
      return JSON.parse(jsonLine) as NowPlayingInfo;
    } catch {
      return { ok: false, active: false, error: 'Failed to parse SMTC media response.' };
    }
  }
}
