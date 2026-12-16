use crate::config::{app_data_dir, legacy_electron_data_dir, legacy_v4_data_dir};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntry {
    pub id: String,
    pub category: String,
    pub key: String,
    pub content: String,
    #[serde(default = "default_tier")]
    pub tier: String,
    #[serde(default = "default_source")]
    pub source: String,
    pub created_at: i64,
    pub updated_at: i64,
}

fn default_tier() -> String {
    "cloud_safe".to_string()
}

fn default_source() -> String {
    "user_direct".to_string()
}

fn normalize_tier(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "local_private" | "local" | "private" => "local_private",
        "sanitized_summary" | "sanitized" | "summary" => "sanitized_summary",
        _ => "cloud_safe",
    }
}

fn normalize_source(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        "user_direct".into()
    } else {
        s
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredTurn {
    pub id: i64,
    pub session_id: String,
    pub role: String,
    pub content: String,
    pub engine: String,
    pub tier: String,
    pub source: String,
    pub tool_summary: String,
    pub created_at: i64,
}

#[derive(Clone)]
pub struct MemoryStore {
    conn: Arc<Mutex<Connection>>,
}

impl MemoryStore {
    pub fn open_default() -> Result<Self, String> {
        let dir = app_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("jarvis-memory.sqlite");
        let is_new = !db_path.is_file();
        let store = Self::open_path(&db_path)?;
        let already_migrated = store.is_legacy_migrated();

        if is_new && !already_migrated {
            for candidate in [
                legacy_v4_data_dir().join("jarvis-memory.sqlite"),
                legacy_electron_data_dir().join("jarvis-memory.sqlite"),
            ] {
                if candidate.is_file() {
                    if let Ok(leg) = Self::open_path(&candidate) {
                        let list = leg.list(500);
                        if !list.is_empty() {
                            for entry in list {
                                let _ = store.upsert(&entry.category, &entry.key, &entry.content);
                            }
                            break;
                        }
                    }
                }
            }
            store.mark_legacy_migrated();
        }
        Ok(store)
    }

    fn is_legacy_migrated(&self) -> bool {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT COUNT(*) FROM meta WHERE k = 'legacy_migrated'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
            > 0
    }

    fn mark_legacy_migrated(&self) {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let _ = conn.execute(
            "INSERT OR REPLACE INTO meta (k, v) VALUES ('legacy_migrated', '1')",
            [],
        );
    }

    pub fn open_path(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|e| e.to_string())?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA cache_size = -1000;
             CREATE TABLE IF NOT EXISTS meta (
               k TEXT PRIMARY KEY,
               v TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS memories (
               id TEXT PRIMARY KEY,
               category TEXT NOT NULL,
               key TEXT NOT NULL UNIQUE,
               content TEXT NOT NULL,
               tier TEXT NOT NULL DEFAULT 'cloud_safe',
               source TEXT NOT NULL DEFAULT 'user_direct',
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS conversation_turns (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               session_id TEXT NOT NULL,
               role TEXT NOT NULL,
               content TEXT NOT NULL,
               engine TEXT NOT NULL,
               tier TEXT NOT NULL DEFAULT 'cloud_safe',
               source TEXT NOT NULL DEFAULT 'user_direct',
               tool_summary TEXT NOT NULL DEFAULT '',
               created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_turns_session ON conversation_turns(session_id, id DESC);",
        )
        .map_err(|e| e.to_string())?;
        let mut has_tier = false;
        let mut has_source = false;
        if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(memories)") {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
                for name in rows.flatten() {
                    if name == "tier" {
                        has_tier = true;
                    } else if name == "source" {
                        has_source = true;
                    }
                }
            }
        }
        if !has_tier {
            let _ = conn.execute(
                "ALTER TABLE memories ADD COLUMN tier TEXT NOT NULL DEFAULT 'cloud_safe'",
                [],
            );
        }
        if !has_source {
            let _ = conn.execute(
                "ALTER TABLE memories ADD COLUMN source TEXT NOT NULL DEFAULT 'user_direct'",
                [],
            );
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn upsert(&self, category: &str, key: &str, content: &str) -> Result<MemoryEntry, String> {
        self.upsert_with_meta(category, key, content, "cloud_safe", "user_direct")
    }

    pub fn upsert_with_meta(
        &self,
        category: &str,
        key: &str,
        content: &str,
        tier: &str,
        source: &str,
    ) -> Result<MemoryEntry, String> {
        let clean_key = key.trim().to_ascii_lowercase().replace(' ', "_");
        let clean_cat = category.trim().to_string();
        let clean_content = content.trim().to_string();
        if clean_key.is_empty() || clean_content.is_empty() {
            return Err("Memory key and content are required".into());
        }
        let mut resolved_tier = normalize_tier(tier);
        if resolved_tier == "cloud_safe"
            && !crate::privacy::scan_sensitive(&clean_content).is_empty()
        {
            resolved_tier = "local_private";
        }
        let resolved_source = normalize_source(source);
        let now = now_unix_ms();
        let id = uuid::Uuid::new_v4().to_string();

        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO memories (id, category, key, content, tier, source, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(key) DO UPDATE SET
               category = excluded.category,
               content = excluded.content,
               tier = excluded.tier,
               source = excluded.source,
               updated_at = excluded.updated_at",
            params![id, clean_cat, clean_key, clean_content, resolved_tier, resolved_source, now],
        )
        .map_err(|e| e.to_string())?;

        let mut stmt = conn
            .prepare("SELECT id, category, key, content, tier, source, created_at, updated_at FROM memories WHERE key = ?1")
            .map_err(|e| e.to_string())?;
        stmt.query_row(params![clean_key], Self::map_memory_row)
            .map_err(|e| e.to_string())
    }

    pub fn update_memory(
        &self,
        id_or_key: &str,
        category: &str,
        content: &str,
        tier: &str,
    ) -> Result<MemoryEntry, String> {
        let raw = id_or_key.trim();
        let clean_cat = category.trim().to_string();
        let clean_content = content.trim().to_string();
        if raw.is_empty() || clean_content.is_empty() {
            return Err("Memory id and non-empty content are required".into());
        }
        let mut resolved_tier = normalize_tier(tier);
        if resolved_tier == "cloud_safe"
            && !crate::privacy::scan_sensitive(&clean_content).is_empty()
        {
            resolved_tier = "local_private";
        }
        let now = now_unix_ms();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let changed = conn
            .execute(
                "UPDATE memories SET category = ?1, content = ?2, tier = ?3, updated_at = ?4
                 WHERE id = ?5 OR LOWER(key) = ?6",
                params![clean_cat, clean_content, resolved_tier, now, raw, raw.to_ascii_lowercase()],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err("Memory entry not found".into());
        }
        let mut stmt = conn
            .prepare("SELECT id, category, key, content, tier, source, created_at, updated_at FROM memories WHERE id = ?1 OR LOWER(key) = ?2 LIMIT 1")
            .map_err(|e| e.to_string())?;
        stmt.query_row(params![raw, raw.to_ascii_lowercase()], Self::map_memory_row)
            .map_err(|e| e.to_string())
    }

    fn map_memory_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryEntry> {
        Ok(MemoryEntry {
            id: r.get(0)?,
            category: r.get(1)?,
            key: r.get(2)?,
            content: r.get(3)?,
            tier: r.get(4)?,
            source: r.get(5)?,
            created_at: r.get(6)?,
            updated_at: r.get(7)?,
        })
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<MemoryEntry> {
        self.search_filtered(query, None, false, limit)
    }

    /// Engine-aware projection: when `is_cloud` is true, `local_private` memories are NEVER returned.
    pub fn search_for_engine(&self, query: &str, is_cloud: bool, limit: usize) -> Vec<MemoryEntry> {
        self.search_filtered(query, None, is_cloud, limit)
    }

    pub fn list_filtered(&self, query: &str, tier: Option<&str>, limit: usize) -> Vec<MemoryEntry> {
        self.search_filtered(query, tier, false, limit)
    }

    fn search_filtered(
        &self,
        query: &str,
        tier: Option<&str>,
        cloud_only: bool,
        limit: usize,
    ) -> Vec<MemoryEntry> {
        let q = query.trim();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let lim = limit.clamp(1, 200) as i64;
        let tier_filter = tier.filter(|t| !t.trim().is_empty()).map(normalize_tier);

        if q.is_empty() {
            if let Some(tf) = tier_filter.filter(|_| !cloud_only) {
                let Ok(mut stmt) = conn.prepare(
                    "SELECT id, category, key, content, tier, source, created_at, updated_at
                     FROM memories WHERE tier = ?1 ORDER BY updated_at DESC LIMIT ?2",
                ) else {
                    return Vec::new();
                };
                return stmt
                    .query_map(params![tf, lim], Self::map_memory_row)
                    .map(|rows| rows.filter_map(Result::ok).collect())
                    .unwrap_or_default();
            }
            let sql = format!(
                "SELECT id, category, key, content, tier, source, created_at, updated_at
                 FROM memories{} ORDER BY updated_at DESC LIMIT ?1",
                if cloud_only {
                    " WHERE tier IN ('cloud_safe', 'sanitized_summary')"
                } else {
                    ""
                }
            );
            let Ok(mut stmt) = conn.prepare(&sql) else {
                return Vec::new();
            };
            return stmt
                .query_map(params![lim], Self::map_memory_row)
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default();
        }

        let escaped = q
            .to_ascii_lowercase()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        if let Some(tf) = tier_filter.filter(|_| !cloud_only) {
            let Ok(mut stmt) = conn.prepare(
                "SELECT id, category, key, content, tier, source, created_at, updated_at
                 FROM memories
                 WHERE tier = ?3 AND (LOWER(key) LIKE ?1 ESCAPE '\\' OR LOWER(content) LIKE ?1 ESCAPE '\\' OR LOWER(category) LIKE ?1 ESCAPE '\\')
                 ORDER BY updated_at DESC LIMIT ?2",
            ) else {
                return Vec::new();
            };
            return stmt
                .query_map(params![pattern, lim, tf], Self::map_memory_row)
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default();
        }

        let sql = format!(
            "SELECT id, category, key, content, tier, source, created_at, updated_at
             FROM memories
             WHERE (LOWER(key) LIKE ?1 ESCAPE '\\' OR LOWER(content) LIKE ?1 ESCAPE '\\' OR LOWER(category) LIKE ?1 ESCAPE '\\'){}
             ORDER BY updated_at DESC LIMIT ?2",
            if cloud_only {
                " AND tier IN ('cloud_safe', 'sanitized_summary')"
            } else {
                ""
            }
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return Vec::new();
        };
        stmt.query_map(params![pattern, lim], Self::map_memory_row)
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn list(&self, limit: usize) -> Vec<MemoryEntry> {
        self.list_filtered("", None, limit)
    }

    pub fn export_json(&self) -> Result<String, String> {
        let memories = self.list(200);
        let turns = self.recent_turns_for_engine(None, false, 100);
        serde_json::to_string_pretty(&serde_json::json!({
            "exportedAt": now_unix_ms(),
            "memories": memories,
            "recentTurns": turns,
        }))
        .map_err(|e| e.to_string())
    }

    pub fn append_turn(
        &self,
        session_id: &str,
        role: &str,
        content: &str,
        engine: &str,
        tier: &str,
        source: &str,
        tool_summary: &str,
    ) -> Result<(), String> {
        let clean = content.trim();
        if clean.is_empty() {
            return Ok(());
        }
        let mut resolved_tier = normalize_tier(tier);
        if resolved_tier == "cloud_safe" && !crate::privacy::scan_sensitive(clean).is_empty() {
            resolved_tier = "local_private";
        }
        let now = now_unix_ms();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO conversation_turns (session_id, role, content, engine, tier, source, tool_summary, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                session_id.trim(),
                role.trim(),
                clean,
                engine.trim(),
                resolved_tier,
                normalize_source(source),
                tool_summary.trim(),
                now
            ],
        )
        .map_err(|e| e.to_string())?;
        let _ = conn.execute(
            "DELETE FROM conversation_turns WHERE id NOT IN (SELECT id FROM conversation_turns ORDER BY id DESC LIMIT 500)",
            [],
        );
        Ok(())
    }

    pub fn recent_turns_for_engine(
        &self,
        session_id: Option<&str>,
        is_cloud: bool,
        limit: usize,
    ) -> Vec<StoredTurn> {
        let lim = limit.clamp(1, 100) as i64;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tier_clause = if is_cloud {
            " AND tier IN ('cloud_safe', 'sanitized_summary')"
        } else {
            ""
        };
        let mut out: Vec<StoredTurn> = if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
            let sql = format!(
                "SELECT id, session_id, role, content, engine, tier, source, tool_summary, created_at
                 FROM conversation_turns WHERE session_id = ?1{tier_clause}
                 ORDER BY id DESC LIMIT ?2"
            );
            let Ok(mut stmt) = conn.prepare(&sql) else {
                return Vec::new();
            };
            stmt.query_map(params![sid.trim(), lim], Self::map_turn_row)
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        } else {
            let sql = format!(
                "SELECT id, session_id, role, content, engine, tier, source, tool_summary, created_at
                 FROM conversation_turns WHERE 1=1{tier_clause}
                 ORDER BY id DESC LIMIT ?1"
            );
            let Ok(mut stmt) = conn.prepare(&sql) else {
                return Vec::new();
            };
            stmt.query_map(params![lim], Self::map_turn_row)
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        };
        out.reverse();
        out
    }

    pub fn clear_turns(&self, session_id: Option<&str>) -> usize {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
            conn.execute(
                "DELETE FROM conversation_turns WHERE session_id = ?1",
                params![sid.trim()],
            )
            .unwrap_or(0)
        } else {
            conn.execute("DELETE FROM conversation_turns", [])
                .unwrap_or(0)
        }
    }

    fn map_turn_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredTurn> {
        Ok(StoredTurn {
            id: r.get(0)?,
            session_id: r.get(1)?,
            role: r.get(2)?,
            content: r.get(3)?,
            engine: r.get(4)?,
            tier: r.get(5)?,
            source: r.get(6)?,
            tool_summary: r.get(7)?,
            created_at: r.get(8)?,
        })
    }

    pub fn forget(&self, key_or_id: &str) -> usize {
        let raw = key_or_id.trim();
        let k = raw.to_ascii_lowercase().replace(' ', "_");
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "DELETE FROM memories WHERE LOWER(key) = ?1 OR LOWER(key) = ?2 OR id = ?3",
            params![k, raw.to_ascii_lowercase(), raw],
        )
        .unwrap_or(0)
    }

    pub fn clear_all(&self) -> usize {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let a = conn.execute("DELETE FROM memories", []).unwrap_or(0);
        let b = conn.execute("DELETE FROM conversation_turns", []).unwrap_or(0);
        a + b
    }
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
