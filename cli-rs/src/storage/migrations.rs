//! Versioned, forward-only SQLite schema migrations for `.champ/sessions.db`.
//!
//! Uses `PRAGMA user_version` so migrations are idempotent, transactional,
//! and backwards-compatible across CLI upgrades.

use rusqlite::Connection;

use crate::error::{ChampError, ChampResult};

pub const CURRENT_SCHEMA_VERSION: i32 = 1;

const MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS sessions (
    id                TEXT PRIMARY KEY NOT NULL,
    title             TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    parent_session_id TEXT,
    active_provider   TEXT,
    active_model      TEXT,
    metadata_json     TEXT NOT NULL DEFAULT '{}'
);

CREATE INDEX IF NOT EXISTS idx_sessions_updated_at
    ON sessions(updated_at DESC);

CREATE TABLE IF NOT EXISTS messages (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id   TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq          INTEGER NOT NULL,
    turn_id      TEXT NOT NULL,
    role         TEXT NOT NULL,
    content_json TEXT NOT NULL,
    plain_text   TEXT NOT NULL DEFAULT '',
    token_count  INTEGER,
    created_at   INTEGER NOT NULL,
    UNIQUE(session_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_messages_session_seq
    ON messages(session_id, seq);

CREATE TABLE IF NOT EXISTS tool_executions (
    call_id        TEXT NOT NULL,
    session_id     TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    turn_id        TEXT NOT NULL,
    tool_name      TEXT NOT NULL,
    args_json      TEXT NOT NULL,
    status         TEXT NOT NULL,
    output_summary TEXT,
    duration_ms    INTEGER,
    updated_at     INTEGER NOT NULL,
    PRIMARY KEY (session_id, call_id)
);

CREATE INDEX IF NOT EXISTS idx_tool_executions_session_turn
    ON tool_executions(session_id, turn_id);

CREATE TABLE IF NOT EXISTS checkpoints (
    id               TEXT PRIMARY KEY NOT NULL,
    session_id       TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    message_seq      INTEGER NOT NULL,
    summary          TEXT NOT NULL,
    file_snapshot_id TEXT,
    created_at       INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_checkpoints_session_seq
    ON checkpoints(session_id, message_seq DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    session_id UNINDEXED,
    seq UNINDEXED,
    plain_text,
    content='messages',
    content_rowid='id'
);

CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
    INSERT INTO messages_fts(rowid, session_id, seq, plain_text)
    VALUES (new.id, new.session_id, new.seq, new.plain_text);
END;

CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
    INSERT INTO messages_fts(messages_fts, rowid, session_id, seq, plain_text)
    VALUES ('delete', old.id, old.session_id, old.seq, old.plain_text);
END;
"#;

/// Apply all pending migrations inside explicit transactions.
pub fn run_migrations(conn: &mut Connection) -> ChampResult<i32> {
    let mut version: i32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| ChampError::session(format!("failed to read schema version: {e}")))?;

    if version > CURRENT_SCHEMA_VERSION {
        return Err(ChampError::session(format!(
            "database schema version {version} is newer than supported version {CURRENT_SCHEMA_VERSION}; upgrade champ"
        )));
    }

    if version < 1 {
        let tx = conn
            .transaction()
            .map_err(|e| ChampError::session(format!("failed to begin migration v1: {e}")))?;
        tx.execute_batch(MIGRATION_V1)
            .map_err(|e| ChampError::session(format!("migration v1 failed: {e}")))?;
        tx.pragma_update(None, "user_version", 1)
            .map_err(|e| ChampError::session(format!("failed to update schema version: {e}")))?;
        tx.commit()
            .map_err(|e| ChampError::session(format!("failed to commit migration v1: {e}")))?;
        version = 1;
    }

    Ok(version)
}
