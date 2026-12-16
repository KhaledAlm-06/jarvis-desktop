use crate::tools::safety::{canonicalize_path, create_timestamped_backup, is_sensitive_path, restore_backup_by_id};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use windows_sys::Win32::UI::Shell::{
    SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
    SHFILEOPSTRUCTW,
};

const EXCLUDED_DIRS: &[&str] = &[
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "appdata",
    "$recycle.bin",
    "system volume information",
    "node_modules",
    ".git",
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".docker",
    "target",
    "__pycache__",
];

pub fn is_excluded_dir_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    EXCLUDED_DIRS.iter().any(|&ex| low == ex)
}

fn is_path_inside_excluded(path: &Path) -> bool {
    if is_sensitive_path(path).is_some() {
        return true;
    }
    for comp in path.components() {
        if let std::path::Component::Normal(os) = comp {
            if is_excluded_dir_name(&os.to_string_lossy()) {
                return true;
            }
        }
    }
    false
}

pub fn default_search_roots(indexed_roots: &[String]) -> Vec<PathBuf> {
    if !indexed_roots.is_empty() {
        return indexed_roots
            .iter()
            .map(|r| canonicalize_path(r))
            .filter(|p| p.is_dir())
            .collect();
    }
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Users"));
    ["Desktop", "Documents", "Downloads", "Projects"]
        .iter()
        .map(|sub| home.join(sub))
        .filter(|p| p.is_dir())
        .collect()
}

/// Zero-resident-index file search:
/// 1) Uses Everything CLI (`es.exe`) when available.
/// 2) Falls back to a parallel native walker (`std::thread::scope`) across user/specified roots,
/// skipping Windows, Program Files, AppData, node_modules, `.git`, and `$Recycle.Bin`.
pub fn search_files_parallel(query: &str, roots: &[PathBuf], max_results: usize) -> Vec<Value> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let limit = max_results.clamp(1, 50);

    // Try Everything (`es.exe`) if available and searching default/user scopes
    if roots.iter().all(|r| !r.to_string_lossy().contains("jarvis_v5_test")) {
        let norm_roots: Vec<String> = roots
            .iter()
            .map(|r| canonicalize_path(&r.to_string_lossy()).to_string_lossy().to_ascii_lowercase())
            .collect();
        if let Ok(out) = std::process::Command::new("es.exe")
            .args(["-n", &limit.to_string(), "--", query])
            .creation_flags(0x0800_0000)
            .output()
        {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let mut hits = Vec::new();
                for line in stdout.lines() {
                    let p = PathBuf::from(line.trim());
                    let p_low = p.to_string_lossy().to_ascii_lowercase();
                    let in_root = norm_roots.is_empty()
                        || norm_roots.iter().any(|r| p_low.starts_with(r));
                    if in_root && p.exists() && !is_path_inside_excluded(&p) {
                        hits.push(json!({
                            "path": p.display().to_string(),
                            "name": p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                        }));
                    }
                }
                if !hits.is_empty() {
                    return hits;
                }
            }
        }
    }

    let tokens: Vec<String> = q.split_whitespace().map(String::from).collect();
    let results = Mutex::new(Vec::<Value>::new());
    let visited = AtomicUsize::new(0);
    let max_entries = 30_000usize;

    let seed_dirs: Vec<PathBuf> = roots.iter().filter(|p| p.is_dir()).cloned().collect();
    if seed_dirs.is_empty() {
        return Vec::new();
    }

    // Fan out one native thread per top-level root concurrently
    std::thread::scope(|scope| {
        for root in &seed_dirs {
            let results_ref = &results;
            let visited_ref = &visited;
            let tokens_ref = &tokens;
            scope.spawn(move || {
                let mut queue = VecDeque::new();
                queue.push_back((root.clone(), 0usize));
                while let Some((dir, depth)) = queue.pop_front() {
                    if results_ref.lock().unwrap_or_else(|e| e.into_inner()).len() >= limit
                        || visited_ref.load(Ordering::Relaxed) >= max_entries
                        || depth > 8
                    {
                        break;
                    }
                    let Ok(rd) = fs::read_dir(&dir) else {
                        continue;
                    };
                    for entry in rd.flatten() {
                        if visited_ref.fetch_add(1, Ordering::Relaxed) >= max_entries {
                            break;
                        }
                        if results_ref.lock().unwrap_or_else(|e| e.into_inner()).len() >= limit {
                            break;
                        }
                        let Ok(ft) = entry.file_type() else { continue };
                        if ft.is_symlink() {
                            continue;
                        }
                        let name = entry.file_name().to_string_lossy().to_string();
                        let path = entry.path();
                        if ft.is_dir() {
                            if !is_excluded_dir_name(&name) && depth < 8 {
                                queue.push_back((path, depth + 1));
                            }
                            continue;
                        }
                        if is_sensitive_path(&path).is_some() {
                            continue;
                        }
                        let full_low = path.to_string_lossy().to_ascii_lowercase();
                        if tokens_ref.iter().all(|t| full_low.contains(t.as_str())) {
                            let mut guard = results_ref.lock().unwrap_or_else(|e| e.into_inner());
                            if guard.len() < limit {
                                guard.push(json!({
                                    "path": path.display().to_string(),
                                    "name": name,
                                }));
                            }
                        }
                    }
                }
            });
        }
    });

    results.into_inner().unwrap_or_else(|e| e.into_inner())
}

