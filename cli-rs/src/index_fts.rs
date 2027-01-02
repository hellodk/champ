//! Persistent SQLite FTS5 lexical index sidecar beside the `.idx` vector cache.
//!
//! Replaces full-repository line-by-line filesystem scans on every `codebase_search`
//! with a BM25-ranked FTS5 query when the sidecar exists.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

pub fn fts_db_path(index_path: &Path) -> PathBuf {
    let mut s = index_path.as_os_str().to_owned();
    s.push(".fts.db");
    PathBuf::from(s)
}

#[derive(Debug, Clone)]
pub struct FtsChunkEntry {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub symbol: String,
    pub content: String,
}

/// Atomically rebuild the SQLite FTS5 index sidecar from chunk entries.
pub fn rebuild_fts_index(db_path: &Path, entries: &[FtsChunkEntry]) -> Result<(), String> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create fts dir: {e}"))?;
    }
    let tmp_path = db_path.with_extension(format!("db.tmp.{}", std::process::id()));
    let _ = fs::remove_file(&tmp_path);

    let mut conn = Connection::open(&tmp_path).map_err(|e| format!("open temp fts db: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = OFF;
         PRAGMA synchronous = OFF;
         CREATE VIRTUAL TABLE chunks USING fts5(
             path,
             start_line UNINDEXED,
             end_line UNINDEXED,
             symbol,
             content,
             tokenize = 'unicode61 tokenchars _'
         );",
    )
    .map_err(|e| format!("init fts5 schema: {e}"))?;

    let tx = conn
        .transaction()
        .map_err(|e| format!("begin fts transaction: {e}"))?;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO chunks (path, start_line, end_line, symbol, content)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .map_err(|e| format!("prepare fts insert: {e}"))?;
        for e in entries {
            stmt.execute(params![
                e.path,
                e.start_line as i64,
                e.end_line as i64,
                e.symbol,
                e.content
            ])
            .map_err(|err| format!("insert fts chunk: {err}"))?;
        }
    }
    tx.commit()
        .map_err(|e| format!("commit fts transaction: {e}"))?;
    drop(conn);

    fs::rename(&tmp_path, db_path).map_err(|e| format!("commit fts db: {e}"))?;
    Ok(())
}

/// Incrementally update an existing SQLite FTS5 index sidecar by deleting rows
/// for removed/modified files and inserting updated chunk entries in a single
/// transaction. Falls back to full atomic rebuild if the DB is missing or invalid.
pub fn update_fts_index_incremental(
    db_path: &Path,
    removed_paths: &[String],
    updated_paths: &[String],
    updated_entries: &[FtsChunkEntry],
) -> Result<(), String> {
    if !db_path.is_file() {
        return rebuild_fts_index(db_path, updated_entries);
    }
    if removed_paths.is_empty() && updated_paths.is_empty() && updated_entries.is_empty() {
        return Ok(());
    }
    let mut conn = Connection::open(db_path).map_err(|e| format!("open fts db: {e}"))?;
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='chunks'",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !has_table {
        drop(conn);
        return Err("existing fts db missing chunks table".into());
    }
    let tx = conn
        .transaction()
        .map_err(|e| format!("begin incremental fts transaction: {e}"))?;
    {
        let mut del_stmt = tx
            .prepare("DELETE FROM chunks WHERE path = ?1")
            .map_err(|e| format!("prepare fts delete: {e}"))?;
        for path in removed_paths.iter().chain(updated_paths.iter()) {
            del_stmt
                .execute(params![path])
                .map_err(|e| format!("delete fts chunks for {path}: {e}"))?;
        }
        let mut ins_stmt = tx
            .prepare(
                "INSERT INTO chunks (path, start_line, end_line, symbol, content)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .map_err(|e| format!("prepare fts insert: {e}"))?;
        for e in updated_entries {
            ins_stmt
                .execute(params![
                    e.path,
                    e.start_line as i64,
                    e.end_line as i64,
                    e.symbol,
                    e.content
                ])
                .map_err(|err| format!("insert fts chunk: {err}"))?;
        }
    }
    tx.commit()
        .map_err(|e| format!("commit incremental fts transaction: {e}"))?;
    Ok(())
}

/// Build a safe FTS5 MATCH expression from normalized search terms.
fn build_fts_query(terms: &[String]) -> Option<String> {
    let mut clauses = Vec::new();
    for raw in terms {
        let cleaned: String = raw
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if cleaned.len() <= 2 {
            continue;
        }
        let clause = format!("\"{cleaned}\"*");
        if !clauses.contains(&clause) {
            clauses.push(clause);
        }
        if clauses.len() >= 12 {
            break;
        }
    }
    if clauses.is_empty() {
        None
    } else {
        Some(clauses.join(" OR "))
    }
}

