# J.A.R.V.I.S. v5 — Native Windows Desktop AI Assistant

> **Built with Google Antigravity using Gemini**

A fast, lean, privacy-partitioned Windows desktop AI assistant written in **Rust + Tauri v2** (system WebView2, zero Electron/Node runtime bloat), combining **local Ollama inference** (`gemma-4-26B-A4B-Heretic` w/ local vision & CPU-only voice pipeline) with **Gemini** (Google Cloud APIs, Search, Calendar, Tasks, Gmail, Contacts, Drive, and natural `Algieba` TTS voice with automatic offline Kokoro fallback).

---

## Screenshots

| Idle HUD | Listening | Thinking |
|---|---|---|
| ![Idle](docs/screenshots/hud-idle.png) | ![Listening](docs/screenshots/hud-listening.png) | ![Thinking](docs/screenshots/hud-thinking.png) |

| Speaking & Tool Chips | Tier-2 Confirmation Gate | Tabbed Settings |
|---|---|---|
| ![Speaking](docs/screenshots/hud-speaking-tools.png) | ![Confirm](docs/screenshots/hud-confirm-tier2.png) | ![Settings](docs/screenshots/hud-settings.png) |

---

## Key Capabilities
- **Hybrid Dual-Brain Architecture ("One Jarvis")**: Zero-load deterministic router routes conversation, web search, Calendar, Tasks, and external APIs to **Gemini**, and local files, PowerShell, CoreAudio, Windows control, screen vision, DDC/CI brightness, and crash logs to **local Ollama** — sharing one canonical SQLite store (`memories` + `conversation_turns`) with tier-filtered projections (`cloud_safe`, `sanitized_summary`, `local_private`).
- **Voice Pipeline (0 MB VRAM Contention)**: Always-on wake word (`openWakeWord` ONNX), `Silero VAD`, `whisper.cpp` (`whisper-server.exe` sliding partial STT), pure-Rust WebRTC AEC3 (`sonora-aec3`, opt-in), and Gemini Studio TTS (`gemini-3.8-flash-tts` -> `flash-lite-tts` -> `2.5-flash-preview-tts` -> CPU `Kokoro-82M` fallback) with **speech-synchronized UI text reveal** and **Bluetooth HFP downgrade protection**.
- **Deterministic Code-Enforced Safety (Crucial for Abliterated Local Models)**:
  - **Tier 0 (Read-Only)**: file/grep search, SMTC now playing, CoreAudio get/list, DDC/CI get, non-elevated crash log diagnostics.
  - **Tier 1 (Reversible)**: timestamped file edit backups + Recycle Bin deletes (`SHFileOperationW`), app launches, window snapping & graceful close, workstation lock, voice-driven safe UX settings.
  - **Tier 2 (Hard Click / Keyboard Gate — NEVER Voice)**: permanent deletion, force process kill, arbitrary PowerShell, system sleep/restart/shutdown, external email send, Calendar/Task deletions, and untrusted cross-origin escalations.
- **Full Google Workspace PKCE Integration**: Loopback Desktop OAuth 2.0 (`127.0.0.1:0/oauth2callback` + PKCE S256) with DPAPI token storage, Calendar, Tasks (replacing deprecated Reminders), Contacts, Drive, and Gmail — keeping Gmail bodies and Drive contents **`local_private` by default** unless explicitly toggled on.
- **Windows Hardware & Stream Deck**: DDC/CI external monitor brightness (`dxva2.dll`), CoreAudio master/per-app volume & best-effort device switch, Ajazz Stream Dock `.sdPlugin` + CLI `--trigger wake|stop|sleep|toggle|mute|screen`, optional loopback-only OpenRGB SDK (`127.0.0.1:6742`), and one-click zero-orphan Restart & Autostart.

---

## Architecture Overview

```text
  Mic (WASAPI 48k -> Lock-Free SPSC RingBuf -> 16kHz Lanczos Resampler + Optional AEC3)
    |--> openWakeWord + Silero VAD + Pre-Roll (500ms) + whisper-server.exe
    v
  Trigger Manager + Monotonic TurnEngine (9 States, turn_id cancellation)
    v
  Zero-Load Router (< 0.1 ms)
    ├── Local Private -> Ollama (/api/chat, lazy ToolGroups, num_ctx=8192)
    └── Cloud Safe    -> Gemini (Interactions v1beta, CloudSafeChatRequest firewall)
    v
  Canonical SQLite Store (memories + conversation_turns w/ MemoryTier)
    v
  SpeechChunker -> Gemini TTS Cascade (or normalized Kokoro fallback) -> WASAPI SPSC Playback <-> Synced HUD Reveal
```

---

## Setup & Installation (Windows x64)

