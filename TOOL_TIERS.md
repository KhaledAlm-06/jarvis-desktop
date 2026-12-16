# J.A.R.V.I.S. — Tool Safety Tiers & Policy (`TOOL_TIERS.md`)

Policy enforced deterministically in `src/tools/safety.rs` and `src/privacy/mod.rs`:
- **Tier 0 (`ReadOnly`)**: Auto-execute immediately. Never mutates local state or sends external side effects.
- **Tier 1 (`Reversible` / Low-Risk)**: Auto-execute immediately with pre-edit backup snapshot or Recycle Bin protection (`SHFileOperationW` — never permanent delete at Tier 1). Escalates to Tier 2 if turn is tainted by untrusted data, target is a protected/sensitive path, or `!relaxed_tier1`.
- **Tier 2 (`ConfirmRequired`)**: Destructive, privileged, external side-effect, bulk mutation, or irreversible action. **ALWAYS requires explicit click or keyboard (`Ctrl+Y`) confirmation in the HUD — NEVER voice-approved.**

---

## Inventory of All Existing Tools (44 Verified) + Stage 2–3 Additions

| # | Tool Name | Status | Tier | Privacy Class | Conditions / Escalation Rules |
|---|---|---|---|---|---|
| 1 | `search_files` | Existing | Tier 0 | `LocalPrivatePath` | Skips `Windows`, `Program Files`, `AppData`, `.git`, `node_modules` |
| 2 | `list_directory` | Existing | Tier 0 | `LocalPrivatePath` | Escalates to Tier 2 for sensitive credential paths |
| 3 | `read_file` | Existing | Tier 0 | `LocalFileContent` | Escalates to Tier 2 for `.ssh`/`.env`/tokens/credentials |
| 4 | `search_in_files` | Existing | Tier 0 | `LocalFileContent` | Escalates to Tier 2 for sensitive paths |
| 5 | `open_file_or_folder` | Existing | Tier 1 | `LocalPrivatePath` | Escalates to Tier 2 if turn is tainted |
| 6 | `write_file` | Existing | Tier 1 | `LocalPrivatePath` | Backup created before write; Tier 2 if tainted/sensitive/protected/bulk |
| 7 | `edit_file` | Existing | Tier 1 | `LocalPrivatePath` | Backup created before edit; Tier 2 if tainted/sensitive/protected/bulk |
| 8 | `delete_file` | Existing | Tier 1 | `LocalPrivatePath` | Moves to Windows Recycle Bin; **Tier 2** if `permanent=true`, dir delete, bulk, tainted |
| 9 | `move_or_rename_file` | Existing | Tier 1 | `LocalPrivatePath` | Checks both source & destination; Tier 2 if tainted/sensitive/protected |
| 10 | `undo_last_file_action` | Existing | Tier 1 | `LocalPrivatePath` | Restores timestamped snapshot backup |
| 11 | `get_system_info` | Existing | Tier 0 | `LocalToolOutput` | Reads CPU/RAM/OS telemetry |
| 12 | `launch_app` | Existing | Tier 1 | `LocalToolOutput` | Escalates to Tier 2 if turn is tainted |
| 13 | `manage_windows` | Extended Stage 2 | Tier 0 (`list`) / Tier 1 (`focus`, `minimize`, `maximize`, `snap_left`, `snap_right`, graceful `close`) / **Tier 2** (`kill`) | `LocalToolOutput` | Example: *"Snap Chrome to the left half"* (T1) or *"Force kill hung notepad.exe"* (T2 click/key only) |
| 14 | `media_and_volume` | Existing | Tier 1 | `LocalToolOutput` | Example: *"Pause the music"* / *"Next track"* |
| 15 | `set_clipboard` | Existing | Tier 1 | `Clipboard` | Example: *"Copy that command to my clipboard"* (stdin UTF-8 pipe) |
| 16 | `get_clipboard` | Implemented Stage 2 | Tier 0 | `Clipboard` (`local_private`) | Example: *"What did I copy to my clipboard?"* |
| 17 | `audio_control` | Implemented Stage 2 | Tier 0 (`get_master`, `list_devices`) / Tier 1 (`set_master`, `mute`, `set_app_volume`, `switch_*`) | `LocalToolOutput` | Example: *"Set Spotify volume to 40 percent"*; default device switch is best-effort via CoreAudio COM |
| 18 | `monitor_brightness` | Implemented Stage 2 | Tier 0 (`get`) / Tier 1 (`set`) | `LocalToolOutput` | Example: *"Set my monitor brightness to 60 percent"* (native `dxva2.dll` DDC/CI) |
| 19 | `system_power` | Implemented Stage 2 | Tier 1 (`lock`) / **Tier 2** (`sleep`, `restart`, `shutdown`) | `LocalToolOutput` | Example: *"Lock my PC"* (T1) / *"Put PC to sleep"* (T2 click/key only) |
| 20 | `update_jarvis_settings` | Implemented Stage 2 | Tier 1 | `LocalToolOutput` | Example: *"Switch to dark mode"* (safe UX only; safety/privacy/secrets/autostart/Google are **click-only locked**) |
| 21 | `run_command` | Existing | Tier 1 / Tier 2 | `LocalToolOutput` | Read-only PS allowlist = Tier 1; arbitrary commands or tainted turns = **Tier 2** |
| 22 | `set_timer_or_reminder` | Existing | Tier 1 | `CalendarOrApi` | Local idempotent timer stored in SQLite/JSON |
| 23 | `list_timers` | Existing | Tier 0 | `CalendarOrApi` | Read-only |
| 24 | `cancel_timer` | Existing | Tier 1 | `CalendarOrApi` | Reversible/local state |
| 25 | `get_now_playing` | Existing (upgraded Stage 2) | Tier 0 | `LocalToolOutput` | Windows SMTC active media metadata |
| 26 | `inspect_screen` | Existing | Tier 1 | `Screenshot` | Opt-in local vision only (`local_private`, immediate temp cleanup) |
| 27 | `remember_fact` | Existing | Tier 1 | `PrivateMemory` / `UserPublic` | Tagged with tier & source in SQLite |
| 28 | `recall_memories` | Existing | Tier 0 | Filtered by caller brain | Gemini sees `cloud_safe` only; Ollama sees all |
| 29 | `forget_memory` | Existing | Tier 1 | `PrivateMemory` | Removes memory by key/id |
| 30 | `web_search` | Existing | Tier 0 | `WebExternal` | Marks turn tainted |
| 31 | `fetch_webpage` | Existing | Tier 0 | `WebExternal` | SSRF-validated public HTTPS/HTTP; marks turn tainted |
| 32 | `open_url` | Existing | Tier 1 | `UserPublic` | Escalates to Tier 2 if turn tainted |
| 33 | `list_calendar_events` | Existing | Tier 0 | `CalendarOrApi` | Read-only Google Calendar |
| 34 | `create_calendar_event` | Existing | **Tier 2** | `CalendarOrApi` | Idempotent check + click/key confirmation |
| 35 | `delete_calendar_event` | Implemented Stage 3 | **Tier 2** | `CalendarOrApi` | Irreversible external calendar delete (`"Delete my test event"`) |
| 36 | `list_tasks` | Implemented Stage 3 | Tier 0 | `CalendarOrApi` | Google Tasks (replaces deprecated Reminders API; `"List my Google Tasks"`) |
| 37 | `create_task` | Implemented Stage 3 | Tier 1 | `CalendarOrApi` | Idempotent Google Task creation (`"Add a Google Task to buy coffee"`) |
| 38 | `complete_task` | Implemented Stage 3 | Tier 1 | `CalendarOrApi` | Reversible completion toggle (`"Mark that task complete"`) |
| 39 | `delete_task` | Implemented Stage 3 | **Tier 2** | `CalendarOrApi` | Irreversible Google Task deletion (click/key only) |
| 40 | `search_emails` | Existing | Tier 0 | `CalendarOrApi` / `LocalPrivate` | Metadata/query; marks turn tainted |
| 41 | `read_email` | Existing + Hardened Stage 3 | Tier 0 | `LocalFileContent` (`local_private` default) | Blocked from Gemini unless `google_gemini_allow_gmail` toggled ON |
| 42 | `create_email_draft` | Existing | **Tier 2** | `CalendarOrApi` | Click/key confirmation |
| 43 | `send_email` | Existing | **Tier 2** | `CalendarOrApi` | External send — click/key confirmation |
| 44 | `search_contacts` | Implemented Stage 3 | Tier 0 | `CalendarOrApi` | Read-only Google People API (`contacts.readonly`) |
| 45 | `search_drive_files` | Implemented Stage 3 | Tier 0 | `CalendarOrApi` | Read-only Google Drive metadata |
| 46 | `read_drive_file` | Implemented Stage 3 | Tier 0 | `LocalFileContent` (`local_private` default) | Blocked from Gemini unless `google_gemini_allow_drive` toggled ON |
| 47 | `github_list_repos` | Existing | Tier 0 | `WebExternal` | Read-only GitHub API |
| 48 | `github_list_issues_and_prs` | Existing | Tier 0 | `WebExternal` | Marks turn tainted |
| 49 | `github_get_notifications` | Existing | Tier 0 | `WebExternal` | Marks turn tainted |
| 50 | `github_list_commits` | Existing | Tier 0 | `WebExternal` | Marks turn tainted |
| 51 | `github_create_issue` | Existing | **Tier 2** | `WebExternal` | External public/repo mutation |
| 52 | `github_comment_issue_or_pr` | Existing | **Tier 2** | `WebExternal` | External comment |
| 53 | `apple_music_search` | Existing | Tier 0 | `WebExternal` | iTunes search API |
| 54 | `apple_music_open` | Existing | Tier 1 | `UserPublic` | Opens `music://` URI; Tier 2 if tainted |
| 55 | `release_gpu` | Existing | Tier 1 | `LocalToolOutput` | Unloads Ollama model (`keep_alive=0`) |
| 56 | `restart_jarvis` | Existing | Tier 1 | `LocalToolOutput` | Clean zero-orphan relaunch |
| 57 | `handoff_to_gemini` | Existing -> Fixed Stage 2 | Tier 1 | `ApprovedSanitizedSummary` | Code-generated sanitized summary only |
| 58 | `request_local_action` | Implemented Stage 2 | Tier 1 (allowlist) / Tier 2 (else) | `ApprovedSanitizedSummary` | Untrusted Gemini -> Local allowlisted Tier 0/1 controls; returns code-templated summary only |
| 59 | `load_tool_group` | Implemented Stage 2 | Tier 0 | `LocalToolOutput` | Lazy tool group loader reducing Ollama schema tokens inside `num_ctx: 8192` |
| 60 | `kill_process` | Implemented Stage 2 | **Tier 2** | `LocalToolOutput` | Hard process termination (`Stop-Process -Force`); example: *"Force kill notepad.exe"* |
| 61 | `rgb_set_color` | Implemented Stage 3 | Tier 1 | `LocalToolOutput` | Loopback OpenRGB SDK (`127.0.0.1:6742` only; `"Set PC RGB to warm amber"`) |
| 62 | `rgb_set_effect` | Implemented Stage 3 | Tier 1 | `LocalToolOutput` | Loopback OpenRGB SDK (`"Set RGB effect to calm"`) |
| 63 | `rgb_set_brightness` | Implemented Stage 3 | Tier 1 | `LocalToolOutput` | Loopback OpenRGB SDK (`"Set RGB brightness to 50%"`) |
| 64 | `rgb_off` | Implemented Stage 3 | Tier 1 | `LocalToolOutput` | Loopback OpenRGB SDK (`"Turn off PC RGB"`) |
| 65 | `rgb_sync_jarvis_state` | Implemented Stage 3 | Tier 1 | `LocalToolOutput` | Match Jarvis HUD state via OpenRGB SDK |
| 66 | `diagnose_recent_crashes` | Implemented Stage 3 | Tier 0 | `LocalLog` (`local_private`) | Non-elevated Event Log (1000/1002/1001/41/WHEA) + WER + Reliability + user CrashDumps (`"Check crash logs"`) |
