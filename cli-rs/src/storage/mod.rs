//! Transactional SQLite session storage layer.
//!
//! Provides a clean `SessionStore` trait backed by WAL-mode SQLite (`SqliteSessionStore`)
//! with versioned schema migrations, FTS5 full-text search, tool-execution journaling,
//! and lossless import from legacy `.champ/sessions/*.jsonl` files.
//!
//! **Status:** Candidate persistence abstraction, currently **not wired into
//! `crate::session` (`session.rs`)**. JSONL (`.champ/sessions/*.jsonl`) remains the
//! active persistence backend for live CLI sessions; this module is only invoked
//! standalone via `champ session-db`. Do not treat it as live session state or
//! duplicate its schema/migration logic.

pub mod migrations;
pub mod sqlite;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::turn_state::ToolExecutionRecord;
use crate::error::ChampResult;

pub use sqlite::SqliteSessionStore;

/// Metadata for a stored workspace session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    pub id: String,
    pub title: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
    pub parent_session_id: Option<String>,
    pub active_provider: Option<String>,
    pub active_model: Option<String>,
    pub message_count: usize,
}

/// Single persisted message belonging to a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageRecord {
    pub seq: i64,
    pub turn_id: String,
    pub role: String,
    pub content_json: String,
    pub token_count: Option<u64>,
    pub created_at: u64,
}

/// Compaction or rewind checkpoint boundary in a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointRecord {
    pub id: String,
    pub session_id: String,
    pub message_seq: i64,
    pub summary: String,
    pub file_snapshot_id: Option<String>,
    pub created_at: u64,
}

/// Full-text search match across session messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSearchHit {
    pub session_id: String,
    pub title: Option<String>,
    pub message_seq: i64,
    pub snippet: String,
}

/// Storage abstraction for deterministic testing and pluggable persistence.
pub trait SessionStore: Send + Sync {
    fn upsert_session(
        &self,
        id: &str,
        title: Option<&str>,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> ChampResult<SessionRecord>;

    fn get_session(&self, id: &str) -> ChampResult<Option<SessionRecord>>;

    fn list_sessions(&self, limit: usize) -> ChampResult<Vec<SessionRecord>>;

    fn rename_session(&self, id: &str, new_title: &str) -> ChampResult<bool>;

    fn delete_session(&self, id: &str) -> ChampResult<bool>;

    fn append_messages(
        &self,
        session_id: &str,
        turn_id: &str,
        messages: &[Value],
    ) -> ChampResult<i64>;

    fn load_messages(&self, session_id: &str, after_seq: Option<i64>) -> ChampResult<Vec<Value>>;

    fn record_tool_execution(
        &self,
        session_id: &str,
        record: &ToolExecutionRecord,
    ) -> ChampResult<()>;

    fn list_tool_executions(&self, session_id: &str) -> ChampResult<Vec<ToolExecutionRecord>>;

    fn create_checkpoint(
        &self,
        session_id: &str,
        checkpoint_id: &str,
        message_seq: i64,
        summary: &str,
        file_snapshot_id: Option<&str>,
    ) -> ChampResult<CheckpointRecord>;

    fn latest_checkpoint(&self, session_id: &str) -> ChampResult<Option<CheckpointRecord>>;

    fn search_sessions(&self, query: &str, limit: usize) -> ChampResult<Vec<SessionSearchHit>>;

    fn fork_session(&self, source_id: &str, new_id: &str) -> ChampResult<SessionRecord>;
}

/// Canonical SQLite database path for a workspace (`.champ/sessions.db`),
/// SSHFS-aware via `effective_local_state_dir`.
pub fn workspace_db_path(workspace: &Path) -> PathBuf {
    crate::remote_ssh::effective_local_state_dir(workspace)
        .join(".champ")
        .join("sessions.db")
}

/// Open (and migrate) the workspace SQLite session store.
pub fn open_workspace_store(workspace: &Path) -> ChampResult<SqliteSessionStore> {
    let path = workspace_db_path(workspace);
    SqliteSessionStore::open(&path)
}

/// CLI handler for `champ session-db list|search|rename|fork|delete|import`.
pub fn run_session_store_cli(workspace: &Path, argv: &[String]) -> (i32, String, String) {
    let store = match open_workspace_store(workspace) {
        Ok(s) => s,
        Err(e) => return (e.exit_code(), String::new(), format!("{e}\n")),
    };
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("list");
    match sub {
        "import" => match store.import_legacy_jsonl_dir(workspace) {
            Ok(n) => (0, format!("Imported {n} legacy JSONL session(s) into SQLite.\n"), String::new()),
            Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
        },
        "list" => {
            let _ = store.import_legacy_jsonl_dir(workspace);
            match store.list_sessions(50) {
                Ok(rows) if rows.is_empty() => (0, "No sessions in SQLite store.\n".into(), String::new()),
                Ok(rows) => {
                    let lines: Vec<String> = rows
                        .iter()
                        .map(|s| {
                            format!(
                                "{}  ({} msgs)  {}",
                                s.id,
                                s.message_count,
                                s.title.as_deref().unwrap_or("(untitled)")
                            )
                        })
                        .collect();
                    (0, lines.join("\n") + "\n", String::new())
                }
                Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
            }
        }
        "search" => {
            let query = argv[2..].join(" ");
            if query.trim().is_empty() {
                return (2, String::new(), "usage: champ session-db search <query>\n".into());
            }
            match store.search_sessions(&query, 20) {
                Ok(hits) if hits.is_empty() => (0, "No matching session messages found.\n".into(), String::new()),
                Ok(hits) => {
                    let lines: Vec<String> = hits
                        .iter()
                        .map(|h| format!("{}#{}  {}", h.session_id, h.message_seq, h.snippet))
                        .collect();
                    (0, lines.join("\n") + "\n", String::new())
                }
                Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
            }
        }
        "rename" => {
            let (Some(id), Some(title_first)) = (argv.get(2), argv.get(3)) else {
                return (2, String::new(), "usage: champ session-db rename <id> <title>\n".into());
            };
            let title = if argv.len() > 4 {
                argv[3..].join(" ")
            } else {
                title_first.clone()
            };
            match store.rename_session(id, &title) {
                Ok(true) => (0, format!("Renamed session {id} -> \"{title}\"\n"), String::new()),
                Ok(false) => (1, String::new(), format!("session not found: {id}\n")),
                Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
            }
        }
        "fork" => {
            let (Some(src), Some(dst)) = (argv.get(2), argv.get(3)) else {
                return (2, String::new(), "usage: champ session-db fork <source-id> <new-id>\n".into());
            };
            match store.fork_session(src, dst) {
                Ok(s) => (0, format!("Forked session {src} -> {} ({} msgs)\n", s.id, s.message_count), String::new()),
                Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
            }
        }
        "delete" => {
            let Some(id) = argv.get(2) else {
                return (2, String::new(), "usage: champ session-db delete <id>\n".into());
            };
            match store.delete_session(id) {
                Ok(true) => (0, format!("Deleted session {id}\n"), String::new()),
                Ok(false) => (1, String::new(), format!("session not found: {id}\n")),
                Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
            }
        }
        other => (
            2,
            String::new(),
            format!("unknown session-db subcommand: {other} (expected list|search|rename|fork|delete|import)\n"),
        ),
    }
}