### 1. Prerequisites
- **Windows 10 / 11 (x64)** with Microsoft Edge WebView2 Runtime (built into Windows 11).
- **Rust (`stable-x86_64-pc-windows-gnullvm`)** + **llvm-mingw** on `PATH` (zero MSVC/Visual Studio required).
- **Ollama** installed and running at `http://127.0.0.1:11434`. Recommended server environment variables for 16 GB GPUs:
  ```powershell
  [Environment]::SetEnvironmentVariable("OLLAMA_FLASH_ATTENTION", "1", "User")
  [Environment]::SetEnvironmentVariable("OLLAMA_KV_CACHE_TYPE", "q8_0", "User")
  [Environment]::SetEnvironmentVariable("OLLAMA_MAX_LOADED_MODELS", "1", "User")
  ```
  Restart Ollama and pull your local model (e.g. `hf.co/prithivMLmods/gemma-4-26B-A4B-Heretic-Stable-GGUF:Q4_0` or create a custom `jarvis-gemma4` Modelfile with `num_ctx 8192`).

### 2. Download Runtime Models (SHA-256 Verified)
Large ML model weights and third-party binaries are **not committed** to this repository:
```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1
```
*(See [`THIRD_PARTY.md`](THIRD_PARTY.md) for model licenses, including openWakeWord's **CC BY-NC-SA 4.0** non-commercial weights.)*

### 3. Build & Install
```powershell
$env:PATH = "$env:LOCALAPPDATA\llvm-mingw\bin;$env:PATH"
cargo test --test stage2_one_brain --test stage2_windows_control --test stage3_google --test stage3_crash_and_rgb -- --test-threads=1
cargo build --release
powershell -ExecutionPolicy Bypass -File scripts\install-release.ps1
```
This installs `jarvis-v5.exe` to `%LOCALAPPDATA%\Programs\Jarvis\` and creates a Windows Start Menu shortcut (`J.A.R.V.I.S. v5`).

---

## Cloud & Accessory Setup

### Gemini API Key
Create a Gemini API key in Google AI Studio and paste it into **Settings -> AI & Persona -> Gemini API Key** (encrypted at rest using Windows DPAPI; never stored in plaintext).

### Google Account (OAuth 2.0 PKCE — Create Your Own Project)
Each user must supply their own Google Cloud **Desktop App** OAuth `credentials.json` (never commit `credentials.json` or tokens):
1. Go to [Google Cloud Console](https://console.cloud.google.com/) and create a project.
2. Enable **Google Calendar API**, **Google Tasks API**, **Gmail API**, **Google People API** (Contacts), and **Google Drive API** as needed.
3. Configure **Google Auth Platform -> Branding / Audience**, create an **OAuth Client ID (Desktop app)**, and download `credentials.json`.
4. Open **J.A.R.V.I.S. -> Settings -> System & Safety -> Google Account**, click **Import credentials.json**, enable only the services you want (least-privilege scopes), and click **Connect**.

> **IMPORTANT — Google OAuth "Testing" vs "In Production" (7-Day Token Expiry Trap):**
> While your Google Cloud OAuth consent screen is in **Testing** status, Google automatically expires OAuth refresh tokens after **7 days**, causing `invalid_grant` errors until you sign in again (Jarvis detects this and shows a reconnect prompt). For continuous personal use without 7-day expiry, complete the **Branding** fields in Google Cloud Console and click **Publish App -> In Production** (Google shows an "unverified app" Advanced warning once for personal scopes on your own project; external Google verification is only required if distributing publicly).

### Ajazz / Stream Dock Plugin
`scripts\install-release.ps1` deploys `streamdock-plugin\com.jarvis.desktop.sdPlugin` (`v2.0.0`) with actions for **Wake**, **Toggle HUD**, **Stop**, **Sleep**, **Mute**, and **Inspect Screen** authenticated via DPAPI bridge token or passwordless local CLI forwarding (`jarvis-v5.exe --trigger wake`). See [`STREAMDECK_SETUP.md`](STREAMDECK_SETUP.md).

### Optional OpenRGB Integration
OpenRGB control (`rgb_set_color`, `rgb_set_effect`, `rgb_set_brightness`, `rgb_off`, `rgb_sync_jarvis_state`) connects **only** over local loopback (`127.0.0.1:6742`) and never installs drivers or requests Administrator elevation.
- **Hardware Conflict Note**: If you use vendor motherboard software such as ASRock Polychrome (`ASRRGBLED`), do not run OpenRGB SDK Server at the same time unless the vendor service is closed, and install OpenRGB's signed PawnIO driver manually if your motherboard requires it.

---

## Security & Privacy Model
- All secrets, OAuth refresh tokens, and Stream Deck tokens are protected with Windows **DPAPI** inside `%APPDATA%\jarvis-v5\`.
- Prompt-injection boundaries (`<<<...UNTRUSTED...>>>` + turn taint escalation), SSRF DNS/IP blocking, canonical `..`/symlink resolution, and compile-time `CloudSafeChatRequest` types isolate local files, PowerShell, clipboard, screenshots, crash logs, and (by default) Gmail/Drive bodies from cloud requests.
- Full tool inventory and tiers are documented in [`TOOL_TIERS.md`](TOOL_TIERS.md).

---

## License & Attribution
- Code in this repository is licensed under the **MIT License** — see [`LICENSE`](LICENSE).
- Third-party model & library terms are documented in [`THIRD_PARTY.md`](THIRD_PARTY.md).
- **Built with Google Antigravity using Gemini**.
