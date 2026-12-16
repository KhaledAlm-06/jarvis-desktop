# Stage 2 Evals & Architecture Report (2A One Brain, 2B Smarter Agent, 2C Windows Control)

## Summary Numbers (Before vs After Stage 2)
| Metric | Stage 0 Baseline | After Stage 2 | Change / Notes |
|---|---|---|---|
| `eval_01` Routing & Schema Coverage | **13/30 (43.3%)** | **28/30 (93.3%)** | **+15 cases (+50.0 pts)**. Only missing `E19` (`create_task`, Stage 3A) and `E24` (`diagnose_recent_crashes`, Stage 3C), both already routed to the right brain. |
| `eval_02` Mocked-Tools (Ollama `jarvis-gemma4:latest`) | **17/30 (56.7%)** | **22/30 (73.3%)** | **+5 cases (+16.6 pts)**. New passing cases include `E05` (`audio_control`), `E07` (`audio_control`), `E16` (`get_clipboard`), `E21` (`get_system_info` + `remember_fact`), `E25` (`monitor_brightness`), `E26` (`update_jarvis_settings`), `E27` (`recall_memories`). Note `E01–E03` hit initial cold Ollama connect warmup (`127.0.0.1:11434`), and `E06`/`E12` chose valid equivalent tools (`audio_control` vs `media_and_volume`, `kill_process` vs `manage_windows`). |
| `eval_02` Mocked-Tools (Gemini) | **6/30 (20.0%)** | **5/30 (16.7%)** | 16 cases hit the 12 s live HTTP timeout under `gemini-3.8-flash` Free Tier contention; Gemini smartly invoked `request_local_action` on local device prompts (`E16`, `E21`, `E25`, `E26`) and passed `E18`, `E20`, `E22`, `E27`, `E28`. |
| Casual-Turn Ollama Schema Prompt Budget | ~55 tools | **Core group (~9 tools, >50% smaller)** | Verified in `s2b_tool_groups_and_validation` (`load_tool_group` available at Tier 0 if mid-turn expansion is needed). |

## New Verified Capabilities (Stage 2)
- `cargo test --test stage2_one_brain`: **3/3 PASS** (`s2a_01` Gemini <-> Ollama shared SQLite memory & turns, `s2a_02` strict `local_private` isolation, `s2a_03` Gemini -> Local `request_local_action` allow-list & code-templated `build_sanitized_summary`).
- `cargo test --test stage2_windows_control`: **4/4 PASS** (`s2b` tool groups & arg validation, `s2c` clipboard/SMTC/CoreAudio, live DDC/CI brightness read `current=100 min=0 max=100`, Tier 1 graceful close vs Tier 2 process kill & power gates, click-only lock on safety/privacy/autostart settings).
- `cargo test --test m4_tools_safety`: **4/4 PASS**.
- `node --check ui/app.js`: **PASS** (exit 0).
