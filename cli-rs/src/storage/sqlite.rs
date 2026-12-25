//! WAL-mode SQLite implementation of `SessionStore`.

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::agent::turn_state::{ToolCallStatus, ToolExecutionRecord};
use crate::error::{ChampError, ChampResult};
use crate::session::is_valid_session_id;

use super::migrations::run_migrations;
use super::{CheckpointRecord, SessionRecord, SessionSearchHit, SessionStore};

/// Thread-safe SQLite session store backed by WAL mode and busy timeouts.
pub struct SqliteSessionStore {
    conn: Mutex<Connection>,
}

impl SqliteSessionStore {
    /// Open (or create) a persistent SQLite database at `path` and run migrations.
    pub fn open(path: &Path) -> ChampResult<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                ChampError::io(format!("create db directory {}", parent.display()), e)
            })?;
        }
        let mut conn = Connection::open(path).map_err(|e| {
            ChampError::session(format!("failed to open sqlite db {}: {e}", path.display()))
        })?;
        configure_connection(&conn)?;
        run_migrations(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Create an isolated in-memory SQLite store (ideal for deterministic unit tests).
    pub fn open_in_memory() -> ChampResult<Self> {
        let mut conn = Connection::open_in_memory()
            .map_err(|e| ChampError::session(format!("failed to open in-memory sqlite: {e}")))?;
        configure_connection(&conn)?;
        run_migrations(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> ChampResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| ChampError::internal("sqlite connection mutex poisoned"))
    }

    /// Non-destructively import legacy `.champ/sessions/*.jsonl` files into SQLite.
    /// Existing sessions already present in SQLite are skipped.
    pub fn import_legacy_jsonl_dir(&self, workspace: &Path) -> ChampResult<usize> {
        let summaries = crate::session::list_sessions(workspace).map_err(ChampError::session)?;
        let mut imported = 0usize;
        for summary in summaries {
            if self.get_session(&summary.id)?.is_some() {
                continue;
            }
            let replay = crate::session::load_session_replay(workspace, &summary.id)
                .map_err(ChampError::session)?;
            self.upsert_session(&summary.id, None, None, None)?;
            if !replay.messages.is_empty() {
                self.append_messages(&summary.id, "legacy-import", &replay.messages)?;
            }
            imported += 1;
        }
        Ok(imported)
    }
}

fn configure_connection(conn: &Connection) -> ChampResult<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;
         PRAGMA synchronous = NORMAL;",
    )
    .map_err(|e| ChampError::session(format!("failed to configure sqlite pragmas: {e}")))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn validate_id(id: &str) -> ChampResult<()> {
    if !is_valid_session_id(id) {
        return Err(ChampError::validation(
            "session_id",
            format!("invalid session id '{id}'"),
        ));
    }
    Ok(())
}

fn extract_plain_text(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn status_to_str(status: ToolCallStatus) -> &'static str {
    match status {
        ToolCallStatus::Pending => "pending",
        ToolCallStatus::Running => "running",
        ToolCallStatus::Succeeded => "succeeded",
        ToolCallStatus::Failed => "failed",
        ToolCallStatus::Cancelled => "cancelled",
    }
}

fn str_to_status(raw: &str) -> ToolCallStatus {
    match raw {
        "running" => ToolCallStatus::Running,
        "succeeded" => ToolCallStatus::Succeeded,
        "failed" => ToolCallStatus::Failed,
        "cancelled" => ToolCallStatus::Cancelled,
        _ => ToolCallStatus::Pending,
    }
}

impl SessionStore for SqliteSessionStore {
    fn upsert_session(
        &self,
        id: &str,
        title: Option<&str>,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> ChampResult<SessionRecord> {
        validate_id(id)?;
        let now = now_secs() as i64;
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO sessions (id, title, created_at, updated_at, active_provider, active_model)
             VALUES (?1, ?2, ?3, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               title = COALESCE(excluded.title, sessions.title),
               updated_at = excluded.updated_at,
               active_provider = COALESCE(excluded.active_provider, sessions.active_provider),
               active_model = COALESCE(excluded.active_model, sessions.active_model)",
            params![id, title, now, provider, model],
        )
        .map_err(|e| ChampError::session(format!("upsert_session failed: {e}")))?;

        drop(conn);
        self.get_session(id)?
            .ok_or_else(|| ChampError::internal("upserted session missing on readback"))
    }

    fn get_session(&self, id: &str) -> ChampResult<Option<SessionRecord>> {
        validate_id(id)?;
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT s.id, s.title, s.created_at, s.updated_at, s.parent_session_id,
                    s.active_provider, s.active_model,
                    (SELECT COUNT(1) FROM messages m WHERE m.session_id = s.id)
             FROM sessions s
             WHERE s.id = ?1",
            params![id],
            |row| {
                Ok(SessionRecord {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    created_at: row.get::<_, i64>(2)? as u64,
                    updated_at: row.get::<_, i64>(3)? as u64,
                    parent_session_id: row.get(4)?,
                    active_provider: row.get(5)?,
                    active_model: row.get(6)?,
                    message_count: row.get::<_, i64>(7)? as usize,
                })
            },
        )
        .optional()
        .map_err(|e| ChampError::session(format!("get_session failed: {e}")))
    }

