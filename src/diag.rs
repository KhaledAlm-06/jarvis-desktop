use chrono::Utc;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const MAX_LINES: usize = 3000;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagEntry {
    pub seq: u64,
    pub ts: String,
    pub level: LogLevel,
    pub category: String,
    pub message: String,
}

struct DiagBuffer {
    seq: u64,
    entries: VecDeque<DiagEntry>,
}

type SinkFn = Arc<dyn Fn(&DiagEntry) + Send + Sync>;

static BUFFER: OnceLock<Mutex<DiagBuffer>> = OnceLock::new();
static CONSOLE_SUBSCRIBED: AtomicBool = AtomicBool::new(false);
static SINK: OnceLock<Mutex<Option<SinkFn>>> = OnceLock::new();

fn buffer() -> &'static Mutex<DiagBuffer> {
    BUFFER.get_or_init(|| {
        Mutex::new(DiagBuffer {
            seq: 0,
            entries: VecDeque::with_capacity(MAX_LINES),
        })
    })
}

fn sink() -> &'static Mutex<Option<SinkFn>> {
    SINK.get_or_init(|| Mutex::new(None))
}

pub fn set_console_open(open: bool) {
    CONSOLE_SUBSCRIBED.store(open, Ordering::Relaxed);
}

pub fn is_console_open() -> bool {
    CONSOLE_SUBSCRIBED.load(Ordering::Relaxed)
}

pub fn set_sink<F>(f: F)
where
    F: Fn(&DiagEntry) + Send + Sync + 'static,
{
    let mut guard = sink().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Arc::new(f));
}

pub fn log(level: LogLevel, category: impl Into<String>, message: impl Into<String>) {
    let cat = category.into();
    let msg = crate::privacy::scrub_secrets_for_log(&message.into());
    let entry = {
        let mut guard = buffer().lock().unwrap_or_else(|e| e.into_inner());
        guard.seq += 1;
        let entry = DiagEntry {
            seq: guard.seq,
            ts: Utc::now().format("%H:%M:%S%.3f").to_string(),
            level,
            category: cat,
            message: msg,
        };
        if guard.entries.len() == MAX_LINES {
            guard.entries.pop_front();
        }
        guard.entries.push_back(entry.clone());
        entry
    };

    if is_console_open() {
        let cb_opt = {
            let guard = sink().lock().unwrap_or_else(|e| e.into_inner());
            guard.clone()
        };
        if let Some(cb) = cb_opt {
            cb(&entry);
        }
    }
}

pub fn debug(category: &str, message: impl Into<String>) {
    log(LogLevel::Debug, category, message);
}

pub fn info(category: &str, message: impl Into<String>) {
    log(LogLevel::Info, category, message);
}

pub fn warn(category: &str, message: impl Into<String>) {
    log(LogLevel::Warn, category, message);
}

pub fn error(category: &str, message: impl Into<String>) {
    log(LogLevel::Error, category, message);
}

pub fn snapshot() -> Vec<DiagEntry> {
    buffer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .iter()
        .cloned()
        .collect()
}

pub fn clear() {
    buffer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .clear();
}
