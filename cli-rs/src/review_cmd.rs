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
    cwd.join(".champ").join("reviews.json")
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
    // simple stable hash (not crypto) is not acceptable; use sha256 via small impl-less approach?
    // No external crypto crate in deps. Use a deterministic FNV-1a 64-bit as placeholder? No - TS uses sha256.
    // We'll implement sha256 minimal inline.
    sha256_hex(content.as_bytes())
}

fn sha256_hex(data: &[u8]) -> String {
    // Minimal SHA-256 implementation.
    fn rotr(x: u32, n: u32) -> u32 {
        x.rotate_right(n)
    }
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let k: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut msg = data.to_vec();
    let bit_len = (msg.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
            let s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k[i])
                .wrapping_add(w[i]);
            let s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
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
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn iso_now() -> String {
    // UTC ISO-8601 second precision (TS-compatible enough for review store).
    let secs = now_ms() / 1000;
    let dt = unix_to_utc(secs);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        dt.0, dt.1, dt.2, dt.3, dt.4, dt.5
    )
}

fn unix_to_utc(secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let time = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (
        y,
        m as u32,
        d as u32,
        (time / 3600) as u32,
        ((time % 3600) / 60) as u32,
        (time % 60) as u32,
    )
}

fn civil_from_days(z: i64) -> (i32, i32, i32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe + era * 400) as i32;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as i32;
    let m = (mp + if mp < 10 { 3 } else { -9 }) as i32;
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d)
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
                    sha256_hex(b"new\n"),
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
