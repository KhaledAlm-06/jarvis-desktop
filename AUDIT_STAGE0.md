# J.A.R.V.I.S. v5 — Stage 0 Forensic & Readiness Audit (`AUDIT_STAGE0.md`)

**Date:** 2026-12-16
**Base Branch / Commit:** `rewrite/v5-native` @ `0349315` (v1 baseline commit: `1f275e3d` in `jarvis-desktop`; Phase 6 light-theme commit: `77489ac`).

---

## 0. Verification of Pre-Existing v5 Capabilities (Marked "Done, Verified")
- **Privacy-typed Gemini requests**: `CloudSafeChatRequest`, `SpokenTtsPayload`, `scan_sensitive`, and `external-audit.jsonl` exist and compile cleanly (`src/privacy/mod.rs`). Verified behavior in `m3`/`m6`.
- **v1 Persona & Serious Mode**: Authentic v1 butler prompt & `ToneStateMachine` (`Casual` / `Focused` / `Critical`) live in `src/ai/persona.rs`.
- **Tier 0/1/2 Tools & Click-Only Confirmation**: `ConfirmationGate` (`src/tools/safety.rs:193-208`) rejects `ConfirmationInput::Voice` and requires HUD click or `Ctrl+Y`/`Ctrl+N`.
- **Turn Engine with `turn_id` Cancellation**: 9-state `TurnEngine` (`src/turn/mod.rs`) with `state_seq`, `CancellationToken`, split timeouts verified (`cargo test --test m1_turn_engine -- --test-threads=1` -> **3/3 PASS**).
- **Token-Authenticated Stream Deck Bridge**: HTTP + RFC6455 WS server on `127.0.0.1:47621` with DPAPI-encrypted `stream_deck_token_enc` (`src/triggers/bridge.rs`, `src/config.rs`).
- **Windows Startup Toggle**: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\JarvisV5` with `--minimized --boot-retry` (`src/win/autostart.rs`).
- **SQLite WAL Memory & Bluetooth Detection**: `jarvis-memory.sqlite` (`src/storage/memory.rs`) and `is_bluetooth_handsfree_name` (`src/audio/mod.rs`) present and active.

---

## 1. Harvested Artifacts from v1 and Earlier Builds

### 1.1 Exact White & Beige Theme Tokens (`77489ac:src/renderer/styles.css`, `jarvis-native/ui/styles.css`, & Palette Reference)
- Surfaces:
  - `--bg-shower: #F2F2F0` (Summer Shower)
  - `--bg-lily: #F6F7F3` (Lily White)
  - `--bg-porcelain: #F8F9F6` (Porcelain)
  - `--bg-silk: #FAFAFB` (Silk Web)
  - `--bg-dovetail: #FCFCF8` (Dovetail — note CSS previously drifted to `#fcfcfb`)
  - `--bg-white: #FFFFFF` (White)
  - `--bg-snow: #FCFCFD` (Snow White)
  - `--bg-ice: #F5F6F2` (Ice)
  - `--bg-mist: #FDFDFC` (Gray Mist)
- Warm-stone & Ink tokens:
  - Charcoal ink `#18181B` (`--text`), secondary `#4A4A50` (`--text-dim`), muted `#57575F` (verified for WCAG AA >= 4.5:1 on light surfaces).
  - Warm stone border `#E3E0D8`, strong `#CBC5B9`; sand/beige accents `#EAE3D5` / `#7A5C38`.
- **v5 Drift**: `jarvis-v5/ui/styles.css` currently ships dark-only (`#101115`, `#16181F`, `#1C1F28`) with no light tokens. Fixed in Stage 1B.

### 1.2 v1 TTS Engine, Voice, Sample Rate & Persona (`1f275e3d`)
- **v1 TTS (`1f275e3d:src/main/ai/voice.ts`)**: Gemini Interactions API (`v1beta`), model chain `gemini-3.8-flash-lite-tts` -> `gemini-3.8-flash-tts`, voice `Algieba`, annotation `speech_metadata.style = "natural conversational human voice, relaxed warm pacing, subtle dry wit and clear articulation"`, `response_format: { type: "audio" }`, RIFF WAV / 24 kHz PCM16 LE mono + 200 ms trailing silence pad.
- **v1 Persona (`1f275e3d:src/main/ai/gemini-agent.ts:336-368`)**: Dry British butler wit, meme banter compliance (`"Jarvis, kill this man"`), light wit without burying file paths, immediate transition to technical precision on real tasks. Preserved in `jarvis-v5/src/ai/persona.rs`.