/// Query the persistent FTS5 index and return `(path, start_line, snippet, normalized_score)`.
pub fn search_fts_index(
    db_path: &Path,
    terms: &[String],
    top_k: usize,
) -> Result<Vec<(String, u32, String, f32)>, String> {
    let Some(match_expr) = build_fts_query(terms) else {
        return Ok(Vec::new());
    };
    let conn = Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("open fts db: {e}"))?;

    let mut stmt = conn
        .prepare(
            "SELECT path, start_line, content, bm25(chunks, 1.5, 0.0, 0.0, 2.0, 1.0) AS rank
             FROM chunks
             WHERE chunks MATCH ?1
             ORDER BY rank ASC
             LIMIT ?2",
        )
        .map_err(|e| format!("prepare fts search: {e}"))?;

    let rows = stmt
        .query_map(params![match_expr, top_k.max(1) as i64], |row| {
            let path: String = row.get(0)?;
            let start_line: i64 = row.get(1)?;
            let content: String = row.get(2)?;
            let raw_bm25: f64 = row.get(3)?;
            Ok((path, start_line.max(1) as u32, content, raw_bm25))
        })
        .map_err(|e| format!("run fts search: {e}"))?;

    let mut out = Vec::new();
    for row in rows {
        let (path, start_line, content, raw_bm25) = row.map_err(|e| e.to_string())?;
        // SQLite FTS5 bm25() returns negative scores (more negative = better match).
        let mag = (-raw_bm25).max(0.0) as f32;
        let score = if mag > 0.0 { mag / (mag + 1.0) } else { 0.1 };
        out.push((path, start_line, content, score));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebuild_and_search_fts5_ranks_symbol_and_handles_special_chars() {
        let dir = std::env::temp_dir().join(format!("champ-fts-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let db = dir.join("test.idx.fts.db");

        let entries = vec![
            FtsChunkEntry {
                path: "src/auth.rs".into(),
                start_line: 10,
                end_line: 25,
                symbol: "verify_session_token".into(),
                content: "pub fn verify_session_token(tok: &str) -> bool { !tok.is_empty() }".into(),
            },
            FtsChunkEntry {
                path: "src/notes.md".into(),
                start_line: 1,
                end_line: 5,
                symbol: String::new(),
                content: "mentions token once in passing".into(),
            },
        ];
        rebuild_fts_index(&db, &entries).expect("rebuild fts");

        let hits = search_fts_index(
            &db,
            &["verify_session_token".into(), "foo\"bar".into()],
            5,
        )
        .expect("search fts");
        assert!(!hits.is_empty());
        assert_eq!(hits[0].0, "src/auth.rs");
        assert!(hits[0].3 > 0.0 && hits[0].3 <= 1.0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incremental_fts_update_replaces_only_changed_and_removed_files() {
        let dir = std::env::temp_dir().join(format!("champ-fts-inc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let db = dir.join("test.idx.fts.db");

        let initial = vec![
            FtsChunkEntry {
                path: "src/keep.rs".into(),
                start_line: 1,
                end_line: 10,
                symbol: "unchanged_anchor".into(),
                content: "pub fn unchanged_anchor() {}".into(),
            },
            FtsChunkEntry {
                path: "src/edit.rs".into(),
                start_line: 1,
                end_line: 10,
                symbol: "old_symbol_alpha".into(),
                content: "pub fn old_symbol_alpha() {}".into(),
            },
            FtsChunkEntry {
                path: "src/remove.rs".into(),
                start_line: 1,
                end_line: 10,
                symbol: "deleted_symbol_beta".into(),
                content: "pub fn deleted_symbol_beta() {}".into(),
            },
        ];
        rebuild_fts_index(&db, &initial).expect("initial fts");

        update_fts_index_incremental(
            &db,
            &["src/remove.rs".into()],
            &["src/edit.rs".into()],
            &[FtsChunkEntry {
                path: "src/edit.rs".into(),
                start_line: 1,
                end_line: 12,
                symbol: "new_symbol_gamma".into(),
                content: "pub fn new_symbol_gamma() {}".into(),
            }],
        )
        .expect("incremental update");

        assert!(
            !search_fts_index(&db, &["unchanged_anchor".into()], 5)
                .unwrap()
                .is_empty(),
            "unchanged file should remain indexed"
        );
        assert!(
            search_fts_index(&db, &["old_symbol_alpha".into()], 5)
                .unwrap()
                .is_empty(),
            "old edited symbol should be removed"
        );
        assert!(
            !search_fts_index(&db, &["new_symbol_gamma".into()], 5)
                .unwrap()
                .is_empty(),
            "new edited symbol should be indexed"
        );
        assert!(
            search_fts_index(&db, &["deleted_symbol_beta".into()], 5)
                .unwrap()
                .is_empty(),
            "removed file should be deleted"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
