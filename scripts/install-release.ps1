param(
  [switch]$SkipShortcut,
  [switch]$SkipStreamDockPlugin
)

$ErrorActionPreference = 'Stop'
$RepoRoot = Split-Path -Parent $PSScriptRoot
$InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\Jarvis'
$ReleaseDir = Join-Path $RepoRoot 'target\release'
$ExeSrc = Join-Path $ReleaseDir 'jarvis-v5.exe'
$WebViewDllSrc = Join-Path $ReleaseDir 'WebView2Loader.dll'

if (-not (Test-Path $ExeSrc)) {
  throw "Release binary not found at $ExeSrc. Run 'cargo build --release' first."
}

# Stop running jarvis-v5 cleanly before updating binary
Get-Process -Name 'jarvis-v5' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item -Path $ExeSrc -Destination (Join-Path $InstallDir 'jarvis-v5.exe') -Force
if (Test-Path $WebViewDllSrc) {
  Copy-Item -Path $WebViewDllSrc -Destination (Join-Path $InstallDir 'WebView2Loader.dll') -Force
}

$InstalledExe = Join-Path $InstallDir 'jarvis-v5.exe'
Write-Output "Installed release binary to $InstalledExe"

if (-not $SkipShortcut) {
  $StartMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
  $LnkPath = Join-Path $StartMenuDir 'J.A.R.V.I.S. v5.lnk'
  $Wsh = New-Object -ComObject WScript.Shell
  $Sc = $Wsh.CreateShortcut($LnkPath)
  $Sc.TargetPath = $InstalledExe
  $Sc.WorkingDirectory = $InstallDir
  $IconSrc = Join-Path $RepoRoot 'icons\icon.ico'
  if (Test-Path $IconSrc) {
    $IconDst = Join-Path $InstallDir 'jarvis.ico'
    Copy-Item -Path $IconSrc -Destination $IconDst -Force
    $Sc.IconLocation = $IconDst
  } else {
    $Sc.IconLocation = "$InstalledExe,0"
  }
  $Sc.Description = 'J.A.R.V.I.S. v5 Native Desktop Assistant'
  $Sc.Save()
  Write-Output "Created Start Menu shortcut: $LnkPath"
}

if (-not $SkipStreamDockPlugin) {
  $PluginSrc = Join-Path $RepoRoot 'streamdock-plugin\com.jarvis.desktop.sdPlugin'
  $HotSpotPlugins = Join-Path $env:APPDATA 'HotSpot\StreamDock\plugins'
  $PluginDst = Join-Path $HotSpotPlugins 'com.jarvis.desktop.sdPlugin'
  if ((Test-Path $PluginSrc) -and (Test-Path $HotSpotPlugins)) {
    $BackupRoot = Join-Path $env:APPDATA 'jarvis-v5\backups\streamdock-plugin-backup'
    if (Test-Path $PluginDst) {
      $Stamp = Get-Date -Format 'yyyyMMddTHHmmss'
      $BackupDir = Join-Path $BackupRoot $Stamp
      New-Item -ItemType Directory -Force -Path $BackupDir | Out-Null
      Copy-Item -Path $PluginDst -Destination $BackupDir -Recurse -Force
      Write-Output "Backed up existing Stream Dock plugin to $BackupDir"
    }
    Copy-Item -Path $PluginSrc -Destination $HotSpotPlugins -Recurse -Force
    Write-Output "Updated Stream Dock plugin at $PluginDst"
  }
}