### 1.3 Ajazz Stream Dock (`Stream Dock AJAZZ Global`)
- **Installed host software**: `C:\Program Files (x86)\Stream Dock AJAZZ Global\Stream Dock AJAZZ.exe` (v5 UI based on Qt5/CefView; also `com.nicollasr.streamdeckvsc` & `streamdockSwitchAudio` running).
- **Supported Built-in Action Types** (confirmed in `C:\Program Files (x86)\Stream Dock AJAZZ Global\plugins\`):
  `com.hotspot.streamdock.system.open`, `com.hotspot.streamdock.system.hotkey`, `com.hotspot.streamdock.system.hotkeySwitch`, `com.hotspot.streamdock.system.super.hotkey`, `com.hotspot.streamdock.multiactions`, `com.hotspot.streamdock.network`, plus Elgato-SDK v1 `.sdPlugin` plugins via `connectSocket`.
- **Why Old Buttons Failed on v5**:
  Installed `%APPDATA%\HotSpot\StreamDock\plugins\com.jarvis.desktop.sdPlugin\plugin\index.js` was copied from v1 (`jarvis-desktop`):
  1. Sends unauthenticated `POST http://127.0.0.1:47621/wake|/toggle|/stop` **without** `X-Jarvis-Token` or `Authorization: Bearer` -> rejected by `jarvis-v5/src/triggers/bridge.rs:200-221` with **HTTP `401 Unauthorized`**.
  2. Calls `POST /screen` (`index.js:47-48`) which does not exist in `jarvis-v5/src/triggers/bridge.rs` -> **HTTP `404 Not Found`**.
  3. Sends `wakeMode: "hud"` which `src/main.rs:345-353` ignores (starts voice turn anyway).
- **Tokenless Solution for Stage 1D**: Add `jarvis-v5.exe --trigger wake|stop|sleep|toggle|mute|screen` CLI forwarding (reads DPAPI token locally and signals running instance) so Ajazz `System -> Open` or `System -> Hotkey` works with zero token pasting, alongside updating `.sdPlugin`.

### 1.4 Google OAuth Setup
- **v1 (`jarvis-desktop/src/main/integrations/google-oauth.ts`)**: Loopback `127.0.0.1:0/oauth2callback`, **PKCE (`S256`) + `state`**, DPAPI/safeStorage token encryption, `credentials.json` import, scopes `gmail.readonly`, `gmail.compose`, `calendar.events`, `userinfo.email`.
- **v5 (`src/tools/cloud.rs`)**: Can refresh/use `%APPDATA%\jarvis-desktop\google-tokens.json` if Client ID + Secret exist, **but has no browser OAuth connect flow**, no PKCE loopback server, no `Google Account` UI settings panel, and **zero** Tasks / Contacts / Drive APIs.
- **API Verification**: Live documentation confirms **no public Google Reminders API exists** (Google Assistant/Calendar Reminders migrated into **Google Tasks**). Stage 3A will use Google Tasks (`tasks`) + Calendar events.

---

## 2. Voice Utterance Diagnostics & Clear/Muffled Reproduction

Instrumented `OutputEndpointInfo` (`src/audio/playback.rs`), `UtteranceDiag` (`src/tts/pipeline.rs`), and `/diag` (`src/main.rs`) BEFORE changing playback/TTS routing. Running `cargo test --test eval_harness eval_03_reproduce_tts_flips_with_utterance_logs -- --test-threads=1 --nocapture` produced these exact diagnostic lines:

```text
DIAG_LINE [03:03:30.811] TTS: Gemini TTS fallback triggered: Gemini TTS HTTP 429 Too Many Requests: {"error":{"message":"Rate limit exceeded for model gemini-3.8-flash-lite-tts (limit: 10 requests per day on Free Tier). Please retry in 4h56m29s or upgrade your tier at https://aistudio.google.com/rate-limit.","code":"too_many_requests"}}
DIAG_LINE [03:03:33.531] TTS: Kokoro synth 'Diagnostic utterance one on Gemini clarity path.' -> 89448 samples @ 24000 Hz in 2719ms (rms=0.0769)
DIAG_LINE [03:03:33.531] TTS-Utterance: engine=local_fallback model=kokoro (bm_george) fallback=Some("Gemini TTS error: Gemini TTS HTTP 429 Too Many Requests: ...") src_sr=24000 out='Default Output' (48000 Hz 2ch F32, bt=false) mic='Microphone (2- USB Microphone)' [active (48000 Hz, 2 ch)]
DIAG_LINE [03:03:33.551] Audio: WASAPI output stream opened: 'Speakers (Realtek(R) Audio)' @ 48000 Hz, 2 ch, fmt=F32, bt=false, bt_hfp=false
DIAG_LINE [03:03:34.174] TTS: Kokoro synth 'Diagnostic utterance two on offline Kokoro fallback.' -> 92806 samples @ 24000 Hz in 642ms (rms=0.0763)
DIAG_LINE [03:03:34.175] TTS-Utterance: engine=local_fallback model=kokoro (bm_george) fallback=Some("Local Kokoro mode enabled") src_sr=24000 out='Speakers (Realtek(R) Audio)' (48000 Hz 2ch F32, bt=false) mic='Microphone (2- USB Microphone)' [active (48000 Hz, 2 ch)]
```

### Root Causes of Clear/Muffled Voice Flips & Audio Quirks
1. **Stale user config + missing TTS model fallback chain**:
   - Live `%APPDATA%\jarvis-v5\config.json` had `voiceReplyMode = "local_kokoro"`, bypassing Gemini TTS entirely and speaking Kokoro (`rms=0.076`, half the loudness of Gemini `rms=0.154`).
   - Meanwhile, `gemini-3.8-flash-lite-tts` on a Free Tier key hits a **10 requests/day (`RPD`) limit** (`429 Too Many Requests`), while `gemini-3.8-flash-tts` and `gemini-2.5-flash-preview-tts` still return **HTTP 200**! Because `TtsCoordinator` (`src/tts/pipeline.rs:157-204`) neither retries nor falls back across Gemini TTS models, a single `429` immediately drops to un-normalized Kokoro for chunk N, and on chunk N+1 non-429 errors flip back and forth mid-reply!
2. **Falsified TTS audit log (`src/tts/pipeline.rs:90` & `src/privacy/mod.rs:568-574`)**:
   - `PrivacyGuard::prepare_for_tts` ran **before** `if force_local`, writing `"destination":"gemini_tts:gemini-3.8-flash-lite-tts"` to `%APPDATA%\jarvis-v5\external-audit.jsonl` even when `local_kokoro` was active and **zero** network call occurred.
3. **Real-time WASAPI callback DSP / lock underruns (`src/audio/capture.rs:562-591`)**:
   - Live logs in both `eval_03` (`03:03:30.287`) and running PID 34060 (`02:56:10.643`, `03:02:28.215`) show `WASAPI capture disconnected: A buffer underrun or overrun occurred.` because `dispatch_capture` runs Lanczos-16 sinc resampling, allocations, RMS math, and `Mutex::try_lock` directly inside CPAL's real-time audio callback thread.
4. **Resampler state mixing & Bluetooth endpoint risk (`src/tts/pipeline.rs:125-153`, `src/audio/playback.rs:502-511`)**:
   - Mixing Gemini streaming (`apply_fades=false` -> `resampler.process`) with single-chunk silent pads or fallback (`apply_fades=true` -> `resampler.process_oneshot`) resets `SincResampler` phase mid-turn.
   - Paired BT headsets (`soundcore Space One`, `JBL TUNE510BT`, `Echo Pop-3TD`) force Windows HFP 8–16 kHz mono profile whenever any app opens the headset mic, and `AudioPlayback` previously lacked `is_bluetooth_output_name` telemetry.

---

## 3. Brain Divergence Evidence (`Gemini` vs `Ollama`)
- **Separate in-memory histories**: `src/ai/orchestrator.rs:125-126` maintains two completely disjoint buffers:
  - `cloud_history: Vec<ContextItem>` — only read/written on `BrainTarget::Gemini` turns (`:335-339, 553-559`).
  - `local_history: Vec<LlmMessage>` — only read/written on `BrainTarget::Ollama` turns (`:569-571, 834-848`).
  Switching brains mid-conversation drops all prior context from the other brain.
- **Asymmetric long-term memory**: `ToolRegistry::is_gemini_tool_allowed` (`src/tools/mod.rs:64-77`) blocks `remember_fact`, `recall_memories`, and `forget_memory` from Gemini, and `MemoryStore` (`src/storage/memory.rs:79-91`) lacks `tier`, `source`, and `conversation_turns` tables and is never auto-injected into prompts.
- **No bidirectional handoff**: `handoff_to_gemini` (`src/tools/mod.rs:551-558`) is a stub that validates `ApprovedSummaryGrant` and returns JSON back to Ollama without calling Gemini; no `request_local_action` tool exists for Gemini -> Local.

---

## 4. "Dumb" Baseline `evals/` (`evals/cases.json` + `tests/eval_harness.rs`)
Command: `cargo test --test eval_harness -- --test-threads=1 --nocapture`

| Suite | Baseline Score | Notes |
|---|---|---|
| **Routing & Schema Coverage (`eval_01`)** | **13 / 30 (43.3%)** | Router missed `"open discord"`, `"skip this song"`, `"pause the music"`, `"what song is playing"`, `"mute the system audio"`, `"snap chrome"`, `"minimize spotify"`, `"force kill..."`, `"recall_memories"` phrasing; 8 planned tools missing (`audio_control`, `get_clipboard`, `create_task`, `request_local_action`, `diagnose_recent_crashes`, `monitor_brightness`, `update_jarvis_settings`, Gemini memory tools). |
| **Gemini Brain (Mocked Tools, `eval_02`)** | **6 / 30 (20.0%)** | Gemini cannot call local tools when misrouted (`E01`–`E16`), called `web_search` on `E09`/`E12`/`E13`/`E15`/`E21`/`E30`. |
| **Ollama Brain (Mocked Tools, `eval_02`)** | **17 / 30 (56.7%)** | `E01`/`E02` failed during cold GPU model load (`error sending request`), `E12` chose `run_command` over `manage_windows`, `E21` executed only 1 of 2 expected tools (`get_system_info`), plus 8 missing Stage 2–3 tools. |

Full per-case breakdown saved in `evals/baseline_report.md`.

---

## 5. Read-Only System Inventory (No Changes Made)

| Category | Item | Size / Value | Notes |
|---|---|---|---|
| **Repo / Worktrees** | `<WORKSPACE>\jarvis-v5` | `6,744.2 MB` | Active v5 (`rewrite/v5-native`, git worktree of `jarvis-desktop`) |
| **Repo (Old)** | `<WORKSPACE>\jarvis-desktop` | `859.2 MB` | Main repo (`overhaul/jarvis-v2`, holds `1f275e3d` v1 & `backup-v4-pre-rewrite`) |
| **Repo (Old)** | `<WORKSPACE>\jarvis-native` | `6,629.1 MB` | v4 native build (`target/` 6.6 GB) |
| **AppData (v5)** | `%APPDATA%\jarvis-v5` + `%LOCALAPPDATA%\com.jarvis.v5` | `581.3 MB` + `28.3 MB` | Models (`kokoro`, `vad`, `wakeword`, `whisper`), SQLite DB (`4 KB`), DPAPI `config.json` |
| **AppData (v4)** | `%APPDATA%\jarvis-native` + `%LOCALAPPDATA%\com.jarvis.native` | `611.1 MB` + `28.0 MB` | Legacy v4 `jarvis-memory.sqlite` (`16 KB`), old logs/models |
| **AppData (v1–v3)** | `%APPDATA%\jarvis-desktop` | `324.0 MB` | Contains legacy `google-tokens.json` (`721 B`) and `jarvis-memory.sqlite` (`20 KB`) |
| **Shortcuts** | Desktop `Restart J.A.R.V.I.S..lnk` | `.lnk` | Points to `jarvis-desktop\Restart-Jarvis.vbs` (stale) |
| **Shortcuts** | Start Menu `J.A.R.V.I.S..lnk` | `.lnk` | Points to `jarvis-native\target\release\jarvis-native.exe` (stale) |
| **Startup / Run** | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\JarvisDesktop` | `wscript.exe //B "...\jarvis-desktop\Launch-Jarvis.vbs" --minimized` | Stale v1/v3 startup entry (`JarvisV5` not active) |
| **Scheduled Tasks** | None | `0` | Verified via `Get-ScheduledTask` |
| **Processes** | `jarvis-v5.exe` (`PID 34060`, `72.2 MB`), `ollama.exe`, `Stream Dock AJAZZ.exe` | Active | No duplicate Jarvis instances |
| **Ollama Models** | `jarvis-gemma4:latest` (`15 GB`), `hf.co/...:Q4_0` (`15 GB`), `hf.co/...:Q4_K_M` (`17 GB`) | `47 GB` total | Env confirmed: `OLLAMA_FLASH_ATTENTION=1`, `OLLAMA_KV_CACHE_TYPE=q8_0`, `OLLAMA_MAX_LOADED_MODELS=1` |
| **Hardware** | ASRock `X870 Pro RS WiFi` (`ASRRGBLED` installed, OpenRGB absent); Samsung `S22F350` (DDC/CI brightness `ok=True, 0..100`); `Microphone (2- USB Microphone)` (`48kHz 2ch F32`); `Speakers (Realtek(R) Audio)` (`48kHz 2ch F32`); Paired BT: `soundcore Space One`, `JBL TUNE510BT`, `Echo Pop-3TD` | Verified read-only | No drivers installed; no vendor services stopped |
