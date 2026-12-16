# J.A.R.V.I.S. v5 — AJAZZ Stream Dock Setup Guide (`STREAMDECK_SETUP.md`)

## Why Old v1/v4 AJAZZ Buttons Stopped Working
v5 secured the local bridge on `127.0.0.1:47621` with a Windows DPAPI-protected auth token (`X-Jarvis-Token`) instead of allowing unauthenticated wildcard HTTP requests. The old `com.jarvis.desktop.sdPlugin` sent unauthenticated `POST` requests (receiving `401 Unauthorized`) and called `/screen`, which had not yet been re-added in early v5.

## Recommended Method 1: Zero-Token CLI Trigger (`System -> Open`)
In **Stream Dock AJAZZ Global**, drag a **System → Open** action onto any key — **no auth token or plugin configuration required** (`jarvis-v5.exe --trigger <cmd>` reads your DPAPI token locally and signals the running instance via `127.0.0.1:47621`).

| Button | Ajazz Action Type | App / Arguments (or Hotkey) | Behaviour |
|---|---|---|---|
| **Wake J.A.R.V.I.S.** | `System → Open` | `%LOCALAPPDATA%\Programs\Jarvis\jarvis-v5.exe --trigger wake` | Starts voice listening (or launches Jarvis if not running) |
| **Toggle HUD** | `System → Open` *(or `Hotkey` `Alt+Space`)* | `%LOCALAPPDATA%\Programs\Jarvis\jarvis-v5.exe --trigger toggle` | Shows/hides HUD cleanly |
| **Stop / Barge-In** | `System → Open` *(or `Hotkey` `Ctrl+Alt+K`)* | `%LOCALAPPDATA%\Programs\Jarvis\jarvis-v5.exe --trigger stop` | Stops TTS, STT, and active LLM stream immediately |
| **Sleep Mode** | `System → Open` | `%LOCALAPPDATA%\Programs\Jarvis\jarvis-v5.exe --trigger sleep` | Hides HUD, enters `Sleeping`, schedules GPU VRAM release |
| **Mute Mic** | `System → Open` | `%LOCALAPPDATA%\Programs\Jarvis\jarvis-v5.exe --trigger mute` | Mutes/unmutes microphone and pauses wake phrase |
| **Screen Vision** | `System → Open` | `%LOCALAPPDATA%\Programs\Jarvis\jarvis-v5.exe --trigger screen` | Captures screen once for local vision analysis |

> **Tip:** In Stream Dock's `System → Open`, put `%LOCALAPPDATA%\Programs\Jarvis\jarvis-v5.exe` (resolved full path under your user `AppData\Local\Programs\Jarvis\jarvis-v5.exe`) in Application/File and `--trigger wake` (etc.) in Parameters, or wrap `"C:\Users\<You>\AppData\Local\Programs\Jarvis\jarvis-v5.exe" --trigger wake`.

## Method 2: Tokenless Global Hotkeys (`System -> Hotkey`)
- **Toggle HUD**: `Alt + Space`
- **Voice Wake / Dictate**: `Ctrl + Shift + Space`
- **Emergency Stop / Kill Switch**: `Ctrl + Alt + K`

## Method 3: Updated `com.jarvis.desktop.sdPlugin` v2.0.0
- Installed automatically by `scripts/install-release.ps1` (after backing up your existing plugin folder).
- Open **Settings → Triggers & Hotkeys → Copy Auth Token** in Jarvis, then paste it into each button's **Auth Token** field in Stream Dock Property Inspector (`X-Jarvis-Token` header on `/wake`, `/toggle`, `/screen`, `/stop`, `/sleep`, `/mute`).
