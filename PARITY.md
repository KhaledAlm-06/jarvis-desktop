# J.A.R.V.I.S. v5 — Capability & Audit Parity Matrix (`PARITY.md`)

Verification status of existing v5 subsystems against v1 + v4 parity and final release goals.
Legend: **done, verified** | **partial (needs upgrade)** | **missing / broken**.

| Subsystem | Current Status | Evidence / Notes | Target Stage |
|---|---|---|---|
| **Gemini TTS + Kokoro Fallback** | **done, verified (Stage 1A)** | Model cascade, `TTS-Utterance` logging, separated `redact_for_speech` vs `audit_gemini_tts`, loudness-normalized Kokoro fallback (`0.145 RMS`), `/v1beta/voices` dropdown + cached Preview (`s1_02`, `s1_03`). | Stage 1A |
| **Bluetooth HFP Detection** | **done, verified (Stage 1A)** | Extended BT output/HFP detection, lock-free capture (`0` underruns), no needless stream reopens, Audio Settings BT guidance (`m0_01`). | Stage 1A |
| **v1 Persona & Serious Mode** | **done, verified** | `src/ai/persona.rs` preserves v1 witty butler prompt + `ToneStateMachine` (`Casual`/`Focused`/`Critical`) and passes `m3_brains_privacy` + `m6_qa_adversarial`. | Verified |
| **Privacy-Typed Gemini Requests** | **done, verified** | `CloudSafeChatRequest`, `SpokenTtsPayload`, `scan_sensitive`, `external-audit.jsonl` pass `m3` & `m6`. Needs `MemoryTier` (`cloud_safe` / `sanitized_summary` / `local_private`) + code-template sanitizer. | Verified -> Extended Stage 2A |
| **SQLite WAL Memory** | **done, verified (divergent)** | `MemoryStore` (`jarvis-memory.sqlite`) passes CRUD tests, **BUT** histories are split (`cloud_history` vs `local_history`), Gemini cannot access memory tools, no `tier`/`source` columns, no `conversation_turns`, no auto-injection. | Stage 2A |
| **Tier 0/1/2 Tools & Click Confirmation** | **done, verified** | `ConfirmationGate` enforces click/keyboard-only Tier 2 (rejects voice approval in code & `m4_tools_safety`), `SHFileOperationW` Recycle Bin + timestamped backups pass `m4`/`m6`. Needs lazy tool groups + missing tools (`get_clipboard`, CoreAudio, DDC/CI, etc.). | Verified -> Extended Stage 2B/2C |
| **Token-Authenticated Stream Deck Bridge** | **done, verified (plugin out-of-sync)** | `127.0.0.1:47621` HTTP + RFC6455 WS bridge with DPAPI token auth passes `m2`/`m6`. Bundled `com.jarvis.desktop.sdPlugin` misses auth header & `/screen`, and Ajazz Software supports tokenless `system.open --trigger` & `system.hotkey`. | Verified -> Fixed Stage 1D |
| **Windows Startup Toggle** | **done, verified** | `src/win/autostart.rs` writes `HKCU\...\Run\JarvisV5 --minimized --boot-retry` (`cwd`-safe). Needs verification against stable `%LOCALAPPDATA%\Programs\Jarvis\` install path. | Stage 1D |
| **Turn Engine (`turn_id` Cancellation)** | **done, verified** | 9-state `TurnEngine` with `state_seq`, `turn_id`, `CancellationToken`, split timeouts passes `m1_turn_engine` (3/3) and `m6`. Bug: `TriggerManager::new` forgets `turns.set_aec_barge_in` on boot. | Verified -> Fixed Stage 1C |
| **White & Beige Alabaster Theme** | **done, verified (Stage 1B)** | Default Alabaster/Porcelain + beige/sand theme (`>= 4.5:1` WCAG AA in `s1_01`), optional Dark toggle, clean screenshots in `docs/screenshots/`. | Stage 1B |
| **AEC Barge-In & Goodbye Phrase** | **done, verified (Stage 1C)** | `sonora-aec3` far-end tap (`37.8 dB` ERLE, double-talk `PASS` in `s1_04`, ships default OFF pending desk test) + pre-LLM `"Goodbye Jarvis"` (`s1_05`). | Stage 1C |
| **Google OAuth PKCE & Services** | **partial (needs upgrade)** | `jarvis-desktop` had PKCE+loopback; `jarvis-v5` lacks UI sign-in/loopback flow, lacks `Tasks`/`Contacts`/`Drive`, and needs `invalid_grant` 7-day prompt. | Stage 3A |
| **OpenRGB / Motherboard RGB** | **missing / broken** | `ASRock X870 Pro RS WiFi` has `ASRRGBLED` installed; OpenRGB absent; loopback OpenRGB SDK tools not yet added. | Stage 3B |
| **Local Crash Diagnosis** | **missing / broken** | No Event Log (`1000/1002/1001/41/WHEA`) / WER / Reliability Monitor tools yet. | Stage 3C |