pub fn list_directory_json(dir_raw: &str, max_entries: usize) -> Result<Value, String> {
    let dir = canonicalize_path(dir_raw);
    if !dir.is_dir() {
        return Err(format!("Directory not found: {}", dir.display()));
    }
    let lim = max_entries.clamp(1, 200);
    let mut entries = Vec::new();
    let rd = fs::read_dir(&dir).map_err(|e| e.to_string())?;
    for entry in rd.flatten().take(lim) {
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push(json!({
            "name": entry.file_name().to_string_lossy().to_string(),
            "path": entry.path().display().to_string(),
            "type": if is_dir { "dir" } else { "file" },
        }));
    }
    Ok(json!({ "ok": true, "path": dir.display().to_string(), "entries": entries }))
}

pub fn read_file_json(
    path_raw: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<Value, String> {
    let p = canonicalize_path(path_raw);
    if !p.is_file() {
        return Err(format!("File not found: {}", p.display()));
    }
    let meta = fs::metadata(&p).map_err(|e| format!("Failed reading metadata for {}: {e}", p.display()))?;
    if meta.len() > 4 * 1024 * 1024 {
        return Err(format!(
            "File too large to read directly ({} bytes > 4 MB limit)",
            meta.len()
        ));
    }
    let content = fs::read_to_string(&p).map_err(|e| format!("Failed reading {}: {e}", p.display()))?;
    let lines: Vec<&str> = content.lines().collect();
    let start = start_line.unwrap_or(1).max(1);
    let end = end_line
        .unwrap_or(lines.len().min(start.saturating_add(250)))
        .min(lines.len());
    let sliced = if start <= end && !lines.is_empty() {
        lines[start - 1..end].join("\n")
    } else {
        String::new()
    };
    Ok(json!({
        "ok": true,
        "path": p.display().to_string(),
        "totalLines": lines.len(),
        "content": sliced.chars().take(16_000).collect::<String>(),
    }))
}

pub fn search_in_files_json(
    dir_raw: &str,
    pattern: &str,
    ext_filter: Option<&str>,
    max_matches: usize,
) -> Result<Value, String> {
    let dir = canonicalize_path(dir_raw);
    if !dir.is_dir() {
        return Err(format!("Directory not found: {}", dir.display()));
    }
    let pat_low = pattern.trim().to_ascii_lowercase();
    if pat_low.is_empty() {
        return Err("Search pattern is required".into());
    }
    let limit = max_matches.clamp(1, 50);
    let mut matches = Vec::new();
    let mut visited_files = 0usize;
    let mut queue = VecDeque::from([(dir.clone(), 0usize)]);

    while let Some((cur, depth)) = queue.pop_front() {
        if matches.len() >= limit || depth > 6 || visited_files >= 20_000 {
            break;
        }
        let Ok(rd) = fs::read_dir(&cur) else { continue };
        for entry in rd.flatten() {
            if matches.len() >= limit || visited_files >= 20_000 {
                break;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            if ft.is_dir() {
                if !is_excluded_dir_name(&name) && is_sensitive_path(&path).is_none() {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            visited_files += 1;
            if is_sensitive_path(&path).is_some() {
                continue;
            }
            if let Some(ext) = ext_filter {
                let want = ext.trim().trim_start_matches('.').to_ascii_lowercase();
                let got = path
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                if !want.is_empty() && got != want {
                    continue;
                }
            }
            if entry.metadata().map(|m| m.len()).unwrap_or(u64::MAX) > 1_000_000 {
                continue;
            }
            if let Ok(txt) = fs::read_to_string(&path) {
                for (i, line) in txt.lines().enumerate() {
                    if line.to_ascii_lowercase().contains(&pat_low) {
                        matches.push(json!({
                            "path": path.display().to_string(),
                            "line": i + 1,
                            "text": line.chars().take(200).collect::<String>(),
                        }));
                        if matches.len() >= limit {
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok(json!({ "ok": true, "matches": matches }))
}

pub fn write_file_with_backup(path_raw: &str, content: &str) -> Result<(Value, Option<String>), String> {
    let p = canonicalize_path(path_raw);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let backup_id = if p.is_file() {
        let rec = create_timestamped_backup(&p, "write")
            .ok_or_else(|| format!("Refused overwrite: failed creating backup for {}", p.display()))?;
        Some(rec.backup_id)
    } else {
        None
    };
    fs::write(&p, content).map_err(|e| format!("Failed writing {}: {e}", p.display()))?;
    Ok((
        json!({
            "ok": true,
            "path": p.display().to_string(),
            "bytes": content.len(),
            "backupId": backup_id,
        }),
        backup_id,
    ))
}

pub fn edit_file_with_backup(
    path_raw: &str,
    old_text: &str,
    new_text: &str,
    replace_all: bool,
) -> Result<(Value, Option<String>), String> {
    if old_text.is_empty() {
        return Err("oldText must not be empty".into());
    }
    let p = canonicalize_path(path_raw);
    if !p.is_file() {
        return Err(format!("File not found: {}", p.display()));
    }
    let raw = fs::read_to_string(&p).map_err(|e| e.to_string())?;
    if !raw.contains(old_text) {
        return Err(format!("oldText not found in {}", p.display()));
    }
    let rec = create_timestamped_backup(&p, "edit")
        .ok_or_else(|| format!("Refused edit: failed creating backup for {}", p.display()))?;
    let backup_id = Some(rec.backup_id);
    let updated = if replace_all {
        raw.replace(old_text, new_text)
    } else {
        raw.replacen(old_text, new_text, 1)
    };
    fs::write(&p, updated).map_err(|e| e.to_string())?;
    Ok((
        json!({
            "ok": true,
            "path": p.display().to_string(),
            "backupId": backup_id,
        }),
        backup_id,
    ))
}

pub fn move_or_rename_with_backup(src_raw: &str, dst_raw: &str) -> Result<(Value, Option<String>), String> {
    let src = canonicalize_path(src_raw);
    let dst = canonicalize_path(dst_raw);
    if !src.exists() {
        return Err(format!("Source does not exist: {}", src.display()));
    }
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    if dst.is_file() {
        create_timestamped_backup(&dst, "move-overwrite")
            .ok_or_else(|| format!("Refused overwrite of existing destination {}: backup failed", dst.display()))?;
    }
    let backup_id = if src.is_file() {
        let rec = create_timestamped_backup(&src, "move")
            .ok_or_else(|| format!("Refused move: failed creating backup for {}", src.display()))?;
        Some(rec.backup_id)
    } else {
        None
    };
    fs::rename(&src, &dst).map_err(|e| e.to_string())?;
    Ok((
        json!({
            "ok": true,
            "from": src.display().to_string(),
            "to": dst.display().to_string(),
            "backupId": backup_id,
        }),
        backup_id,
    ))
}

pub fn delete_to_recycle_bin(path_raw: &str) -> Result<Value, String> {
    // Check raw/parent path symlink BEFORE full canonicalize so deleting a symlink unlinks ONLY the link.
    let trimmed = path_raw.trim().trim_matches('"');
    let raw_p = PathBuf::from(trimmed);
    if let Ok(meta) = fs::symlink_metadata(&raw_p) {
        if meta.file_type().is_symlink() {
            if raw_p.is_dir() {
                fs::remove_dir(&raw_p).map_err(|e| e.to_string())?;
            } else {
                fs::remove_file(&raw_p).map_err(|e| e.to_string())?;
            }
            return Ok(json!({ "ok": true, "unlinkedSymlink": raw_p.display().to_string(), "method": "symlink_unlink" }));
        }
    }

    let p = canonicalize_path(path_raw);
    if !p.exists() {
        return Err(format!("Target not found: {}", p.display()));
    }
    let abs = if p.is_absolute() {
        p
    } else {
        std::env::current_dir().map(|c| c.join(&p)).unwrap_or(p)
    };
    let mut wide: Vec<u16> = abs.as_os_str().encode_wide().collect();
    wide.push(0);
    wide.push(0); // Double null-terminated SHFILEOPSTRUCTW requirement

    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: wide.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 || op.fAnyOperationsAborted != 0 {
        return Err(format!(
            "Recycle Bin move failed (code {rc}, aborted={})",
            op.fAnyOperationsAborted
        ));
    }
    Ok(json!({ "ok": true, "trashed": abs.display().to_string(), "method": "recycle_bin" }))
}

pub fn undo_backup(backup_id: &str) -> Result<Value, String> {
    let msg = restore_backup_by_id(backup_id)?;
    Ok(json!({ "ok": true, "message": msg }))
}

pub fn open_file_or_folder_win(path_raw: &str, reveal: bool) -> Result<Value, String> {
    let p = canonicalize_path(path_raw);
    if !p.exists() {
        return Err(format!("Path does not exist: {}", p.display()));
    }
    if reveal && p.is_file() {
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", p.display()))
            .creation_flags(0x0800_0000)
            .spawn()
            .map_err(|e| e.to_string())?;
    } else {
        std::process::Command::new("explorer.exe")
            .arg(&p)
            .creation_flags(0x0800_0000)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(json!({ "ok": true, "opened": p.display().to_string() }))
}
