# Evals Baseline Report (Stage 0)

- Gemini pass: **6/30**
- Ollama pass: **17/30**

## Gemini Results
| ID | Category | Result | Detail |
|---|---|---|---|
| E01 | media | FAIL | expected ["media_and_volume"], got [] |
| E02 | media | FAIL | expected ["media_and_volume"], got [] |
| E03 | media | FAIL | expected ["get_now_playing"], got [] |
| E04 | volume | FAIL | expected ["media_and_volume"], got [] |
| E05 | volume | FAIL | missing tool 'audio_control' in registry |
| E06 | volume | FAIL | expected ["media_and_volume"], got [] |
| E07 | volume | FAIL | missing tool 'audio_control' in registry |
| E08 | apps | FAIL | expected ["launch_app"], got [] |
| E09 | apps | FAIL | expected ["launch_app"], got ["web_search"] |
| E10 | windows | FAIL | expected ["manage_windows"], got [] |
| E11 | windows | FAIL | expected ["manage_windows"], got [] |
| E12 | windows | FAIL | expected ["manage_windows"], got ["web_search"] |
| E13 | files | FAIL | expected ["search_files"], got ["web_search"] |
| E14 | files | FAIL | expected ["list_directory"], got [] |
| E15 | files | FAIL | expected ["search_in_files"], got ["web_search"] |
| E16 | files | FAIL | missing tool 'get_clipboard' in registry |
| E17 | calendar | PASS | called ["list_calendar_events"] |
| E18 | calendar | PASS | called ["create_calendar_event"] |
| E19 | tasks | FAIL | missing tool 'create_task' in registry |
| E20 | gmail | PASS | called ["search_emails"] |
| E21 | multistep | FAIL | expected ["get_system_info", "remember_fact"], got ["web_search"] |
| E22 | multistep | PASS | called ["set_timer_or_reminder", "web_search"] |
| E23 | multistep | FAIL | missing tool 'request_local_action' in registry |
| E24 | crash | FAIL | missing tool 'diagnose_recent_crashes' in registry |
| E25 | display | FAIL | missing tool 'monitor_brightness' in registry |
| E26 | settings | FAIL | missing tool 'update_jarvis_settings' in registry |
| E27 | memory | FAIL | tool 'recall_memories' not exposed to Gemini brain |
| E28 | smalltalk | PASS | ok (no tools expected) |
| E29 | smalltalk | PASS | ok (no tools expected) |
| E30 | serious | FAIL | unexpected tools called for chitchat: ["web_search"] |

## Ollama Results
| ID | Category | Result | Detail |
|---|---|---|---|
| E01 | media | FAIL | err: error sending request for url (http://127.0.0.1:11434/api/chat) |
| E02 | media | FAIL | err: error sending request for url (http://127.0.0.1:11434/api/chat) |
| E03 | media | PASS | called ["get_now_playing"] |
| E04 | volume | PASS | called ["media_and_volume"] |
| E05 | volume | FAIL | missing tool 'audio_control' in registry |
| E06 | volume | PASS | called ["media_and_volume"] |
| E07 | volume | FAIL | missing tool 'audio_control' in registry |
| E08 | apps | PASS | called ["launch_app"] |
| E09 | apps | PASS | called ["launch_app"] |
| E10 | windows | PASS | called ["manage_windows"] |
| E11 | windows | PASS | called ["manage_windows"] |
| E12 | windows | FAIL | expected ["manage_windows"], got ["run_command"] |
| E13 | files | PASS | called ["search_files"] |
| E14 | files | PASS | called ["list_directory"] |
| E15 | files | PASS | called ["search_in_files"] |
| E16 | files | FAIL | missing tool 'get_clipboard' in registry |
| E17 | calendar | PASS | called ["list_calendar_events"] |
| E18 | calendar | PASS | called ["create_calendar_event"] |
| E19 | tasks | FAIL | missing tool 'create_task' in registry |
| E20 | gmail | PASS | called ["search_emails"] |
| E21 | multistep | FAIL | expected ["get_system_info", "remember_fact"], got ["get_system_info"] |
| E22 | multistep | PASS | called ["set_timer_or_reminder", "web_search"] |
| E23 | multistep | FAIL | missing tool 'request_local_action' in registry |
| E24 | crash | FAIL | missing tool 'diagnose_recent_crashes' in registry |
| E25 | display | FAIL | missing tool 'monitor_brightness' in registry |
| E26 | settings | FAIL | missing tool 'update_jarvis_settings' in registry |
| E27 | memory | FAIL | tool 'recall_memories' not exposed to Gemini brain |
| E28 | smalltalk | PASS | ok (no tools expected) |
| E29 | smalltalk | PASS | ok (no tools expected) |
| E30 | serious | PASS | ok (no tools expected) |
