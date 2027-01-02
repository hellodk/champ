use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::args::ReviewCommand;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ReviewEntry {
    id: String,
    created_at: String,
    status: String,
    edits: Vec<EditRecord>,
    #[serde(default)]
    base_hashes: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    file_statuses: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    hunk_decisions: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    conflict_reasons: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    forced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct EditRecord {
    path: String,
    old_content: String,
    new_content: String,
    #[serde(default)]
    timestamp: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReviewDocument {
    version: u32,
    entries: Vec<ReviewEntry>,
}

fn store_path(cwd: &Path) -> PathBuf {
    crate::remote_ssh::effective_local_state_dir(cwd)
        .join(".champ")
        .join("reviews.json")
}

fn review_lock_path(cwd: &Path) -> PathBuf {
    cwd.join(".champ").join(".reviews.lock")
}

fn acquire_review_lock(cwd: &Path, exclusive: bool) -> Result<crate::file_lock::AdvisoryFileLock, String> {
    let lock_path = review_lock_path(cwd);
    crate::file_lock::AdvisoryFileLock::acquire_under(cwd, &lock_path, exclusive)
}

fn read_doc(cwd: &Path) -> ReviewDocument {
    let path = store_path(cwd);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => {
            return ReviewDocument {
                version: 1,
                entries: vec![],
            }
        }
    };
    match serde_json::from_str::<ReviewDocument>(&text) {
        Ok(doc) if doc.version == 1 => doc,
        _ => ReviewDocument {
            version: 1,
            entries: vec![],
        },
    }
}

fn write_doc(cwd: &Path, doc: &ReviewDocument) -> Result<(), String> {
    let path = store_path(cwd);
    let text = serde_json::to_string_pretty(doc).map_err(|e| e.to_string())? + "\n";
    crate::security::write_atomic_secure(&path, text.as_bytes(), false)
}

fn hash(content: &str) -> String {
    crate::security::sha256_hex(content.as_bytes())
}

fn is_safe_path(workspace: &Path, rel: &str) -> Option<PathBuf> {
    if Path::new(rel).is_absolute() {
        return None;
    }
    crate::agent::tools::resolve_in_workspace_for_write(workspace, rel).ok()
}

fn detect_conflicts_in_entry(cwd: &Path, entry: &mut ReviewEntry) -> bool {
    if entry.status != "pending" && entry.status != "conflicting" {
        return entry.status == "conflicting";
    }
    let mut any_conflict = false;
    for edit in &entry.edits {
        let Some(target) = is_safe_path(cwd, &edit.path) else {
            continue;
        };
        let expected = entry
            .base_hashes
            .get(&edit.path)
            .cloned()
            .unwrap_or_else(|| hash(&edit.new_content));
        let current = fs::read_to_string(&target).ok();
        if current.as_ref().map(|c| hash(c)) != Some(expected) {
            any_conflict = true;
            entry
                .file_statuses
                .insert(edit.path.clone(), "conflicting".to_string());
            let reason = if current.is_none() {
                "Underlying file was deleted after the agent produced this diff".to_string()
            } else {
                "Underlying file changed after the agent produced this diff".to_string()
            };
            entry.conflict_reasons.insert(edit.path.clone(), reason);
        } else if entry.file_statuses.get(&edit.path).map(|s| s.as_str()) == Some("conflicting") {
            entry
                .file_statuses
                .insert(edit.path.clone(), "pending".to_string());
            entry.conflict_reasons.remove(&edit.path);
        }
    }
    entry.status = if any_conflict {
        "conflicting".to_string()
    } else {
        "pending".to_string()
    };
    any_conflict
}

fn apply(
    cwd: &Path,
    doc: &mut ReviewDocument,
    id: &str,
    status: &str,
    force: bool,
) -> Result<Option<ReviewEntry>, String> {
    let Some(entry) = doc.entries.iter_mut().find(|e| e.id == id) else {
        return Ok(None);
    };
    for edit in &entry.edits {
        let Some(target) = is_safe_path(cwd, &edit.path) else {
            continue;
        };
        let expected = entry
            .base_hashes
            .get(&edit.path)
            .cloned()
            .unwrap_or_else(|| hash(&edit.new_content));
        let current = fs::read_to_string(&target).ok();
        if current.as_ref().map(|c| hash(c)) != Some(expected.clone()) && !force {
            let reason = if current.is_none() {
                format!("file {} no longer exists", edit.path)
            } else {
                "the file changed after it was recorded".to_string()
            };
            entry.status = "conflicting".to_string();
            entry
                .file_statuses
                .insert(edit.path.clone(), "conflicting".to_string());
            entry
                .conflict_reasons
                .insert(edit.path.clone(), reason.clone());
            return Err(format!(
                "review \"{id}\" is stale for {}: {reason} (use --force to overwrite or dismiss to keep current file)",
                edit.path
            ));
        }
        let content = if status == "accepted" {
            &edit.new_content
        } else {
            &edit.old_content
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        crate::security::write_atomic_secure(&target, content.as_bytes(), false)?;
        entry.base_hashes.insert(edit.path.clone(), hash(content));
        entry
            .file_statuses
            .insert(edit.path.clone(), status.to_string());
        entry.conflict_reasons.remove(&edit.path);
    }
    entry.status = status.to_string();
    entry.forced = force;
    Ok(Some(entry.clone()))
}

#[derive(Debug, Clone)]
pub struct PendingEdit {
    pub path: String,
    pub old_content: String,
    pub new_content: String,
}

/// Persist agent tool edits as one pending review entry (TS `recordFromTracker`).
pub fn record_agent_edits(cwd: &Path, edits: &[PendingEdit]) -> Result<Option<String>, String> {
    if edits.is_empty() {
        return Ok(None);
    }
    let _lock = acquire_review_lock(cwd, true)?;
    let mut doc = read_doc(cwd);
    let id = format!(
        "rev_{:x}_{}_{}",
        now_ms(),
        std::process::id(),
        crate::security::random_hex(3)
    );
    let created = iso_now();
    let mut base_hashes = std::collections::BTreeMap::new();
    let mut file_statuses = std::collections::BTreeMap::new();
    let records: Vec<EditRecord> = edits
        .iter()
        .map(|e| {
            base_hashes.insert(e.path.clone(), hash(&e.new_content));
            file_statuses.insert(e.path.clone(), "pending".into());
            EditRecord {
                path: e.path.clone(),
                old_content: e.old_content.clone(),
                new_content: e.new_content.clone(),
                timestamp: now_ms(),
            }
        })
        .collect();
    doc.entries.push(ReviewEntry {
        id: id.clone(),
        created_at: created,
        status: "pending".into(),
        edits: records,
        base_hashes,
        file_statuses,
        hunk_decisions: Default::default(),
        conflict_reasons: Default::default(),
        forced: false,
    });
    if doc.entries.len() > 200 {
        let start = doc.entries.len() - 200;
        doc.entries = doc.entries.split_off(start);
    }
    write_doc(cwd, &doc)?;
    Ok(Some(id))
}

fn now_ms() -> i64 {
    crate::time_util::now_unix_ms()
}

fn iso_now() -> String {
    crate::time_util::now_rfc3339_utc_millis()
}

pub fn run_review(cwd: &Path, cmd: ReviewCommand) -> (i32, String, String) {
    let needs_exclusive = !matches!(cmd, ReviewCommand::Diff { .. });
    let _lock = match acquire_review_lock(cwd, needs_exclusive) {
        Ok(lock) => Some(lock),
        Err(e) => {
            if needs_exclusive {
                return (1, String::new(), format!("champ: review lock failed: {e}\n"));
            }
            None
        }
    };
    let mut doc = read_doc(cwd);
    match cmd {
        ReviewCommand::List { id: _ } => {
            if doc.entries.is_empty() {
                return (0, "No recorded reviews.\n".to_string(), String::new());
            }
            let mut out = String::new();
            for entry in &mut doc.entries {
                detect_conflicts_in_entry(cwd, entry);
                let conflicts = if entry.conflict_reasons.is_empty() {
                    String::new()
                } else {
                    let joined = entry
                        .conflict_reasons
                        .values()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("; ");
                    format!("\t[{joined}]")
                };
                out.push_str(&format!(
                    "{}\t{}\t{} file(s)\t{}{}\n",
                    entry.id,
                    entry.status,
                    entry.edits.len(),
                    entry.created_at,
                    conflicts
                ));
            }
            // best-effort persist conflict detection
            let _ = write_doc(cwd, &doc);
            (0, out, String::new())
        }
        ReviewCommand::Show { id } => {
            let found = {
                let Some(entry) = doc.entries.iter_mut().find(|e| e.id == id) else {
                    return (
                        1,
                        String::new(),
                        format!("champ: unknown review id \"{id}\"\n"),
                    );
                };
                detect_conflicts_in_entry(cwd, entry);
                entry.clone()
            };
            let _ = write_doc(cwd, &doc);
            match serde_json::to_string_pretty(&found) {
                Ok(s) => (0, s + "\n", String::new()),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        ReviewCommand::Diff { id } => {
            let Some(entry) = doc.entries.iter().find(|e| e.id == id) else {
                return (
                    1,
                    String::new(),
                    format!("champ: unknown review id \"{id}\"\n"),
                );
            };
            let mut out = String::new();
            for edit in &entry.edits {
                out.push_str(&format!("--- {}\n", edit.path));
                // minimal diff: show unified-like header and content; TS uses buildEditPreview.
                out.push_str(&simple_diff(
                    &edit.old_content,
                    &edit.new_content,
                    &edit.path,
                ));
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            (0, out, String::new())
        }
        ReviewCommand::Accept { id, force } => match apply(cwd, &mut doc, &id, "accepted", force) {
            Ok(Some(entry)) => {
                let _ = write_doc(cwd, &doc);
                (0, format!("{} {}\n", entry.status, entry.id), String::new())
            }
            Ok(None) => (
                1,
                String::new(),
                format!("champ: unknown review id \"{id}\"\n"),
            ),
            Err(e) => {
                let _ = write_doc(cwd, &doc);
                (1, String::new(), format!("champ: {e}\n"))
            }
        },
        ReviewCommand::Reject { id, force } => match apply(cwd, &mut doc, &id, "rejected", force) {
            Ok(Some(entry)) => {
                let _ = write_doc(cwd, &doc);
                (0, format!("{} {}\n", entry.status, entry.id), String::new())
            }
            Ok(None) => (
                1,
                String::new(),
                format!("champ: unknown review id \"{id}\"\n"),
            ),
            Err(e) => {
                let _ = write_doc(cwd, &doc);
                (1, String::new(), format!("champ: {e}\n"))
            }
        },
        ReviewCommand::Dismiss { id } => {
            let Some(entry) = doc.entries.iter_mut().find(|e| e.id == id) else {
                return (
                    1,
                    String::new(),
                    format!("champ: unknown review id \"{id}\"\n"),
                );
            };
            entry.status = "rejected".to_string();
            for edit in &entry.edits {
                entry
                    .file_statuses
                    .insert(edit.path.clone(), "rejected".to_string());
            }
            entry.conflict_reasons.clear();
            let status = entry.status.clone();
            let eid = entry.id.clone();
            let _ = write_doc(cwd, &doc);
            (0, format!("{status} {eid}\n"), String::new())
        }
    }
}

#[derive(Clone)]
struct Hunk {
    old_lines: Vec<String>,
    new_lines: Vec<String>,
}

fn split_into_hunks(old_text: &str, new_text: &str) -> Vec<Hunk> {
    if old_text == new_text {
        return vec![];
    }
    let old_lines: Vec<String> = old_text.split('\n').map(|s| s.to_string()).collect();
    let new_lines: Vec<String> = new_text.split('\n').map(|s| s.to_string()).collect();
    let edits = compute_edits(&old_lines, &new_lines);
    let mut hunks = Vec::new();
    let mut i = 0usize;
    while i < edits.len() {
        if edits[i].0 == EditType::Equal {
            i += 1;
            continue;
        }
        let mut old_block = Vec::new();
        let mut new_block = Vec::new();
        while i < edits.len() && edits[i].0 != EditType::Equal {
            match edits[i].0 {
                EditType::Delete => old_block.push(edits[i].1.clone()),
                EditType::Insert => new_block.push(edits[i].1.clone()),
                EditType::Equal => {}
            }
            i += 1;
        }
        hunks.push(Hunk {
            old_lines: old_block,
            new_lines: new_block,
        });
    }
    hunks
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditType {
    Equal,
    Insert,
    Delete,
}

fn compute_edits(a: &[String], b: &[String]) -> Vec<(EditType, String)> {
    let lcs = lcs_pairs(a, b);
    let mut edits = Vec::new();
    let (mut ia, mut ib) = (0usize, 0usize);
    for (ai, bi) in lcs {
        while ia < ai {
            edits.push((EditType::Delete, a[ia].clone()));
            ia += 1;
        }
        while ib < bi {
            edits.push((EditType::Insert, b[ib].clone()));
            ib += 1;
        }
        edits.push((EditType::Equal, a[ia].clone()));
        ia += 1;
        ib += 1;
    }
    while ia < a.len() {
        edits.push((EditType::Delete, a[ia].clone()));
        ia += 1;
    }
    while ib < b.len() {
        edits.push((EditType::Insert, b[ib].clone()));
        ib += 1;
    }
    edits
}

fn lcs_pairs(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    let (m, n) = (a.len(), b.len());
    let mut dp = vec![vec![0u32; n + 1]; m + 1];
    for i in 1..=m {
        for j in 1..=n {
            dp[i][j] = if a[i - 1] == b[j - 1] {
                dp[i - 1][j - 1] + 1
            } else {
                dp[i - 1][j].max(dp[i][j - 1])
            };
        }
    }
    let mut pairs = Vec::new();
    let (mut i, mut j) = (m as i32, n as i32);
    while i > 0 && j > 0 {
        let (iu, ju) = ((i - 1) as usize, (j - 1) as usize);
        if a[iu] == b[ju] {
            pairs.push((iu, ju));
            i -= 1;
            j -= 1;
        } else if dp[iu + 1][ju] > dp[iu][ju + 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    pairs.reverse();
    pairs
}

fn simple_diff(old: &str, new: &str, _path: &str) -> String {
    let hunks = split_into_hunks(old, new);
    if hunks.is_empty() {
        return "(no textual diff)\n".to_string();
    }
    let mut lines: Vec<String> = Vec::new();
    for h in hunks.iter().take(5) {
        for l in &h.old_lines {
            lines.push(format!("-{l}"));
        }
        for l in &h.new_lines {
            lines.push(format!("+{l}"));
        }
        lines.push(String::new());
    }
    if hunks.len() > 5 {
        lines.push(format!("… ({} more hunk(s) not shown)", hunks.len() - 5));
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "champ-rs-review-{}-{}",
            name,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_doc_at(cwd: &Path, doc: &ReviewDocument) {
        let path = store_path(cwd);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_string_pretty(doc).unwrap() + "\n").unwrap();
    }

    fn sample_doc(cwd: &Path) -> ReviewDocument {
        let file = cwd.join("a.txt");
        fs::write(&file, "new\n").unwrap();
        ReviewDocument {
            version: 1,
            entries: vec![ReviewEntry {
                id: "rev_1".into(),
                created_at: "2026-01-01T00:00:00Z".into(),
                status: "pending".into(),
                edits: vec![EditRecord {
                    path: "a.txt".into(),
                    old_content: "old\n".into(),
                    new_content: "new\n".into(),
                    timestamp: 0,
                }],
                base_hashes: std::collections::BTreeMap::from([(
                    "a.txt".into(),
                    crate::security::sha256_hex(b"new\n"),
                )]),
                file_statuses: std::collections::BTreeMap::from([(
                    "a.txt".into(),
                    "pending".into(),
                )]),
                hunk_decisions: Default::default(),
                conflict_reasons: Default::default(),
                forced: false,
            }],
        }
    }

    #[test]
    fn list_empty() {
        let ws = tmp("empty");
        let (code, out, err) = run_review(&ws, ReviewCommand::List { id: None });
        assert_eq!(code, 0);
        assert_eq!(out, "No recorded reviews.\n");
        assert!(err.is_empty());
        let _ = fs::remove_dir_all(ws);
    }

    #[test]
    fn show_unknown() {
        let ws = tmp("unknown");
        let (code, _out, err) = run_review(&ws, ReviewCommand::Show { id: "nope".into() });
        assert_eq!(code, 1);
        assert!(err.contains("unknown review id"));
        let _ = fs::remove_dir_all(ws);
    }

    #[test]
    fn accept_and_reject_apply_files() {
        let ws = tmp("apply");
        let doc = sample_doc(&ws);
        write_doc_at(&ws, &doc);
        let (code, out, err) = run_review(
            &ws,
            ReviewCommand::Reject {
                id: "rev_1".into(),
                force: false,
            },
        );
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("rejected rev_1"));
        assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "old\n");

        let (code, out, err) = run_review(
            &ws,
            ReviewCommand::Accept {
                id: "rev_1".into(),
                force: false,
            },
        );
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("accepted rev_1"));
        assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "new\n");
        let _ = fs::remove_dir_all(ws);
    }

    #[test]
    fn conflict_without_force_errors() {
        let ws = tmp("conflict");
        let doc = sample_doc(&ws);
        fs::write(ws.join("a.txt"), "changed\n").unwrap();
        write_doc_at(&ws, &doc);
        let (code, _out, err) = run_review(
            &ws,
            ReviewCommand::Accept {
                id: "rev_1".into(),
                force: false,
            },
        );
        assert_eq!(code, 1);
        assert!(err.contains("stale"));
        assert!(err.contains("--force"));
        assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "changed\n");
        let _ = fs::remove_dir_all(ws);
    }

    #[test]
    fn dismiss_marks_rejected() {
        let ws = tmp("dismiss");
        let doc = sample_doc(&ws);
        fs::write(ws.join("a.txt"), "changed\n").unwrap();
        write_doc_at(&ws, &doc);
        let (code, out, err) = run_review(&ws, ReviewCommand::Dismiss { id: "rev_1".into() });
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("rejected rev_1"));
        let saved = read_doc(&ws);
        assert_eq!(saved.entries[0].status, "rejected");
        assert!(saved.entries[0].conflict_reasons.is_empty());
        let _ = fs::remove_dir_all(ws);
    }
}
