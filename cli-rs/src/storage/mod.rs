//! Transactional SQLite session storage layer.
//!
//! Provides a clean `SessionStore` trait backed by WAL-mode SQLite (`SqliteSessionStore`)
//! with versioned schema migrations, FTS5 full-text search, tool-execution journaling,
//! and lossless import from legacy `.champ/sessions/*.jsonl` files.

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

/// Canonical SQLite database path for a workspace (`.champ/sessions.db`).
pub fn workspace_db_path(workspace: &Path) -> PathBuf {
    workspace.join(".champ").join("sessions.db")
}

/// Open (and migrate) the workspace SQLite session store.
pub fn open_workspace_store(workspace: &Path) -> ChampResult<SqliteSessionStore> {
    let path = workspace_db_path(workspace);
    SqliteSessionStore::open(&path)
}
