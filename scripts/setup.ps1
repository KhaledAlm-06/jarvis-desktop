<#
.SYNOPSIS
  Downloads and SHA-256-verifies third-party local voice models required by J.A.R.V.I.S. v5
  into %APPDATA%\jarvis-v5\ so the Git repository never redistributes large binary weights.
.NOTES
  openWakeWord pre-trained weights carry CC BY-NC-SA 4.0 (non-commercial) terms; see THIRD_PARTY.md.
#>
param(
  [string]$DataDir = $(Join-Path $env:APPDATA "jarvis-v5"),
  [switch]$Force
)

$ErrorActionPreference = "Stop"

$Assets = @(
  @{
    RelPath = "models\whisper\ggml-small.en-q5_1.bin"
    Url     = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.en-q5_1.bin"
    Sha256  = "bfdff4894dcb76bbf647d56263ea2a96645423f1669176f4844a1bf8e478ad30"
    License = "MIT (whisper.cpp)"
  },
  @{
    RelPath = "models\vad\silero_vad.onnx"
    Url     = "https://github.com/snakers4/silero-vad/raw/master/src/silero_vad/data/silero_vad.onnx"
    Sha256  = "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31"
    License = "MIT (Silero VAD)"
  },
  @{
    RelPath = "models\wakeword\melspectrogram.onnx"
    Url     = "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/melspectrogram.onnx"
    Sha256  = "ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f"
    License = "CC BY-NC-SA 4.0 (openWakeWord)"
  },
  @{
    RelPath = "models\wakeword\embedding_model.onnx"
    Url     = "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/embedding_model.onnx"
    Sha256  = "70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f"
    License = "CC BY-NC-SA 4.0 (openWakeWord)"
  },
  @{
    RelPath = "models\wakeword\hey_jarvis_v0.1.onnx"
    Url     = "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/hey_jarvis_v0.1.onnx"
    Sha256  = "94a13cfe60075b132f6a472e7e462e8123ee70861bc3fb58434a73712ee0d2cb"
    License = "CC BY-NC-SA 4.0 (openWakeWord — non-commercial)"
  },
  @{
    RelPath = "models\kokoro\model.onnx"
    Url     = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2"
    Sha256  = "b40f62b166ac8164b0627ef48a0b358eda0985e272fb03ef5252e7206305da11"
    License = "Apache-2.0 (Kokoro v1.0)"
    ArchiveMember = "kokoro-multi-lang-v1_0/model.onnx"
  },
  @{
    RelPath = "models\kokoro\voices.bin"
    Url     = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2"
    Sha256  = "1c5a5b983d3d50d8586d437a51f3faa2da7919ce76a013c081e65671a3447c29"
    License = "Apache-2.0 (Kokoro v1.0)"
    ArchiveMember = "kokoro-multi-lang-v1_0/voices.bin"
  },
  @{
    RelPath = "models\kokoro\lexicon-gb-en.txt"
    Url     = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2"
    Sha256  = "c4cbb37316f62210dff52718a7afcaae24f50c032cc75ab47ae67b831d1049e7"
    License = "Apache-2.0 (Kokoro v1.0)"
    ArchiveMember = "kokoro-multi-lang-v1_0/lexicon-gb-en.txt"
  },
  @{
    RelPath = "models\kokoro\lexicon-us-en.txt"
    Url     = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2"
    Sha256  = "7daaab53a181be9885b853a8582bf1838186317e5dadacbcef9c426d6fa0da14"
    License = "Apache-2.0 (Kokoro v1.0)"
    ArchiveMember = "kokoro-multi-lang-v1_0/lexicon-us-en.txt"
  }
)

Write-Host "J.A.R.V.I.S. v5 Model Setup -> $DataDir"
Write-Host "Notice: openWakeWord weights are CC BY-NC-SA 4.0 (non-commercial). See THIRD_PARTY.md."

$kokoroArchive = Join-Path $env:TEMP "jarvis-kokoro-v1_0.tar.bz2"
$kokoroExtracted = Join-Path $env:TEMP "jarvis-kokoro-extract"

foreach ($item in $Assets) {
  $dest = Join-Path $DataDir $item.RelPath
  $parent = Split-Path -Parent $dest
  if (-not (Test-Path $parent)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }

  if ((Test-Path $dest) -and (-not $Force)) {
    $curHash = (Get-FileHash $dest -Algorithm SHA256).Hash.ToLower()
    if ($curHash -eq $item.Sha256) {
      Write-Host "[OK] Verified existing $($item.RelPath)"
      continue
    }
    Write-Warning "Checksum mismatch on existing $($item.RelPath); re-downloading..."
  }

  if ($item.ContainsKey("ArchiveMember")) {
    if (-not (Test-Path $kokoroArchive)) {
      Write-Host "[DL] Fetching Kokoro v1.0 bundle..."
      Invoke-WebRequest -Uri $item.Url -OutFile $kokoroArchive -UseBasicParsing
    }
    if (-not (Test-Path $kokoroExtracted)) {
      New-Item -ItemType Directory -Path $kokoroExtracted -Force | Out-Null
      tar -xjf $kokoroArchive -C $kokoroExtracted
    }
    $srcMember = Join-Path $kokoroExtracted $item.ArchiveMember
    Copy-Item -Path $srcMember -Destination $dest -Force
  } else {
    Write-Host "[DL] $($item.RelPath) ($($item.License))..."
    Invoke-WebRequest -Uri $item.Url -OutFile $dest -UseBasicParsing
  }

  $gotHash = (Get-FileHash $dest -Algorithm SHA256).Hash.ToLower()
  if ($gotHash -ne $item.Sha256) {
    Remove-Item -Path $dest -Force -ErrorAction SilentlyContinue
    throw "SHA-256 verification FAILED for $($item.RelPath)! Expected $($item.Sha256), got $gotHash"
  }
  Write-Host "[PASS] $($item.RelPath) verified ($gotHash)"
}

if (Test-Path $kokoroExtracted) { Remove-Item $kokoroExtracted -Recurse -Force -ErrorAction SilentlyContinue }
if (Test-Path $kokoroArchive) { Remove-Item $kokoroArchive -Force -ErrorAction SilentlyContinue }
Write-Host "Setup complete. Ensure whisper-server.exe, onnxruntime.dll, and sherpa-onnx-c-api.dll are placed in %APPDATA%\jarvis-v5\bin or exe folder."