    fn list_sessions(&self, limit: usize) -> ChampResult<Vec<SessionRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT s.id, s.title, s.created_at, s.updated_at, s.parent_session_id,
                        s.active_provider, s.active_model,
                        (SELECT COUNT(1) FROM messages m WHERE m.session_id = s.id)
                 FROM sessions s
                 ORDER BY s.updated_at DESC
                 LIMIT ?1",
            )
            .map_err(|e| ChampError::session(format!("prepare list_sessions failed: {e}")))?;

        let rows = stmt
            .query_map(params![limit.max(1) as i64], |row| {
                Ok(SessionRecord {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    created_at: row.get::<_, i64>(2)? as u64,
                    updated_at: row.get::<_, i64>(3)? as u64,
                    parent_session_id: row.get(4)?,
                    active_provider: row.get(5)?,
                    active_model: row.get(6)?,
                    message_count: row.get::<_, i64>(7)? as usize,
                })
            })
            .map_err(|e| ChampError::session(format!("list_sessions query failed: {e}")))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| ChampError::session(format!("list_sessions row decode failed: {e}")))
    }

    fn rename_session(&self, id: &str, new_title: &str) -> ChampResult<bool> {
        validate_id(id)?;
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return Err(ChampError::validation(
                "title",
                "session title cannot be empty",
            ));
        }
        let conn = self.lock_conn()?;
        let changed = conn
            .execute(
                "UPDATE sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
                params![trimmed, now_secs() as i64, id],
            )
            .map_err(|e| ChampError::session(format!("rename_session failed: {e}")))?;
        Ok(changed > 0)
    }

    fn delete_session(&self, id: &str) -> ChampResult<bool> {
        validate_id(id)?;
        let conn = self.lock_conn()?;
        let changed = conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![id])
            .map_err(|e| ChampError::session(format!("delete_session failed: {e}")))?;
        Ok(changed > 0)
    }

    fn append_messages(
        &self,
        session_id: &str,
        turn_id: &str,
        messages: &[Value],
    ) -> ChampResult<i64> {
        validate_id(session_id)?;
        let mut conn = self.lock_conn()?;
        let now = now_secs() as i64;
        let tx = conn
            .transaction()
            .map_err(|e| ChampError::session(format!("begin append_messages tx failed: {e}")))?;

        tx.execute(
            "INSERT OR IGNORE INTO sessions (id, created_at, updated_at) VALUES (?1, ?2, ?2)",
            params![session_id, now],
        )
        .map_err(|e| ChampError::session(format!("ensure session row failed: {e}")))?;

        let base_seq: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .map_err(|e| ChampError::session(format!("read max seq failed: {e}")))?;

        let mut last_seq = base_seq - 1;
        for (offset, msg) in messages.iter().enumerate() {
            let seq = base_seq + offset as i64;
            let role = msg
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let content_json = serde_json::to_string(msg)
                .map_err(|e| ChampError::session(format!("serialize message failed: {e}")))?;
            let plain_text = extract_plain_text(msg);
            tx.execute(
                "INSERT INTO messages (session_id, seq, turn_id, role, content_json, plain_text, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![session_id, seq, turn_id, role, content_json, plain_text, now],
            )
            .map_err(|e| ChampError::session(format!("insert message failed: {e}")))?;
            last_seq = seq;
        }

        tx.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![now, session_id],
        )
        .map_err(|e| ChampError::session(format!("update session timestamp failed: {e}")))?;

        tx.commit()
            .map_err(|e| ChampError::session(format!("commit append_messages tx failed: {e}")))?;
        Ok(last_seq)
    }

    fn load_messages(&self, session_id: &str, after_seq: Option<i64>) -> ChampResult<Vec<Value>> {
        validate_id(session_id)?;
        let conn = self.lock_conn()?;
        let min_seq = after_seq.unwrap_or(0);
        let mut stmt = conn
            .prepare(
                "SELECT content_json FROM messages
                 WHERE session_id = ?1 AND seq > ?2
                 ORDER BY seq ASC",
            )
            .map_err(|e| ChampError::session(format!("prepare load_messages failed: {e}")))?;

        let rows = stmt
            .query_map(params![session_id, min_seq], |row| row.get::<_, String>(0))
            .map_err(|e| ChampError::session(format!("load_messages query failed: {e}")))?;

        let mut out = Vec::new();
        for raw in rows {
            let s =
                raw.map_err(|e| ChampError::session(format!("read message row failed: {e}")))?;
            let val: Value = serde_json::from_str(&s)
                .map_err(|e| ChampError::session(format!("corrupt message json: {e}")))?;
            out.push(val);
        }
        Ok(out)
    }

    fn record_tool_execution(
        &self,
        session_id: &str,
        record: &ToolExecutionRecord,
    ) -> ChampResult<()> {
        validate_id(session_id)?;
        let now = now_secs() as i64;
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO tool_executions
                (call_id, session_id, turn_id, tool_name, args_json, status, output_summary, duration_ms, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(session_id, call_id) DO UPDATE SET
                status = excluded.status,
                output_summary = COALESCE(excluded.output_summary, tool_executions.output_summary),
                duration_ms = COALESCE(excluded.duration_ms, tool_executions.duration_ms),
                updated_at = excluded.updated_at",
            params![
                record.call_id,
                session_id,
                record.turn_id,
                record.tool_name,
                record.args_json,
                status_to_str(record.status),
                record.output_summary,
                record.duration_ms.map(|d| d as i64),
                now,
            ],
        )
        .map_err(|e| ChampError::session(format!("record_tool_execution failed: {e}")))?;
        Ok(())
    }

    fn list_tool_executions(&self, session_id: &str) -> ChampResult<Vec<ToolExecutionRecord>> {
        validate_id(session_id)?;
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT call_id, turn_id, tool_name, args_json, status, output_summary, duration_ms
                 FROM tool_executions
                 WHERE session_id = ?1
                 ORDER BY updated_at ASC",
            )
            .map_err(|e| {
                ChampError::session(format!("prepare list_tool_executions failed: {e}"))
            })?;

        let rows = stmt
            .query_map(params![session_id], |row| {
                let status_str: String = row.get(4)?;
                Ok(ToolExecutionRecord {
                    call_id: row.get(0)?,
                    turn_id: row.get(1)?,
                    tool_name: row.get(2)?,
                    args_json: row.get(3)?,
                    status: str_to_status(&status_str),
                    output_summary: row.get(5)?,
                    duration_ms: row.get::<_, Option<i64>>(6)?.map(|v| v.max(0) as u64),
                })
            })
            .map_err(|e| ChampError::session(format!("list_tool_executions query failed: {e}")))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| ChampError::session(format!("decode tool execution row failed: {e}")))
    }

    fn create_checkpoint(
        &self,
        session_id: &str,
        checkpoint_id: &str,
        message_seq: i64,
        summary: &str,
        file_snapshot_id: Option<&str>,
    ) -> ChampResult<CheckpointRecord> {
        validate_id(session_id)?;
        let now = now_secs();
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO checkpoints (id, session_id, message_seq, summary, file_snapshot_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                checkpoint_id,
                session_id,
                message_seq,
                summary,
                file_snapshot_id,
                now as i64
            ],
        )
        .map_err(|e| ChampError::session(format!("create_checkpoint failed: {e}")))?;
        Ok(CheckpointRecord {
            id: checkpoint_id.to_string(),
            session_id: session_id.to_string(),
            message_seq,
            summary: summary.to_string(),
            file_snapshot_id: file_snapshot_id.map(str::to_string),
            created_at: now,
        })
    }

    fn latest_checkpoint(&self, session_id: &str) -> ChampResult<Option<CheckpointRecord>> {
        validate_id(session_id)?;
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, session_id, message_seq, summary, file_snapshot_id, created_at
             FROM checkpoints
             WHERE session_id = ?1
             ORDER BY message_seq DESC, created_at DESC
             LIMIT 1",
            params![session_id],
            |row| {
                Ok(CheckpointRecord {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    message_seq: row.get(2)?,
                    summary: row.get(3)?,
                    file_snapshot_id: row.get(4)?,
                    created_at: row.get::<_, i64>(5)? as u64,
                })
            },
        )
        .optional()
        .map_err(|e| ChampError::session(format!("latest_checkpoint failed: {e}")))
    }

    fn search_sessions(&self, query: &str, limit: usize) -> ChampResult<Vec<SessionSearchHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        // Quote user input for safe FTS5 literal phrase/token matching.
        let safe_fts_query = format!("\"{}\"", trimmed.replace('"', "\"\""));
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT f.session_id, s.title, f.seq,
                        snippet(messages_fts, 2, '[', ']', '...', 12)
                 FROM messages_fts f
                 JOIN sessions s ON s.id = f.session_id
                 WHERE messages_fts MATCH ?1
                 ORDER BY rank
                 LIMIT ?2",
            )
            .map_err(|e| ChampError::session(format!("prepare search_sessions failed: {e}")))?;

        let rows = stmt
            .query_map(params![safe_fts_query, limit.max(1) as i64], |row| {
                Ok(SessionSearchHit {
                    session_id: row.get(0)?,
                    title: row.get(1)?,
                    message_seq: row.get(2)?,
                    snippet: row.get(3)?,
                })
            })
            .map_err(|e| ChampError::session(format!("search_sessions query failed: {e}")))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| ChampError::session(format!("search_sessions decode failed: {e}")))
    }

    fn fork_session(&self, source_id: &str, new_id: &str) -> ChampResult<SessionRecord> {
        validate_id(source_id)?;
        validate_id(new_id)?;
        let now = now_secs() as i64;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction()
            .map_err(|e| ChampError::session(format!("begin fork_session tx failed: {e}")))?;

        let (title, provider, model): (Option<String>, Option<String>, Option<String>) = tx
            .query_row(
                "SELECT title, active_provider, active_model FROM sessions WHERE id = ?1",
                params![source_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| ChampError::session(format!("fork source lookup failed: {e}")))?
            .ok_or_else(|| {
                ChampError::session(format!("source session '{source_id}' not found"))
            })?;

        tx.execute(
            "INSERT INTO sessions (id, title, created_at, updated_at, parent_session_id, active_provider, active_model)
             VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6)",
            params![new_id, title, now, source_id, provider, model],
        )
        .map_err(|e| ChampError::session(format!("insert forked session failed: {e}")))?;

        tx.execute(
            "INSERT INTO messages (session_id, seq, turn_id, role, content_json, plain_text, token_count, created_at)
             SELECT ?1, seq, turn_id, role, content_json, plain_text, token_count, created_at
             FROM messages WHERE session_id = ?2 ORDER BY seq ASC",
            params![new_id, source_id],
        )
        .map_err(|e| ChampError::session(format!("copy messages for fork failed: {e}")))?;

        tx.commit()
            .map_err(|e| ChampError::session(format!("commit fork_session tx failed: {e}")))?;

        drop(conn);
        self.get_session(new_id)?
            .ok_or_else(|| ChampError::internal("forked session missing on readback"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn crud_checkpoints_search_and_fork_work_transactional() {
        let store = SqliteSessionStore::open_in_memory().unwrap();
        let s = store
            .upsert_session(
                "sess-alpha",
                Some("Fix auth bug"),
                Some("anthropic"),
                Some("claude-3-7-sonnet"),
            )
            .unwrap();
        assert_eq!(s.id, "sess-alpha");
        assert_eq!(s.title.as_deref(), Some("Fix auth bug"));

        let last_seq = store
            .append_messages(
                "sess-alpha",
                "t1",
                &[
                    json!({"role": "user", "content": "Investigate OAuth token refresh"}),
                    json!({"role": "assistant", "content": "Checking keyring storage now"}),
                ],
            )
            .unwrap();
        assert_eq!(last_seq, 2);

        store
            .create_checkpoint("sess-alpha", "cp-1", 2, "OAuth checked", Some("snap-1"))
            .unwrap();
        let cp = store.latest_checkpoint("sess-alpha").unwrap().unwrap();
        assert_eq!(cp.message_seq, 2);

        let hits = store.search_sessions("OAuth token", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, "sess-alpha");

        assert!(store
            .rename_session("sess-alpha", "OAuth Refresh Fix")
            .unwrap());
        let forked = store.fork_session("sess-alpha", "sess-beta").unwrap();
        assert_eq!(forked.parent_session_id.as_deref(), Some("sess-alpha"));
        assert_eq!(forked.message_count, 2);

        assert!(store.delete_session("sess-alpha").unwrap());
        assert!(store.get_session("sess-alpha").unwrap().is_none());
        assert_eq!(store.load_messages("sess-beta", None).unwrap().len(), 2);
    }

    #[test]
    fn wal_handles_concurrent_multi_process_style_writers() {
        let dir = std::env::temp_dir().join(format!("champ-sqlite-wal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let db_path = dir.join("sessions.db");
        let _init = SqliteSessionStore::open(&db_path).unwrap();

        let mut handles = Vec::new();
        for worker in 0..4 {
            let p = db_path.clone();
            handles.push(std::thread::spawn(move || {
                let store = SqliteSessionStore::open(&p).unwrap();
                let sid = format!("worker-{worker}");
                store.upsert_session(&sid, None, None, None).unwrap();
                for turn in 0..10 {
                    store
                        .append_messages(
                            &sid,
                            &format!("t-{turn}"),
                            &[json!({"role": "user", "content": format!("msg {worker}-{turn}")})],
                        )
                        .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let verify = SqliteSessionStore::open(&db_path).unwrap();
        let sessions = verify.list_sessions(10).unwrap();
        assert_eq!(sessions.len(), 4);
        for s in sessions {
            assert_eq!(s.message_count, 10);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
