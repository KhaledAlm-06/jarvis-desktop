use crate::privacy::build_sanitized_summary;
use serde_json::{json, Value};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

/// Non-elevated, read-only local Windows crash & fault log diagnostics (`local_private`).
/// Inspects Application (`1000`, `1001`, `1002`), System (`41`, `1001`, WHEA `17-20`), WER reports,
/// Reliability Monitor (`Win32_ReliabilityRecords`), and user CrashDumps. Explicitly reports
/// admin-only locations (e.g. `C:\Windows\Minidump`) without attempting elevation.
pub fn diagnose_recent_crashes_action(hours_back: u32) -> Result<Value, String> {
    let hrs = hours_back.clamp(1, 720);
    let ps = format!(
        concat!(
            "$since = (Get-Date).AddHours(-{hrs}); ",
            "$events = @(); ",
            "foreach ($q in @(",
            "  @{{ Log='Application'; Ids=@(1000,1001,1002) }}, ",
            "  @{{ Log='System'; Ids=@(41,1001,17,18,19,20) }}",
            ")) {{ ",
            "  try {{ ",
            "    $found = Get-WinEvent -FilterHashtable @{{ LogName=$q.Log; Id=$q.Ids; StartTime=$since }} -MaxEvents 15 -ErrorAction Stop; ",
            "    foreach ($ev in $found) {{ ",
            "      $msg = if ($ev.Message) {{ ($ev.Message -replace '\\s+', ' ').Substring(0, [Math]::Min(320, ($ev.Message -replace '\\s+', ' ').Length)) }} else {{ '' }}; ",
            "      $events += [pscustomobject]@{{ log=$q.Log; eventId=$ev.Id; time=$ev.TimeCreated.ToString('o'); provider=$ev.ProviderName; level=$ev.LevelDisplayName; message=$msg }}; ",
            "    }} ",
            "  }} catch [Exception] {{ ",
            "    if ($_.Exception.Message -notmatch 'No events were found') {{ ",
            "      $events += [pscustomobject]@{{ log=$q.Log; eventId=$null; time=(Get-Date).ToString('o'); provider='WinEvent'; level='Note'; message=$_.Exception.Message }}; ",
            "    }} ",
            "  }} ",
            "}}; ",
            "$rel = @(); ",
            "try {{ ",
            "  $rel = @(Get-CimInstance -ClassName Win32_ReliabilityRecords -ErrorAction Stop | Where-Object {{ $_.TimeGenerated -ge $since }} | Select-Object -First 8 SourceName, ProductName, EventIdentifier, TimeGenerated, Message); ",
            "}} catch {{ }}; ",
            "$minidumpStatus = 'not_present'; ",
            "if (Test-Path 'C:\\Windows\\Minidump') {{ ",
            "  try {{ $null = Get-ChildItem 'C:\\Windows\\Minidump' -ErrorAction Stop; $minidumpStatus = 'accessible' }} ",
            "  catch [System.UnauthorizedAccessException] {{ $minidumpStatus = 'requires_admin_elevation' }} ",
            "  catch {{ $minidumpStatus = 'unreadable' }} ",
            "}}; ",
            "@{{ ok=$true; hoursBack={hrs}; events=$events; reliability=$rel; minidumpAccess=$minidumpStatus }} | ConvertTo-Json -Depth 4 -Compress"
        ),
        hrs = hrs
    );

    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("Crash log query failed: {e}"))?;

    let raw_out = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let parsed = serde_json::from_str::<Value>(&raw_out).unwrap_or_else(|_| {
        json!({
            "ok": false,
            "hoursBack": hrs,
            "events": [],
            "reliability": [],
            "minidumpAccess": "unknown",
            "stderr": String::from_utf8_lossy(&out.stderr).trim()
        })
    });

    // Scan user-accessible WER & CrashDumps directly in Rust (fast, zero admin)
    let mut user_wer = Vec::new();
    if let Some(la) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(&la);
        for rel in [
            "Microsoft\\Windows\\WER\\ReportArchive",
            "Microsoft\\Windows\\WER\\ReportQueue",
            "CrashDumps",
        ] {
            let dir = base.join(rel);
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for ent in rd.flatten().take(12) {
                    if let Ok(meta) = ent.metadata() {
                        let mtime = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        user_wer.push(json!({
                            "folder": rel,
                            "name": ent.file_name().to_string_lossy(),
                            "modifiedEpochSec": mtime,
                        }));
                    }
                }
            }
        }
    }

    let events = parsed
        .get("events")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut observed_evidence = Vec::new();
    let mut hypotheses = Vec::new();
    let mut saw_app_crash = false;
    let mut saw_kernel_power = false;
    let mut saw_whea = false;

    for ev in &events {
        let eid = ev.get("eventId").and_then(|v| v.as_i64()).unwrap_or(0);
        let msg = ev.get("message").and_then(|v| v.as_str()).unwrap_or("");
        let fault_module = extract_after_colon_token(msg, "Faulting module name:")
            .or_else(|| extract_after_colon_token(msg, "Faulting application name:"));
        let bugcheck = extract_bugcheck_code(msg);
        observed_evidence.push(json!({
            "log": ev.get("log"),
            "eventId": eid,
            "timestamp": ev.get("time"),
            "provider": ev.get("provider"),
            "faultingModule": fault_module,
            "bugcheckCode": bugcheck,
            "excerpt": msg,
        }));
        if matches!(eid, 1000 | 1002 | 1001) && ev.get("log").and_then(|v| v.as_str()) == Some("Application") {
            saw_app_crash = true;
        }
        if eid == 41 {
            saw_kernel_power = true;
        }
        if matches!(eid, 17 | 18 | 19 | 20) {
            saw_whea = true;
        }
    }

    if saw_app_crash {
        hypotheses.push("Application faults (Event ID 1000/1002/1001) observed; inspect the cited faulting module/runtime or update the crashing application.");
    }
    if saw_kernel_power {
        hypotheses.push("Kernel-Power Event ID 41 indicates an unexpected shutdown/reboot; correlate adjacent BugCheck 1001 or WHEA events before changing power/GPU settings.");
    }
    if saw_whea {
        hypotheses.push("WHEA hardware error events (17-20) detected; check PCIe/GPU/RAM stability, temperatures, and stock clocks.");
    }
    if observed_evidence.is_empty() && user_wer.is_empty() {
        hypotheses.push("No crash Event IDs (1000/1001/1002/41/WHEA) found in the requested window.");
    }

    let minidump_access = parsed
        .get("minidumpAccess")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let admin_note = if minidump_access == "requires_admin_elevation" {
        Some("C:\\Windows\\Minidump requires Administrator elevation and was skipped (Jarvis runs non-elevated).")
    } else {
        None
    };

    let summary_outcome = format!(
        "{} event(s), {} WER/dump item(s)",
        observed_evidence.len(),
        user_wer.len()
    );
    let sanitized_summary = build_sanitized_summary("crash_diagnosis", &summary_outcome);

    Ok(json!({
        "ok": true,
        "localPrivate": true,
        "hoursBack": hrs,
        "observedEvidence": observed_evidence,
        "reliabilityRecords": parsed.get("reliability").cloned().unwrap_or_else(|| json!([])),
        "userWerAndDumps": user_wer,
        "minidumpAccess": minidump_access,
        "adminOnlyNote": admin_note,
        "hypotheses": hypotheses,
        "sanitizedSummary": sanitized_summary,
    }))
}

fn extract_after_colon_token(msg: &str, label: &str) -> Option<String> {
    let idx = msg.find(label)?;
    let rest = msg[idx + label.len()..].trim();
    let tok = rest.split(&[',', ';', ' '][..]).next()?.trim();
    if tok.is_empty() {
        None
    } else {
        Some(tok.to_string())
    }
}

fn extract_bugcheck_code(msg: &str) -> Option<String> {
    for tok in msg.split_whitespace() {
        let clean = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != 'x' && c != 'X');
        if clean.starts_with("0x") || clean.starts_with("0X") {
            if clean.len() >= 4 && clean[2..].chars().all(|c| c.is_ascii_hexdigit()) {
                return Some(clean.to_string());
            }
        }
    }
    None
}
