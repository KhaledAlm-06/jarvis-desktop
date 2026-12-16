$ErrorActionPreference = 'Stop'
$RepoRoot = Split-Path -Parent $PSScriptRoot
$Edge = @("C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", "C:\Program Files\Microsoft\Edge\Application\msedge.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $Edge) { throw "Microsoft Edge not found for screenshot capture." }

$OutDir = Join-Path $RepoRoot 'docs\screenshots'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$ScratchHtml = Join-Path $RepoRoot 'ui\_screenshot_preview.html'
$BaseHtml = [System.IO.File]::ReadAllText((Join-Path $RepoRoot 'ui\index.html'), [System.Text.Encoding]::UTF8)

$States = @(
  @{
    Name = 'hud-idle'
    Script = @"
document.getElementById('state-badge').textContent = 'Idle';
document.getElementById('brain-badge').textContent = 'Gemini';
document.getElementById('tts-badge').textContent = 'Gemini Voice';
document.documentElement.style.setProperty('--orb-color', '#7A5C38');
document.getElementById('chat-scroll').innerHTML = '<div class="msg user">Good afternoon, Jarvis. What is on my schedule?</div><div class="msg assistant"><div class="msg-meta"><span>J.A.R.V.I.S.</span><span>Gemini</span></div><div class="msg-body">Good afternoon. You have a Design Sync at 2:00 PM and two open tasks ready for your review.</div></div>';
"@
  },
  @{
    Name = 'hud-listening'
    Script = @"
document.getElementById('state-badge').textContent = 'Listening';
document.getElementById('orb-wrap').classList.add('working');
document.documentElement.style.setProperty('--orb-color', '#D97706');
document.documentElement.style.setProperty('--ring-scale', '1.16');
document.getElementById('btn-stop').classList.remove('hidden');
document.getElementById('partial-strip').classList.remove('hidden');
document.getElementById('partial-strip').textContent = 'Listening: Hey Jarvis, check system diagnostics and...';
"@
  },
  @{
    Name = 'hud-thinking'
    Script = @"
document.getElementById('state-badge').textContent = 'Thinking';
document.getElementById('brain-badge').textContent = 'Ollama';
document.getElementById('orb-wrap').classList.add('working');
document.documentElement.style.setProperty('--orb-color', '#0284C7');
document.getElementById('btn-stop').classList.remove('hidden');
document.getElementById('chat-scroll').innerHTML = '<div class="msg user">Summarize my recent Rust build and check disk space.</div><div class="msg assistant"><div class="msg-meta"><span>J.A.R.V.I.S.</span><span>Ollama</span></div><div class="msg-body">Checking storage capacity and recent logs...</div></div>';
"@
  },
  @{
    Name = 'hud-speaking-tools'
    Script = @"
document.getElementById('state-badge').textContent = 'Speaking';
document.getElementById('orb-wrap').classList.add('working');
document.documentElement.style.setProperty('--orb-color', '#15803D');
document.getElementById('btn-stop').classList.remove('hidden');
document.getElementById('chat-scroll').innerHTML = '<div class="msg user">Check system telemetry and draft a quick PowerShell check.</div><div class="msg assistant"><div class="msg-meta"><span>J.A.R.V.I.S.</span><span>Ollama</span></div><details class="tool-chips" open><summary>Tool calls</summary><div class="chip-list"><span class="tool-chip">✓ get_system_info</span><span class="tool-chip">✓ list_timers</span></div></details><div class="msg-body">All 32 GB of memory and 12 CPU threads are running comfortably.<div class="code-card"><div class="code-card-head"><span>powershell</span><button class="copy-btn">Copy</button></div><pre>Get-CimInstance Win32_LogicalDisk | Select-Object DeviceID, FreeSpace</pre></div></div></div>';
"@
  },
  @{
    Name = 'hud-confirm-tier2'
    Script = @"
document.getElementById('state-badge').textContent = 'Awaiting Confirmation';
document.getElementById('tone-badge').classList.remove('hidden');
document.documentElement.style.setProperty('--orb-color', '#EA580C');
document.getElementById('btn-stop').classList.remove('hidden');
document.getElementById('confirm-card').classList.remove('hidden');
document.getElementById('confirm-title').textContent = 'Confirm: send_email';
document.getElementById('confirm-target').textContent = 'To: colleague@example.com | Subject: Quarterly Sync Follow-Up';
document.getElementById('confirm-risks').textContent = 'External email transmission requires explicit click or Ctrl+Y approval.';
"@
  },
  @{
    Name = 'hud-settings'
    Script = @"
document.getElementById('chat-view').classList.add('hidden');
document.getElementById('settings-view').classList.remove('hidden');
document.querySelectorAll('.nav-tab').forEach(b => b.classList.toggle('active', b.dataset.tab === 'voice'));
document.querySelectorAll('.tab-pane').forEach(p => p.classList.toggle('hidden', p.dataset.tab !== 'voice'));
document.getElementById('cfg-micDeviceName').innerHTML = '<option>USB Studio Microphone</option>';
document.getElementById('cfg-speakerDeviceName').innerHTML = '<option>Desktop Speakers (48 kHz Stereo)</option>';
document.getElementById('cfg-ttsVoiceUnified').innerHTML = '<option>Algieba — Smooth, warm, understated poise</option>';
document.getElementById('voice-db-label').textContent = '-28.4 dB';
document.getElementById('voice-db-fill').style.width = '52%';
"@
  }
)

try {
  $ErrorActionPreference = 'Continue'
  foreach ($s in $States) {
    $inject = "<script>window.addEventListener('DOMContentLoaded', () => { try { $($s.Script) } catch(e) {} });</script></body>"
    $html = $BaseHtml -replace '<script src="app\.js"></script>\s*</body>', $inject
    [System.IO.File]::WriteAllText($ScratchHtml, $html, [System.Text.Encoding]::UTF8)
    $png = Join-Path $OutDir "$($s.Name).png"
    $uri = ([System.Uri]$ScratchHtml).AbsoluteUri
    $p = Start-Process -FilePath $Edge -ArgumentList @('--headless', '--disable-gpu', '--hide-scrollbars', '--window-size=800,540', "--screenshot=$png", "$uri") -Wait -PassThru -WindowStyle Hidden
    if ((Test-Path $png) -and $p.ExitCode -eq 0) {
      Write-Output "Captured $png ($((Get-Item $png).Length) bytes)"
    } else {
      Write-Warning "Failed to capture $png"
    }
  }
} finally {
  Remove-Item $ScratchHtml -Force -ErrorAction SilentlyContinue
}
