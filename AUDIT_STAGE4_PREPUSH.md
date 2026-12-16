# Stage 4 Pre-Push Audit & Gate Preparation (`AUDIT_STAGE4_PREPUSH.md`)

## 1. Automated Working-Tree & Tracked-File Scan
- **Scanner**: Custom PowerShell regex + binary-size audit across all `git ls-files` (`gitleaks` was not installed on host).
- **Personal Identity / Username Hits**: **0** (all personal Windows username and user-profile paths scrubbed from `.cargo/config.toml`, `AUDIT_STAGE0.md`, `DECISIONS.md`, `PROGRESS.md`, `src/tts/kokoro.rs`, `tests/m3_brains_privacy.rs`, `tests/m6_qa_adversarial.rs`).
- **Live Secret / Token Pattern Hits**: **0** (even dummy test fixtures construct prefix strings via `format!` so GitHub Push Protection triggers zero false positives).
- **Large Tracked Binaries (> 500 KB)**: **0** (`models/`, `artifacts/`, `*.onnx`, `*.bin`, `*.exe`, `*.dll`, `*.wav`, `*.sqlite*`, `*.jsonl`, `credentials.json`, `token.json` all ignored by `.gitignore`; models downloaded with pinned SHA-256 checksums via `scripts/setup.ps1`; legacy M0 `artifacts/*.wav` untracked prior to public export).
- **Public Export Method (Approved)**: Exported standalone v5 repo with a fresh single initial commit (`main`) and MIT `LICENSE`, keeping `jarvis-desktop` (`1f275e3d` v1–v4 history) archived locally under `%USERPROFILE%\Archives\jarvis-legacy-2026-12-16`.

## 2. Unique Legacy Data Migration Check (Before Gate 1 Cleanup)
- `%APPDATA%\jarvis-desktop\google-tokens.json` (`721 B`) & `jarvis-memory.sqlite` (`20 KB`): Legacy Electron data remains untouched pending Gate 1 approval (Stage 3A uses fresh PKCE OAuth tokens stored DPAPI-encrypted in `%APPDATA%\jarvis-v5\config.json` & `google-tokens.json`).
- `%APPDATA%\jarvis-native\jarvis-memory.sqlite` (`16 KB`): v4 data untouched pending Gate 1 approval.
- Required voice models (`ggml-small.en-q5_1.bin`, `silero_vad.onnx`, `melspectrogram.onnx`, `embedding_model.onnx`, `hey_jarvis_v0.1.onnx`, `model.onnx`, `voices.bin`, `lexicon-*.txt`) are already present and SHA-256-verified in `%APPDATA%\jarvis-v5\` (v5 runs independently without referencing `jarvis-desktop` or `jarvis-native`).

## 3. Observed Pre-Gate Test & Build Verification
- Deterministic & Loopback Suites: `m1_turn_engine` (3/3), `m2_audio_triggers` (5/5), `m3_brains_privacy` (4/4), `m4_tools_safety` (4/4), `m6_qa_adversarial` (`m6_01`, `m6_02`, `m6_04`, `m6_05` PASS; `m6_03` hit transient live Gemini 503 `service_unavailable`), `m0_proof_of_stack` (4/5 PASS; `m0_04` hit live `gemini-3.8-flash-lite-tts` Free-Tier 10 RPD 429 quota), `stage1_voice_clarity` (3/3), `stage1_aec_and_goodbye` (2/2), `stage2_one_brain` (3/3), `stage2_windows_control` (4/4), `stage3_google` (3/3), `stage3_crash_and_rgb` (2/2), `eval_01_routing_and_schema_coverage` (**30/30 = 100.0%**).
- Frontend & Setup Validation: `node --check ui/app.js` exit `0`; `scripts/setup.ps1` `0` parse errors & verified all 9 SHA-256 model checksums `[OK]`.
- Release Build & Install: `cargo build --release` (`0` errors, `3m 19s`), installed to `%LOCALAPPDATA%\Programs\Jarvis\jarvis-v5.exe` + Start Menu `J.A.R.V.I.S. v5.lnk`, smoke-tested `--smoke-exit-ms 1500` -> `SMOKE_WAIT_EXIT=0`, `ORPHAN_COUNT=0`.
- Physical Desk Checks Remaining: `DC-01` through `DC-11` in [`DESK_CHECK.md`](DESK_CHECK.md) (`NEEDS MY DESK TEST`).

