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
    crate::remote_ssh::effective_local_state_dir(cwd)
        .join(".champ")
        .join(".reviews.lock")
}

fn acquire_review_lock(
    cwd: &Path,
    exclusive: bool,
) -> Result<crate::file_lock::AdvisoryFileLock, String> {
    let state_root = crate::remote_ssh::effective_local_state_dir(cwd);
    let lock_path = review_lock_path(cwd);
    crate::file_lock::AdvisoryFileLock::acquire_under(&state_root, &lock_path, exclusive)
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

fn normalize_rel_filter(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

fn recompute_entry_status(entry: &mut ReviewEntry) {
    if entry.edits.is_empty() {
        return;
    }
    let all_accepted = entry
        .edits
        .iter()
        .all(|e| entry.file_statuses.get(&e.path).map(String::as_str) == Some("accepted"));
    let all_rejected = entry
        .edits
        .iter()
        .all(|e| entry.file_statuses.get(&e.path).map(String::as_str) == Some("rejected"));
    entry.status = if all_accepted {
        "accepted".to_string()
    } else if all_rejected {
        "rejected".to_string()
    } else if entry
        .edits
        .iter()
        .any(|e| entry.file_statuses.get(&e.path).map(String::as_str) == Some("conflicting"))
    {
        "conflicting".to_string()
    } else {
        "pending".to_string()
    };
}

fn apply_scoped(
    cwd: &Path,
    doc: &mut ReviewDocument,
    id: &str,
    status: &str,
    force: bool,
    file_filter: Option<&str>,
    hunk_index: Option<usize>,
) -> Result<Option<ReviewEntry>, String> {
    let Some(entry) = doc.entries.iter_mut().find(|e| e.id == id) else {
        return Ok(None);
    };

    // Resolve target file when --hunk or --file is supplied.
    let target_indices: Vec<usize> = match file_filter {
        Some(f) => {
            let norm = normalize_rel_filter(f);
            let matched: Vec<usize> = entry
                .edits
                .iter()
                .enumerate()
                .filter(|(_, e)| normalize_rel_filter(&e.path) == norm)
                .map(|(idx, _)| idx)
                .collect();
            if matched.is_empty() {
                return Err(format!(
                    "review \"{id}\" does not contain file \"{f}\""
                ));
            }
            matched
        }
        None => {
            if hunk_index.is_some() && entry.edits.len() > 1 {
                let files = entry
                    .edits
                    .iter()
                    .map(|e| e.path.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "--hunk requires --file when review \"{id}\" has multiple files ({files})"
                ));
            }
            (0..entry.edits.len()).collect()
        }
    };

    if let Some(hunk_num) = hunk_index {
        let edit_idx = target_indices[0];
        let edit = entry.edits[edit_idx].clone();
        let Some(target) = is_safe_path(cwd, &edit.path) else {
            return Err(format!("unsafe review path: {}", edit.path));
        };
        let expected = entry
            .base_hashes
            .get(&edit.path)
            .cloned()
            .unwrap_or_else(|| hash(&edit.new_content));
        let current = fs::read_to_string(&target).ok();
        if current.as_ref().map(|c| hash(c)) != Some(expected) && !force {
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

        let segments = diff_segments(&edit.old_content, &edit.new_content);
        let total_hunks = segments
            .iter()
            .filter(|s| matches!(s, DiffSegment::Hunk { .. }))
            .count();
        if hunk_num == 0 || hunk_num > total_hunks {
            return Err(format!(
                "hunk #{hunk_num} out of range for {} (has {total_hunks} hunk(s))",
                edit.path
            ));
        }

        let decisions = entry
            .hunk_decisions
            .entry(edit.path.clone())
            .or_default();
        decisions.insert(hunk_num.to_string(), status.to_string());

        let written = reconstruct_from_segments(&segments, decisions);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        crate::security::write_atomic_secure(&target, written.as_bytes(), false)?;
        // Keep base_hashes aligned with the exact post-hunk disk bytes so subsequent
        // --hunk accept/reject calls never false-conflict.
        entry.base_hashes.insert(edit.path.clone(), hash(&written));
        entry.conflict_reasons.remove(&edit.path);

        let all_hunks_accepted = (1..=total_hunks)
            .all(|n| decisions.get(&n.to_string()).map(String::as_str) == Some("accepted"));
        let all_hunks_rejected = (1..=total_hunks)
            .all(|n| decisions.get(&n.to_string()).map(String::as_str) == Some("rejected"));
        let file_status = if all_hunks_accepted {
            "accepted"
        } else if all_hunks_rejected {
            "rejected"
        } else {
            "partial"
        };
        entry
            .file_statuses
            .insert(edit.path.clone(), file_status.to_string());
        entry.forced = entry.forced || force;
        recompute_entry_status(entry);
        return Ok(Some(entry.clone()));
    }

    for edit_idx in target_indices {
        let edit = entry.edits[edit_idx].clone();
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
        // Record whole-file decision across all hunks for consistency.
        let total_hunks = split_into_hunks(&edit.old_content, &edit.new_content).len();
        if total_hunks > 0 {
            let dec = entry.hunk_decisions.entry(edit.path.clone()).or_default();
            for n in 1..=total_hunks {
                dec.insert(n.to_string(), status.to_string());
            }
        }
    }
    entry.forced = entry.forced || force;
    recompute_entry_status(entry);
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
        ReviewCommand::Diff { id, file } => {
            let Some(entry) = doc.entries.iter().find(|e| e.id == id) else {
                return (
                    1,
                    String::new(),
                    format!("champ: unknown review id \"{id}\"\n"),
                );
            };
            let norm_filter = file.as_deref().map(normalize_rel_filter);
            let mut out = String::new();
            let mut matched = 0usize;
            for edit in &entry.edits {
                if let Some(ref f) = norm_filter {
                    if normalize_rel_filter(&edit.path) != *f {
                        continue;
                    }
                }
                matched += 1;
                out.push_str(&format!("--- {}\n", edit.path));
                out.push_str(&simple_diff(
                    &edit.old_content,
                    &edit.new_content,
                    &edit.path,
                    entry.hunk_decisions.get(&edit.path),
                ));
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            if let Some(ref f) = file {
                if matched == 0 {
                    return (
                        1,
                        String::new(),
                        format!("champ: review \"{id}\" does not contain file \"{f}\"\n"),
                    );
                }
            }
            (0, out, String::new())
        }
        ReviewCommand::Accept {
            id,
            force,
            file,
            hunk,
        } => match apply_scoped(
            cwd,
            &mut doc,
            &id,
            "accepted",
            force,
            file.as_deref(),
            hunk,
        ) {
            Ok(Some(entry)) => {
                let _ = write_doc(cwd, &doc);
                let suffix = match (file.as_deref(), hunk) {
                    (Some(f), Some(h)) => format!(" ({f} hunk #{h})"),
                    (None, Some(h)) => format!(" (hunk #{h})"),
                    (Some(f), None) => format!(" ({f})"),
                    (None, None) => String::new(),
                };
                (
                    0,
                    format!("{} {}{suffix}\n", entry.status, entry.id),
                    String::new(),
                )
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
        ReviewCommand::Reject {
            id,
            force,
            file,
            hunk,
        } => match apply_scoped(
            cwd,
            &mut doc,
            &id,
            "rejected",
            force,
            file.as_deref(),
            hunk,
        ) {
            Ok(Some(entry)) => {
                let _ = write_doc(cwd, &doc);
                let suffix = match (file.as_deref(), hunk) {
                    (Some(f), Some(h)) => format!(" ({f} hunk #{h})"),
                    (None, Some(h)) => format!(" (hunk #{h})"),
                    (Some(f), None) => format!(" ({f})"),
                    (None, None) => String::new(),
                };
                (
                    0,
                    format!("{} {}{suffix}\n", entry.status, entry.id),
                    String::new(),
                )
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

#[derive(Clone, Debug)]
struct Hunk {
    old_lines: Vec<String>,
    new_lines: Vec<String>,
}

#[derive(Clone, Debug)]
enum DiffSegment {
    Equal(Vec<String>),
    Hunk {
        index: usize,
        old_lines: Vec<String>,
        new_lines: Vec<String>,
    },
}

fn text_to_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').map(str::to_string).collect()
    }
}

fn diff_segments(old_text: &str, new_text: &str) -> Vec<DiffSegment> {
    let old_lines = text_to_lines(old_text);
    let new_lines = text_to_lines(new_text);
    if old_lines == new_lines {
        return if old_lines.is_empty() {
            Vec::new()
        } else {
            vec![DiffSegment::Equal(old_lines)]
        };
    }
    let edits = compute_edits(&old_lines, &new_lines);
    let mut segments = Vec::new();
    let mut hunk_index = 0usize;
    let mut i = 0usize;
    while i < edits.len() {
        if edits[i].0 == EditType::Equal {
            let mut eq = Vec::new();
            while i < edits.len() && edits[i].0 == EditType::Equal {
                eq.push(edits[i].1.clone());
                i += 1;
            }
            segments.push(DiffSegment::Equal(eq));
        } else {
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
            hunk_index += 1;
            segments.push(DiffSegment::Hunk {
                index: hunk_index,
                old_lines: old_block,
                new_lines: new_block,
            });
        }
    }
    segments
}

/// Reconstruct file content from diff segments and per-hunk decisions:
/// undecided and `"accepted"` hunks retain `new_lines`; `"rejected"` hunks revert to `old_lines`.
fn reconstruct_from_segments(
    segments: &[DiffSegment],
    decisions: &std::collections::BTreeMap<String, String>,
) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for seg in segments {
        match seg {
            DiffSegment::Equal(eq) => {
                for l in eq {
                    lines.push(l.as_str());
                }
            }
            DiffSegment::Hunk {
                index,
                old_lines,
                new_lines,
            } => {
                let rejected = decisions
                    .get(&index.to_string())
                    .map(String::as_str)
                    == Some("rejected");
                let chosen = if rejected { old_lines } else { new_lines };
                for l in chosen {
                    lines.push(l.as_str());
                }
            }
        }
    }
    lines.join("\n")
}

fn split_into_hunks(old_text: &str, new_text: &str) -> Vec<Hunk> {
    diff_segments(old_text, new_text)
        .into_iter()
        .filter_map(|seg| match seg {
            DiffSegment::Hunk {
                old_lines,
                new_lines,
                ..
            } => Some(Hunk {
                old_lines,
                new_lines,
            }),
            DiffSegment::Equal(_) => None,
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditType {
    Equal,
    Insert,
    Delete,
}

const MAX_MYERS_EDIT_DISTANCE: usize = 2_048;

/// Prefix/suffix-trimmed Myers O(ND) shortest edit script with a bounded fallback
/// so large files never allocate quadratic DP tables.
fn compute_edits(a: &[String], b: &[String]) -> Vec<(EditType, String)> {
    let min_len = a.len().min(b.len());
    let mut prefix = 0usize;
    while prefix < min_len && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (min_len - prefix)
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];

    let mut out = Vec::with_capacity(a.len() + b.len());
    for line in &a[..prefix] {
        out.push((EditType::Equal, line.clone()));
    }
    out.extend(myers_mid_edits(a_mid, b_mid));
    for line in &a[a.len() - suffix..] {
        out.push((EditType::Equal, line.clone()));
    }
    out
}

fn myers_mid_edits(a: &[String], b: &[String]) -> Vec<(EditType, String)> {
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return b.iter().map(|s| (EditType::Insert, s.clone())).collect();
    }
    if m == 0 {
        return a.iter().map(|s| (EditType::Delete, s.clone())).collect();
    }
    let max_d = (n + m).min(MAX_MYERS_EDIT_DISTANCE);
    let offset = max_d as isize;
    let mut v = vec![0isize; 2 * max_d + 1];
    let mut trace: Vec<Vec<isize>> = Vec::new();

    let mut found_d: Option<usize> = None;
    'outer: for d in 0..=max_d {
        trace.push(v.clone());
        let d_i = d as isize;
        let mut k = -d_i;
        while k <= d_i {
            let mut x = if k == -d_i
                || (k != d_i && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize])
            {
                v[(offset + k + 1) as usize]
            } else {
                v[(offset + k - 1) as usize] + 1
            };
            let mut y = x - k;
            while (x as usize) < n && (y as usize) < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[(offset + k) as usize] = x;
            if (x as usize) >= n && (y as usize) >= m {
                found_d = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }

    let Some(final_d) = found_d else {
        // Bounded fallback when edit distance exceeds MAX_MYERS_EDIT_DISTANCE.
        let mut fallback = Vec::with_capacity(n + m);
        for line in a {
            fallback.push((EditType::Delete, line.clone()));
        }
        for line in b {
            fallback.push((EditType::Insert, line.clone()));
        }
        return fallback;
    };

    // Backtrack from (n, m) through saved V-vectors.
    let mut rev_ops: Vec<(EditType, String)> = Vec::new();
    let mut x = n as isize;
    let mut y = m as isize;
    for d in (1..=final_d).rev() {
        let prev_v = &trace[d];
        let d_i = d as isize;
        let k = x - y;
        let prev_k = if k == -d_i
            || (k != d_i && prev_v[(offset + k - 1) as usize] < prev_v[(offset + k + 1) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = prev_v[(offset + prev_k) as usize];
        let prev_y = prev_x - prev_k;

        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            rev_ops.push((EditType::Equal, a[x as usize].clone()));
        }
        if x == prev_x {
            y -= 1;
            rev_ops.push((EditType::Insert, b[y as usize].clone()));
        } else {
            x -= 1;
            rev_ops.push((EditType::Delete, a[x as usize].clone()));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        rev_ops.push((EditType::Equal, a[x as usize].clone()));
    }
    rev_ops.reverse();
    rev_ops
}

fn simple_diff(
    old: &str,
    new: &str,
    _path: &str,
    decisions: Option<&std::collections::BTreeMap<String, String>>,
) -> String {
    let hunks = split_into_hunks(old, new);
    if hunks.is_empty() {
        return "(no textual diff)\n".to_string();
    }
    let mut lines: Vec<String> = Vec::new();
    for (idx, h) in hunks.iter().take(20).enumerate() {
        let hunk_num = idx + 1;
        let status = decisions
            .and_then(|d| d.get(&hunk_num.to_string()))
            .map(|s| format!(" [{s}]"))
            .unwrap_or_default();
        lines.push(format!("@@ hunk #{hunk_num}{status} @@"));
        for l in &h.old_lines {
            lines.push(format!("-{l}"));
        }
        for l in &h.new_lines {
            lines.push(format!("+{l}"));
        }
        lines.push(String::new());
    }
    if hunks.len() > 20 {
        lines.push(format!("… ({} more hunk(s) not shown)", hunks.len() - 20));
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
                file: None,
                hunk: None,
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
                file: None,
                hunk: None,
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
                file: None,
                hunk: None,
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

    #[test]
    fn per_hunk_reject_and_accept_updates_disk_and_base_hashes_sequentially() {
        let ws = tmp("perhunk");
        let old = "line1\nold_a\nline3\nline4\nold_b\nline6\n";
        let new = "line1\nnew_a\nline3\nline4\nnew_b\nline6\n";
        fs::write(ws.join("multi.txt"), new).unwrap();
        let doc = ReviewDocument {
            version: 1,
            entries: vec![ReviewEntry {
                id: "rev_hunk".into(),
                created_at: "2026-01-01T00:00:00Z".into(),
                status: "pending".into(),
                edits: vec![EditRecord {
                    path: "multi.txt".into(),
                    old_content: old.into(),
                    new_content: new.into(),
                    timestamp: 0,
                }],
                base_hashes: std::collections::BTreeMap::from([(
                    "multi.txt".into(),
                    hash(new),
                )]),
                file_statuses: std::collections::BTreeMap::from([(
                    "multi.txt".into(),
                    "pending".into(),
                )]),
                hunk_decisions: Default::default(),
                conflict_reasons: Default::default(),
                forced: false,
            }],
        };
        write_doc_at(&ws, &doc);

        // Diff shows numbered hunks #1 and #2.
        let (dcode, dout, _) = run_review(
            &ws,
            ReviewCommand::Diff {
                id: "rev_hunk".into(),
                file: Some("multi.txt".into()),
            },
        );
        assert_eq!(dcode, 0);
        assert!(dout.contains("@@ hunk #1 @@"));
        assert!(dout.contains("@@ hunk #2 @@"));

        // Reject hunk #1 only -> hunk #1 reverts to old_a, undecided hunk #2 stays new_b.
        let (code1, _, err1) = run_review(
            &ws,
            ReviewCommand::Reject {
                id: "rev_hunk".into(),
                force: false,
                file: Some("multi.txt".into()),
                hunk: Some(1),
            },
        );
        assert_eq!(code1, 0, "{err1}");
        assert_eq!(
            fs::read_to_string(ws.join("multi.txt")).unwrap(),
            "line1\nold_a\nline3\nline4\nnew_b\nline6\n"
        );

        // Subsequent accept on hunk #2 succeeds WITHOUT false stale conflict because base_hashes updated!
        let (code2, _, err2) = run_review(
            &ws,
            ReviewCommand::Accept {
                id: "rev_hunk".into(),
                force: false,
                file: Some("multi.txt".into()),
                hunk: Some(2),
            },
        );
        assert_eq!(code2, 0, "{err2}");
        assert_eq!(
            fs::read_to_string(ws.join("multi.txt")).unwrap(),
            "line1\nold_a\nline3\nline4\nnew_b\nline6\n"
        );

        // Out-of-range hunk #3 fails cleanly.
        let (code3, _, err3) = run_review(
            &ws,
            ReviewCommand::Accept {
                id: "rev_hunk".into(),
                force: false,
                file: Some("multi.txt".into()),
                hunk: Some(3),
            },
        );
        assert_eq!(code3, 1);
        assert!(err3.contains("out of range"));

        let _ = fs::remove_dir_all(ws);
    }

    #[test]
    fn myers_diff_handles_large_file_with_small_middle_edit_quickly() {
        let mut old_lines: Vec<String> = (0..5_000).map(|i| format!("line_{i}")).collect();
        let mut new_lines = old_lines.clone();
        new_lines[2_500] = "line_2500_changed".into();
        let old = old_lines.join("\n");
        let new = new_lines.join("\n");
        let hunks = split_into_hunks(&old, &new);
        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].old_lines, vec!["line_2500"]);
        assert_eq!(hunks[0].new_lines, vec!["line_2500_changed"]);
        old_lines.clear();
    }
}
