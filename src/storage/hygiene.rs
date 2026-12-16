use crate::config::app_data_dir;
use serde::Serialize;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const MAX_ROTATED: usize = 3;
static ROTATE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageBreakdown {
    pub models_mb: f64,
    pub runtime_mb: f64,
    pub webview_cache_mb: f64,
    pub logs_and_db_mb: f64,
    pub backups_mb: f64,
    pub total_mb: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanStorageResult {
    pub freed_mb: f64,
    pub deleted_files: usize,
}

pub fn append_with_rotation(path: &Path, line: &str) {
    let lock = ROTATE_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() >= MAX_LOG_BYTES {
            rotate_file(path);
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

fn rotate_file(path: &Path) {
    let base = path.display().to_string();
    let oldest = PathBuf::from(format!("{base}.{MAX_ROTATED}"));
    let _ = fs::remove_file(oldest);
    for idx in (1..MAX_ROTATED).rev() {
        let from = PathBuf::from(format!("{base}.{idx}"));
        let to = PathBuf::from(format!("{base}.{}", idx + 1));
        if from.exists() {
            let _ = fs::rename(&from, &to);
        }
    }
    let first = PathBuf::from(format!("{base}.1"));
    let _ = fs::rename(path, first);
}

fn dir_bytes_depth(dir: &Path, depth: usize) -> u64 {
    if depth > 24 || !dir.is_dir() {
        return 0;
    }
    let mut sum = 0u64;
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                sum = sum.saturating_add(dir_bytes_depth(&entry.path(), depth + 1));
            } else if let Ok(m) = entry.metadata() {
                sum = sum.saturating_add(m.len());
            }
        }
    }
    sum
}

fn dir_bytes(dir: &Path) -> u64 {
    dir_bytes_depth(dir, 0)
}

fn to_mb(b: u64) -> f64 {
    ((b as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0
}

pub fn measure_storage() -> StorageBreakdown {
    let root = app_data_dir();
    let local_wv = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("com.jarvis.v5");

    let models = dir_bytes(&root.join("models"));
    let runtime = dir_bytes(&root.join("runtime"));
    let webview = dir_bytes(&local_wv.join("EBWebView")).saturating_add(dir_bytes(&root.join("EBWebView")));
    let backups = dir_bytes(&root.join("backups"));

    let mut logs_db = 0u64;
    if let Ok(rd) = fs::read_dir(&root) {
        for entry in rd.flatten() {
            if entry.path().is_file() {
                logs_db = logs_db.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            }
        }
    }
    let total = models
        .saturating_add(runtime)
        .saturating_add(webview)
        .saturating_add(backups)
        .saturating_add(logs_db);
    StorageBreakdown {
        models_mb: to_mb(models),
        runtime_mb: to_mb(runtime),
        webview_cache_mb: to_mb(webview),
        logs_and_db_mb: to_mb(logs_db),
        backups_mb: to_mb(backups),
        total_mb: to_mb(total),
    }
}

pub fn clean_storage() -> CleanStorageResult {
    let root = app_data_dir();
    let mut freed = 0u64;
    let mut deleted = 0usize;
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(30 * 24 * 3600))
        .unwrap_or(SystemTime::UNIX_EPOCH);

    let bdir = root.join("backups");
    let mut removed_paths = HashSet::new();
    if let Ok(rd) = fs::read_dir(&bdir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Ok(m) = entry.metadata() {
                    let mod_time = m.modified().unwrap_or(SystemTime::now());
                    if mod_time < cutoff {
                        let len = m.len();
                        if fs::remove_file(&p).is_ok() {
                            freed = freed.saturating_add(len);
                            deleted += 1;
                            removed_paths.insert(p.display().to_string());
                        }
                    }
                }
            }
        }
    }

    // Prune rotated logs older than 30 days as well
    for base in ["audit.jsonl", "external-audit.jsonl", "backups-index.jsonl"] {
        for idx in 1..=MAX_ROTATED {
            let p = root.join(format!("{base}.{idx}"));
            if p.is_file() {
                if let Ok(m) = fs::metadata(&p) {
                    if m.modified().unwrap_or(SystemTime::now()) < cutoff {
                        let len = m.len();
                        if fs::remove_file(&p).is_ok() {
                            freed = freed.saturating_add(len);
                            deleted += 1;
                        }
                    }
                }
            }
        }
    }

    // Prune removed backup entries from backups-index.jsonl
    if !removed_paths.is_empty() {
        let idx_path = root.join("backups-index.jsonl");
        let lock = ROTATE_LOCK.get_or_init(|| Mutex::new(()));
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(raw) = fs::read_to_string(&idx_path) {
            let kept: Vec<&str> = raw
                .lines()
                .filter(|line| {
                    serde_json::from_str::<serde_json::Value>(line)
                        .ok()
                        .and_then(|v| v.get("backupPath").and_then(|s| s.as_str()).map(|s| !removed_paths.contains(s)))
                        .unwrap_or(true)
                })
                .collect();
            let _ = fs::write(&idx_path, if kept.is_empty() { String::new() } else { format!("{}\n", kept.join("\n")) });
        }
    }

    CleanStorageResult {
        freed_mb: to_mb(freed),
        deleted_files: deleted,
    }
}
