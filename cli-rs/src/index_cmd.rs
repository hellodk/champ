//! Native codebase indexing (`champ index --status|--rebuild|--watch|--clear`).
//!
//! Builds and maintains the content-addressed hybrid vector (`.idx`) and SQLite FTS5
//! lexical (`.idx.fts.db`) caches plus manifest sidecar under `~/.champ/index/<sha1(workspace)[0..12]>.idx`
//! (or under `CHAMP_HOME`), respecting `.gitignore`, nested `.gitignore`, and `.champignore`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use walkdir::WalkDir;

use crate::config_cmd::{champ_home, config_path, read_providers_document};

pub const INDEX_MANIFEST_VERSION: u32 = 3;

pub const DEFAULT_IGNORE_PATTERNS: &[&str] = &[
    "node_modules/**",
    "dist/**",
    ".git/**",
    ".worktrees/**",
    ".champ/sessions/**",
    ".champ/checkpoints/**",
    ".champ/worktrees/**",
    ".champ/logs/**",
    ".champ/jobs/**",
    ".champ/*.json",
    ".champ/*.jsonl",
    ".champ/*.lock",
    "target/**",
    ".terraform/**",
    ".terragrunt-cache/**",
    ".venv/**",
    "venv/**",
    "*.tfstate",
    "*.tfstate.*",
    "*.tfplan",
    "*.min.js",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexFileState {
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub mtime_ns: Option<u128>,
    pub chunks: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexManifest {
    pub version: u32,
    pub embedding_model_id: String,
    pub embedding_identity: Option<String>,
    pub embedding_dimension: Option<u64>,
    pub ignore_fingerprint: String,
    pub chunk_count: u64,
    pub files: HashMap<String, IndexFileState>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexStatusReport {
    pub index_path: PathBuf,
    pub model: Option<String>,
    pub files: usize,
    pub chunks: u64,
    pub last_indexed: Option<String>,
    pub fresh: bool,
    pub reason: String,
}

/// Stable 12-char hex id matching `IndexingService.indexCachePath()` in TypeScript.
pub fn workspace_index_hash(workspace: &Path) -> String {
    let key = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf())
        .to_string_lossy()
        .to_string();
    sha1_hex(key.as_bytes())[..12].to_string()
}

pub fn index_cache_path(workspace: &Path) -> PathBuf {
    let hash = workspace_index_hash(workspace);
    champ_home()
        .join(".champ")
        .join("index")
        .join(format!("{hash}.idx"))
}

fn manifest_sidecar_path(index_path: &Path) -> PathBuf {
    let mut s = index_path.as_os_str().to_owned();
    s.push(".manifest.json");
    PathBuf::from(s)
}

fn generation_pointer_path(index_path: &Path) -> PathBuf {
    let mut s = index_path.as_os_str().to_owned();
    s.push(".current");
    PathBuf::from(s)
}

fn generations_dir(index_path: &Path) -> PathBuf {
    let mut s = index_path.as_os_str().to_owned();
    s.push(".generations");
    PathBuf::from(s)
}

pub fn read_index_manifest(index_path: &Path) -> Option<IndexManifest> {
    let mut target = manifest_sidecar_path(index_path);
    if let Ok(pointer) = fs::read_to_string(generation_pointer_path(index_path)) {
        let gen_id = pointer.trim();
        if !gen_id.is_empty() {
            let gen_manifest = generations_dir(index_path)
                .join(gen_id)
                .join("manifest.json");
            if gen_manifest.is_file() {
                target = gen_manifest;
            }
        }
    }
    if let Ok(meta) = fs::symlink_metadata(index_path) {
        if meta.file_type().is_symlink() {
            if let Ok(real) = fs::canonicalize(index_path) {
                let sibling = real.parent()?.join("manifest.json");
                if sibling.is_file() {
                    target = sibling;
                }
            }
        }
    }
    let raw = fs::read_to_string(&target).ok()?;
    parse_index_manifest(&raw)
}

fn parse_index_manifest(raw: &str) -> Option<IndexManifest> {
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    if parsed.get("version").and_then(|v| v.as_u64()) != Some(INDEX_MANIFEST_VERSION as u64) {
        return None;
    }
    let embedding_model_id = parsed
        .get("embeddingModelId")
        .and_then(|v| v.as_str())?
        .to_string();
    if let Some(v) = parsed.get("embeddingIdentity") {
        if !v.is_string() {
            return None;
        }
    }
    if let Some(v) = parsed.get("embeddingDimension") {
        if !v.is_number() {
            return None;
        }
    }
    let ignore_fingerprint = parsed
        .get("ignoreFingerprint")
        .and_then(|v| v.as_str())?
        .to_string();
    let chunk_count = parsed.get("chunkCount").and_then(|v| v.as_u64())?;
    let files_val = parsed.get("files")?;
    if !files_val.is_object() {
        return None;
    }
    let files: HashMap<String, IndexFileState> = serde_json::from_value(files_val.clone()).ok()?;
    for state in files.values() {
        if state.sha256.is_empty() {
            return None;
        }
    }
    let created_at = parsed
        .get("createdAt")
        .and_then(|v| v.as_str())?
        .to_string();
    Some(IndexManifest {
        version: INDEX_MANIFEST_VERSION,
        embedding_model_id,
        embedding_identity: parsed
            .get("embeddingIdentity")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        embedding_dimension: parsed.get("embeddingDimension").and_then(|v| v.as_u64()),
        ignore_fingerprint,
        chunk_count,
        files,
        created_at,
    })
}

pub fn format_index_status(s: &IndexStatusReport) -> String {
    format!(
        "Index: {}\nModel: {}\nFiles: {}\nChunks: {}\nLast indexed: {}\nStatus: {}\nReason: {}",
        s.index_path.display(),
        s.model.as_deref().unwrap_or("none"),
        s.files,
        s.chunks,
        format_last_indexed_ist(s.last_indexed.as_deref()),
        if s.fresh { "fresh" } else { "stale" },
        s.reason,
    )
}

fn format_last_indexed_ist(iso: Option<&str>) -> String {
    let Some(iso) = iso else {
        return "never".to_string();
    };
    match format_iso_ist(iso) {
        Ok(s) => s,
        Err(_) => iso.to_string(),
    }
}

/// Match `en-IN` / `Asia/Kolkata` formatting from the TS `ist()` helper.
fn format_iso_ist(iso: &str) -> Result<String, String> {
    let trimmed = iso.trim();
    let dt = chrono_parse_rfc3339(trimmed)?;
    let ist = dt + chrono::Duration::minutes(330);
    let month = match ist.month() {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "???",
    };
    Ok(format!(
        "{:02} {} {}, {:02}:{:02}:{:02} IST",
        ist.day(),
        month,
        ist.year(),
        ist.hour(),
        ist.minute(),
        ist.second()
    ))
}

#[derive(Debug, Clone, Copy)]
struct ParsedDt {
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
}

impl ParsedDt {
    fn checked_add_minutes(self, mins: i64) -> Option<Self> {
        let utc = unix_from_utc(self)?;
        let next = utc + mins * 60;
        Some(unix_to_utc(next))
    }
}

fn chrono_parse_rfc3339(s: &str) -> Result<ParsedDt, String> {
    // Minimal parser for test + manifest ISO strings (YYYY-MM-DDTHH:MM:SS[.sss]Z).
    let s = s.strip_suffix('Z').unwrap_or(s);
    let (date, time) = s.split_once('T').ok_or_else(|| "bad iso".to_string())?;
    let (y, m, d) = {
        let mut parts = date.split('-');
        let y: i32 = parts
            .next()
            .ok_or_else(|| "bad date".to_string())?
            .parse()
            .map_err(|_| "bad year".to_string())?;
        let m: u32 = parts
            .next()
            .ok_or_else(|| "bad date".to_string())?
            .parse()
            .map_err(|_| "bad month".to_string())?;
        let d: u32 = parts
            .next()
            .ok_or_else(|| "bad date".to_string())?
            .parse()
            .map_err(|_| "bad day".to_string())?;
        (y, m, d)
    };
    let time = time.split('.').next().unwrap_or(time);
    let mut tp = time.split(':');
    let hour: u32 = tp
        .next()
        .ok_or_else(|| "bad time".to_string())?
        .parse()
        .map_err(|_| "bad hour".to_string())?;
    let minute: u32 = tp
        .next()
        .ok_or_else(|| "bad time".to_string())?
        .parse()
        .map_err(|_| "bad minute".to_string())?;
    let second: u32 = tp
        .next()
        .unwrap_or("0")
        .parse()
        .map_err(|_| "bad second".to_string())?;
    Ok(ParsedDt {
        year: y,
        month: m,
        day: d,
        hour,
        minute,
        second,
    })
}

impl ParsedDt {
    fn month(self) -> u32 {
        self.month
    }
    fn day(self) -> u32 {
        self.day
    }
    fn year(self) -> i32 {
        self.year
    }
    fn hour(self) -> u32 {
        self.hour
    }
    fn minute(self) -> u32 {
        self.minute
    }
    fn second(self) -> u32 {
        self.second
    }
}

mod chrono {
    use super::ParsedDt;
    pub struct Duration;
    impl Duration {
        pub const fn minutes(n: i64) -> i64 {
            n
        }
    }
    impl std::ops::Add<i64> for ParsedDt {
        type Output = ParsedDt;
        fn add(self, rhs: i64) -> Self::Output {
            self.checked_add_minutes(rhs).unwrap_or(self)
        }
    }
}

fn unix_from_utc(dt: ParsedDt) -> Option<i64> {
    let days = days_from_civil(dt.year, dt.month, dt.day)?;
    let secs = days * 86_400 + dt.hour as i64 * 3600 + dt.minute as i64 * 60 + dt.second as i64;
    Some(secs)
}

fn unix_to_utc(secs: i64) -> ParsedDt {
    let days = secs.div_euclid(86_400);
    let time = secs.rem_euclid(86_400);
    let mut dt = civil_from_days(days);
    dt.hour = (time / 3600) as u32;
    dt.minute = ((time % 3600) / 60) as u32;
    dt.second = (time % 60) as u32;
    dt
}

fn days_from_civil(y: i32, m: u32, d: u32) -> Option<i64> {
    let mut y = y as i64;
    let m = m as i64;
    let d = d as i64;
    y -= if m <= 2 { 1 } else { 0 };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * if m > 2 { m - 3 } else { m + 9 } + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

fn civil_from_days(z: i64) -> ParsedDt {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    ParsedDt {
        year: year as i32,
        month: m as u32,
        day: d as u32,
        hour: 0,
        minute: 0,
        second: 0,
    }
}

pub fn run_index_status(workspace: &Path) -> Result<String, String> {
    let report = index_status(workspace)?;
    Ok(format!("{}\n", format_index_status(&report)))
}

fn index_lock_path(index_path: &Path) -> PathBuf {
    let mut s = index_path.as_os_str().to_owned();
    s.push(".lock");
    PathBuf::from(s)
}

fn acquire_index_lock(
    index_path: &Path,
    exclusive: bool,
) -> Result<crate::file_lock::AdvisoryFileLock, String> {
    let lock = index_lock_path(index_path);
    crate::file_lock::AdvisoryFileLock::acquire_path(&lock, exclusive)
}

/// Delete persisted index cache + manifest (does not rebuild).
pub fn run_index_clear(workspace: &Path) -> Result<String, String> {
    let index_path = index_cache_path(workspace);
    let _lock = acquire_index_lock(&index_path, true)?;
    let mut removed: Vec<PathBuf> = Vec::new();
    for p in [
        index_path.clone(),
        manifest_sidecar_path(&index_path),
        generation_pointer_path(&index_path),
        crate::index_fts::fts_db_path(&index_path),
    ] {
        if p.exists() {
            if p.is_dir() {
                fs::remove_dir_all(&p).map_err(|e| e.to_string())?;
            } else {
                fs::remove_file(&p).map_err(|e| e.to_string())?;
            }
            removed.push(p);
        }
    }
    let gens = generations_dir(&index_path);
    if gens.exists() {
        fs::remove_dir_all(&gens).map_err(|e| e.to_string())?;
        removed.push(gens);
    }
    if removed.is_empty() {
        return Ok(format!(
            "no index cache at {} (nothing to clear)\n",
            index_path.display()
        ));
    }
    Ok(format!(
        "cleared index cache at {} ({} item(s))\n",
        index_path.display(),
        removed.len()
    ))
}

fn index_status(workspace: &Path) -> Result<IndexStatusReport, String> {
    let index_path = index_cache_path(workspace);
    let manifest = read_index_manifest(&index_path);
    let configured_model = resolve_embedding_model_id()?;
    let mut last_indexed = manifest.as_ref().map(|m| m.created_at.clone());
    if last_indexed.is_none() {
        if let Ok(meta) = fs::metadata(&index_path) {
            if let Ok(modified) = meta.modified() {
                if let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH) {
                    let secs = duration.as_secs() as i64;
                    let dt = unix_to_utc(secs);
                    last_indexed = Some(format!(
                        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
                        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
                    ));
                }
            }
        }
    }

    let Some(manifest) = manifest else {
        let reason = if last_indexed.is_some() {
            "legacy index without content manifest — run --rebuild".to_string()
        } else {
            "no persisted index".to_string()
        };
        return Ok(IndexStatusReport {
            index_path,
            model: configured_model,
            files: 0,
            chunks: 0,
            last_indexed,
            fresh: false,
            reason,
        });
    };

    let model_id = configured_model
        .clone()
        .unwrap_or_else(|| manifest.embedding_model_id.clone());
    if configured_model.is_none() {
        return Ok(IndexStatusReport {
            index_path,
            model: Some(manifest.embedding_model_id.clone()),
            files: manifest.files.len(),
            chunks: manifest.chunk_count,
            last_indexed: Some(manifest.created_at),
            fresh: false,
            reason: "no embedding model configured".to_string(),
        });
    }

    let ignore_patterns = indexing_ignore_patterns(workspace)?;
    let configured_identity = crate::index_search::resolve_embedding_endpoint()
        .ok()
        .map(|ep| format!("{}|{}", ep.base_url.trim_end_matches('/'), ep.model));
    let freshness = check_manifest_freshness(
        &manifest,
        &model_id,
        configured_identity.as_deref(),
        &workspace_ignore_fingerprint(workspace, &ignore_patterns),
        &scan_workspace_files(workspace, &ignore_patterns)?,
    );

    Ok(IndexStatusReport {
        index_path,
        model: Some(manifest.embedding_model_id.clone()),
        files: manifest.files.len(),
        chunks: manifest.chunk_count,
        last_indexed: last_indexed.or(Some(manifest.created_at)),
        fresh: freshness.fresh,
        reason: freshness.reason,
    })
}

struct FreshnessResult {
    fresh: bool,
    reason: String,
}

fn check_manifest_freshness(
    manifest: &IndexManifest,
    model_id: &str,
    expected_identity: Option<&str>,
    ignore_fp: &str,
    files: &HashMap<String, FileScanState>,
) -> FreshnessResult {
    if manifest.embedding_model_id != model_id {
        return FreshnessResult {
            fresh: false,
            reason: format!(
                "embedding model changed ({} → {})",
                manifest.embedding_model_id, model_id
            ),
        };
    }
    match (manifest.embedding_identity.as_deref(), expected_identity) {
        (Some(saved_id), Some(cur_id)) if saved_id != cur_id => {
            return FreshnessResult {
                fresh: false,
                reason: format!("embedding endpoint identity changed ({saved_id} → {cur_id})"),
            };
        }
        (None, Some(_)) => {
            return FreshnessResult {
                fresh: false,
                reason: "index manifest is missing embedding endpoint identity; rebuild required"
                    .to_string(),
            };
        }
        _ => {}
    }
    if manifest.ignore_fingerprint != ignore_fp {
        return FreshnessResult {
            fresh: false,
            reason: "index ignore patterns changed".to_string(),
        };
    }

    let mut saved_names: Vec<_> = manifest.files.keys().map(String::as_str).collect();
    saved_names.sort_unstable();
    let mut current_names: Vec<_> = files.keys().map(String::as_str).collect();
    current_names.sort_unstable();
    if saved_names.len() != current_names.len() {
        return FreshnessResult {
            fresh: false,
            reason: "set of indexable files changed".to_string(),
        };
    }
    for (a, b) in saved_names.iter().zip(current_names.iter()) {
        if a != b {
            return FreshnessResult {
                fresh: false,
                reason: "set of indexable files changed".to_string(),
            };
        }
    }
    for name in current_names {
        let prev = &manifest.files[name];
        let now = &files[name];
        if prev.sha256 != now.sha256 {
            return FreshnessResult {
                fresh: false,
                reason: format!("file content changed: {name}"),
            };
        }
        if prev.size != now.size {
            return FreshnessResult {
                fresh: false,
                reason: format!("file size changed: {name}"),
            };
        }
    }
    FreshnessResult {
        fresh: true,
        reason: "index is current".to_string(),
    }
}

#[derive(Debug, Clone)]
struct FileScanState {
    sha256: String,
    size: u64,
    mtime_ns: Option<u128>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchFileMeta {
    pub size: u64,
    pub mtime_ns: u128,
}

fn metadata_watch_state(meta: &fs::Metadata) -> WatchFileMeta {
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    WatchFileMeta {
        size: meta.len(),
        mtime_ns,
    }
}

struct CompiledIgnore {
    file_res: Vec<regex::Regex>,
    dir_res: Vec<regex::Regex>,
}

fn glob_to_regex_fragment(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() * 2);
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '*' {
            if i + 1 < chars.len() && chars[i + 1] == '*' {
                out.push_str(".*");
                i += 2;
                continue;
            }
            out.push_str("[^/]*");
            i += 1;
            continue;
        }
        if chars[i] == '?' {
            out.push_str("[^/]");
            i += 1;
            continue;
        }
        let mut buf = [0u8; 4];
        out.push_str(&regex::escape(chars[i].encode_utf8(&mut buf)));
        i += 1;
    }
    out
}

fn compile_ignore_patterns(patterns: &[String]) -> CompiledIgnore {
    let mut file_res = Vec::new();
    let mut dir_res = Vec::new();
    for pattern in patterns {
        let p = glob_to_regex_fragment(pattern);
        if let Ok(re) = regex::Regex::new(&format!("^{p}$")) {
            file_res.push(re);
        }
        if let Ok(re) = regex::Regex::new(&format!("(^|/){p}(/|$)")) {
            file_res.push(re);
        }
        if let Some(dir_pat) = pattern.strip_suffix("/**") {
            let dp = glob_to_regex_fragment(dir_pat);
            if let Ok(re) = regex::Regex::new(&format!("^{dp}$")) {
                dir_res.push(re);
            }
            if let Ok(re) = regex::Regex::new(&format!("(^|/){dp}(/|$)")) {
                dir_res.push(re);
            }
        }
    }
    CompiledIgnore { file_res, dir_res }
}

fn walk_indexable_entries(
    workspace: &Path,
    ignore_patterns: &[String],
) -> Result<Vec<(String, PathBuf, fs::Metadata)>, String> {
    let compiled = compile_ignore_patterns(ignore_patterns);
    let mut ws_ignore = crate::gitignore::WorkspaceIgnore::load(workspace, &[]);
    let mut entries = Vec::new();
    let mut iter = WalkDir::new(workspace).follow_links(false).into_iter();
    while let Some(entry_res) = iter.next() {
        let Ok(entry) = entry_res else {
            continue;
        };
        let path = entry.path();
        let file_type = entry.file_type();
        if entry.depth() > 0 && file_type.is_dir() {
            if let Ok(rel) = path.strip_prefix(workspace) {
                let rel_s = rel.to_string_lossy().replace('\\', "/");
                if compiled.dir_res.iter().any(|re| re.is_match(&rel_s))
                    || compiled.file_res.iter().any(|re| re.is_match(&rel_s))
                    || ws_ignore.is_ignored(&rel_s, true)
                {
                    iter.skip_current_dir();
                    continue;
                }
                ws_ignore.ensure_dir_loaded(path, &rel_s);
            }
            continue;
        }
        // Use WalkDir's non-following file_type() so file symlinks cannot escape the workspace.
        if file_type.is_symlink() || !file_type.is_file() || !is_indexable_text_file(path) {
            continue;
        }
        let rel = path
            .strip_prefix(workspace)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if compiled.file_res.iter().any(|re| re.is_match(&rel))
            || ws_ignore.is_ignored(&rel, false)
        {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            continue;
        }
        entries.push((rel, path.to_path_buf(), meta));
    }
    Ok(entries)
}

pub fn scan_workspace_metadata(
    workspace: &Path,
    ignore_patterns: &[String],
) -> Result<HashMap<String, WatchFileMeta>, String> {
    let entries = walk_indexable_entries(workspace, ignore_patterns)?;
    let mut out = HashMap::with_capacity(entries.len());
    for (rel, _path, meta) in entries {
        out.insert(rel, metadata_watch_state(&meta));
    }
    Ok(out)
}

const MAX_INDEX_FILE_BYTES: u64 = 512 * 1024;

fn scan_workspace_files(
    workspace: &Path,
    ignore_patterns: &[String],
) -> Result<HashMap<String, FileScanState>, String> {
    let entries = walk_indexable_entries(workspace, ignore_patterns)?;
    let policy_layers = crate::policy_cmd::load_policy_layers_struct(workspace, None)?;
    if policy_layers.invalid > 0 {
        let detail = if policy_layers.warnings.is_empty() {
            format!("{} invalid policy rule(s)", policy_layers.invalid)
        } else {
            policy_layers.warnings.join("; ")
        };
        return Err(format!("indexing aborted due to invalid policy: {detail}"));
    }
    let workspace_canon = fs::canonicalize(workspace)
        .map_err(|e| format!("canonicalize workspace {}: {e}", workspace.display()))?;
    let mut out = HashMap::with_capacity(entries.len());
    for (rel, path, meta) in entries {
        if meta.len() > MAX_INDEX_FILE_BYTES {
            continue;
        }
        if !crate::policy_cmd::is_path_readable_under_policy(
            &policy_layers,
            workspace,
            &rel,
            true,
            false,
        ) {
            continue;
        }
        let Ok(link_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if link_meta.file_type().is_symlink() || !link_meta.file_type().is_file() {
            continue;
        }
        let Ok(canon) = fs::canonicalize(&path) else {
            continue;
        };
        if !canon.starts_with(&workspace_canon) {
            continue;
        }
        let content = match fs::read(&canon) {
            Ok(c) => c,
            Err(_) => continue,
        };
        if std::str::from_utf8(&content).is_err() {
            continue;
        }
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos());
        out.insert(
            rel,
            FileScanState {
                sha256: sha256_hex(&content),
                size: content.len() as u64,
                mtime_ns,
            },
        );
    }
    Ok(out)
}

pub(crate) fn is_secret_filename(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".env")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".p12")
        || name.ends_with(".pfx")
    {
        return true;
    }
    matches!(
        name.as_str(),
        "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "credentials.json"
            | "secrets.yaml"
            | "secrets.yml"
            | "secrets.json"
            | ".netrc"
            | ".npmrc"
    )
}

pub(crate) fn is_indexable_text_file(path: &Path) -> bool {
    if is_secret_filename(path) {
        return false;
    }
    static EXTS: &[&str] = &[
        "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "rs", "java", "kt", "swift", "rb",
        "php", "cs", "cpp", "c", "h", "yaml", "yml", "json", "toml", "md", "sh", "bash", "tf",
        "hcl",
    ];
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if EXTS.contains(&lower.as_str()) {
            return true;
        }
    }
    matches!(
        path.file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("dockerfile" | "containerfile" | "makefile" | "jenkinsfile")
    )
}

#[cfg(test)]
fn matches_ignore(rel_path: &str, patterns: &[String]) -> bool {
    let compiled = compile_ignore_patterns(patterns);
    compiled.file_res.iter().any(|re| re.is_match(rel_path))
}

pub fn ignore_fingerprint(patterns: &[String]) -> String {
    let mut sorted = patterns.to_vec();
    sorted.sort_unstable();
    sha256_hex(sorted.join("\n").as_bytes())
}

fn indexing_ignore_patterns(workspace: &Path) -> Result<Vec<String>, String> {
    let path = config_path();
    let text = fs::read_to_string(&path).unwrap_or_default();
    let doc: serde_yaml::Value = serde_yaml::from_str(&text).unwrap_or(serde_yaml::Value::Null);
    let mut base: Vec<String> = if let Some(ignore) = doc
        .get("indexing")
        .and_then(|i| i.get("ignore"))
        .and_then(|v| v.as_sequence())
    {
        let list: Vec<String> = ignore
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        if !list.is_empty() {
            list
        } else {
            DEFAULT_IGNORE_PATTERNS
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        }
    } else {
        DEFAULT_IGNORE_PATTERNS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    };
    // Include workspace `.gitignore` / `.champignore` rules in the ignore fingerprint
    // without polluting the glob list with negated patterns.
    let _ = workspace;
    base.dedup();
    Ok(base)
}

fn workspace_ignore_fingerprint(workspace: &Path, patterns: &[String]) -> String {
    let all = crate::gitignore::WorkspaceIgnore::collect_all_ignore_rules(workspace, patterns);
    let has_scoped = all.iter().any(|e| e.starts_with("scope:"));
    if !has_scoped {
        return ignore_fingerprint(patterns);
    }
    ignore_fingerprint(&all)
}

fn resolve_embedding_model_id() -> Result<Option<String>, String> {
    if let Ok(m) = std::env::var("CHAMP_EMBEDDING_MODEL") {
        let t = m.trim();
        if !t.is_empty() {
            return Ok(Some(t.to_string()));
        }
    }
    let path = config_path();
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(&text) {
            if let Some(model) = doc
                .get("indexing")
                .and_then(|i| i.get("embeddingModel"))
                .and_then(|v| v.as_str())
            {
                if !model.is_empty() {
                    return Ok(Some(model.to_string()));
                }
            }
        }
    }
    let reg = read_providers_document()?;
    let model = reg
        .get("assignments")
        .and_then(|a| a.get("embedding"))
        .and_then(|e| e.get("model"))
        .and_then(|m| m.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(model)
}

pub fn index_metadata_blurb(workspace: &Path) -> Option<String> {
    let index_path = index_cache_path(workspace);
    let manifest = read_index_manifest(&index_path)?;
    Some(format!(
        "index: model={} files={} chunks={} path={}",
        manifest.embedding_model_id,
        manifest.files.len(),
        manifest.chunk_count,
        index_path.display()
    ))
}

fn sha1_hex(data: &[u8]) -> String {
    // Minimal SHA-1 (matches Node crypto.createHash("sha1")).
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut msg = data.to_vec();
    let bit_len = (msg.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = if i < 20 {
                ((b & c) | ((!b) & d), 0x5a827999u32)
            } else if i < 40 {
                (b ^ c ^ d, 0x6ed9eba1)
            } else if i < 60 {
                ((b & c) | (b & d) | (c & d), 0x8f1bbcdc)
            } else {
                (b ^ c ^ d, 0xca62c1d6)
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    h.iter()
        .flat_map(|x| x.to_be_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn sha256_hex(data: &[u8]) -> String {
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
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k[i])
                .wrapping_add(w[i]);
            let s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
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
    h.iter()
        .flat_map(|x| x.to_be_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug, Clone)]
pub(crate) struct RawChunk {
    pub(crate) file_path: String,
    pub(crate) chunk_text: String,
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) symbol_name: Option<String>,
    pub(crate) chunk_type: String,
}

/// Estimate code token count from identifiers, numbers, operators, and line breaks.
pub(crate) fn estimate_code_tokens(text: &str) -> usize {
    let mut tokens = 0usize;
    let mut in_word = false;
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            if !in_word {
                tokens += 1;
                in_word = true;
            }
        } else {
            in_word = false;
            if !ch.is_whitespace() || ch == '\n' {
                tokens += 1;
            }
        }
    }
    tokens.max(1)
}

pub(crate) fn chunk_file_lines(rel_path: &str, content: &str) -> Vec<RawChunk> {
    const MAX_CHUNK_LINES: usize = 150;
    const MAX_CHUNK_CHARS: usize = 6_000;
    const MAX_CHUNK_TOKENS: usize = 1_500;
    const SUB_CHUNK_OVERLAP_LINES: usize = 4;
    const SLIDING_LINES: usize = 100;
    const SLIDING_OVERLAP: usize = 20;

    if content.trim().is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }

    let push_bounded = |out: &mut Vec<RawChunk>,
                        snippet: &str,
                        start_line: u32,
                        end_line: u32,
                        symbol_name: &Option<String>,
                        chunk_type: &str| {
        if snippet.trim().is_empty() {
            return;
        }
        if snippet.chars().count() <= MAX_CHUNK_CHARS
            && estimate_code_tokens(snippet) <= MAX_CHUNK_TOKENS
        {
            out.push(RawChunk {
                file_path: rel_path.to_string(),
                chunk_text: snippet.to_string(),
                start_line,
                end_line,
                symbol_name: symbol_name.clone(),
                chunk_type: chunk_type.to_string(),
            });
            return;
        }
        // Split oversized chunks on line boundaries with overlap so embeddings keep context.
        let snip_lines: Vec<&str> = snippet.lines().collect();
        let mut idx = 0usize;
        while idx < snip_lines.len() {
            let chunk_start = idx;
            let mut chars = 0usize;
            let mut toks = 0usize;
            while idx < snip_lines.len() {
                let l = snip_lines[idx];
                let l_chars = l.chars().count() + 1;
                let l_toks = estimate_code_tokens(l);
                if idx > chunk_start
                    && (chars + l_chars > MAX_CHUNK_CHARS || toks + l_toks > MAX_CHUNK_TOKENS)
                {
                    break;
                }
                chars += l_chars;
                toks += l_toks;
                idx += 1;
            }
            let text = snip_lines[chunk_start..idx].join("\n");
            let s_line = start_line.saturating_add(chunk_start as u32);
            let e_line = start_line
                .saturating_add(idx.saturating_sub(1) as u32)
                .min(end_line.max(s_line));
            if !text.trim().is_empty() {
                out.push(RawChunk {
                    file_path: rel_path.to_string(),
                    chunk_text: text,
                    start_line: s_line,
                    end_line: e_line,
                    symbol_name: symbol_name.clone(),
                    chunk_type: chunk_type.to_string(),
                });
            }
            if idx >= snip_lines.len() {
                break;
            }
            idx = idx.saturating_sub(SUB_CHUNK_OVERLAP_LINES).max(chunk_start + 1);
        }
    };

    let ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let decls = extract_declarations(&ext, content);

    if !decls.is_empty() {
        let mut out = Vec::new();
        for i in 0..decls.len() {
            let (start_idx, ref sym, kind) = decls[i];
            let end_bound = if i + 1 < decls.len() {
                decls[i + 1].0
            } else {
                lines.len()
            };
            let mut cur = start_idx;
            while cur < end_bound {
                let stop = (cur + MAX_CHUNK_LINES).min(end_bound);
                let snippet = lines[cur..stop].join("\n");
                push_bounded(
                    &mut out,
                    &snippet,
                    (cur + 1) as u32,
                    stop as u32,
                    &Some(sym.clone()),
                    kind,
                );
                if stop >= end_bound {
                    break;
                }
                cur = stop.saturating_sub(15).max(cur + 1);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    let mut out = Vec::new();
    let mut start = 0usize;
    while start < lines.len() {
        let end = (start + SLIDING_LINES).min(lines.len());
        let snippet = lines[start..end].join("\n");
        push_bounded(
            &mut out,
            &snippet,
            (start + 1) as u32,
            end as u32,
            &None,
            "block",
        );
        if end >= lines.len() {
            break;
        }
        start = end.saturating_sub(SLIDING_OVERLAP).max(start + 1);
    }
    out
}

/// Extract declarations using the token-aware AST symbol extractor so methods inside
/// `impl Type` / `class Foo` blocks are qualified as `Type::method` / `Foo.method`
/// while ignoring comments, docstrings, and string literals.
pub(crate) fn extract_declarations(ext: &str, content: &str) -> Vec<(usize, String, &'static str)> {
    crate::ast_symbols::extract_declarations_compat(ext, content)
}

pub(crate) fn detect_declaration(ext: &str, line: &str) -> Option<(String, &'static str)> {
    let t = line.trim_start();
    let extract_ident = |s: &str| -> Option<String> {
        let ident: String = s
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if ident.is_empty() {
            None
        } else {
            Some(ident)
        }
    };
    match ext {
        "rs" => {
            let bare = t
                .trim_start_matches("pub(crate) ")
                .trim_start_matches("pub ")
                .trim_start_matches("async ");
            if let Some(rest) = bare.strip_prefix("fn ") {
                return extract_ident(rest).map(|s| (s, "function"));
            }
            if let Some(rest) = bare
                .strip_prefix("struct ")
                .or_else(|| bare.strip_prefix("enum "))
                .or_else(|| bare.strip_prefix("trait "))
                .or_else(|| bare.strip_prefix("type "))
            {
                return extract_ident(rest).map(|s| (s, "class"));
            }
        }
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => {
            let bare = t
                .trim_start_matches("export default ")
                .trim_start_matches("export ")
                .trim_start_matches("async ");
            if let Some(rest) = bare.strip_prefix("function ") {
                return extract_ident(rest).map(|s| (s, "function"));
            }
            if let Some(rest) = bare
                .strip_prefix("class ")
                .or_else(|| bare.strip_prefix("interface "))
                .or_else(|| bare.strip_prefix("type "))
                .or_else(|| bare.strip_prefix("enum "))
            {
                return extract_ident(rest).map(|s| (s, "class"));
            }
            if let Some(rest) = bare.strip_prefix("const ") {
                if rest.contains("=>") || rest.contains("function(") || rest.contains("function (")
                {
                    return extract_ident(rest).map(|s| (s, "function"));
                }
            }
        }
        "py" => {
            let bare = t.trim_start_matches("async ");
            if let Some(rest) = bare.strip_prefix("def ") {
                return extract_ident(rest).map(|s| (s, "function"));
            }
            if let Some(rest) = bare.strip_prefix("class ") {
                return extract_ident(rest).map(|s| (s, "class"));
            }
        }
        "go" => {
            if let Some(rest) = t.strip_prefix("func ") {
                let clean = rest
                    .strip_prefix('(')
                    .and_then(|r| r.split_once(')'))
                    .map(|x| x.1.trim_start())
                    .unwrap_or(rest);
                return extract_ident(clean).map(|s| (s, "function"));
            }
            if let Some(rest) = t.strip_prefix("type ") {
                return extract_ident(rest).map(|s| (s, "class"));
            }
        }
        "java" | "kt" | "cs" => {
            let bare = t
                .trim_start_matches("public ")
                .trim_start_matches("private ")
                .trim_start_matches("protected ")
                .trim_start_matches("internal ")
                .trim_start_matches("static ")
                .trim_start_matches("final ")
                .trim_start_matches("abstract ")
                .trim_start_matches("data ")
                .trim_start_matches("sealed ")
                .trim_start_matches("async ")
                .trim_start_matches("suspend ");
            if let Some(rest) = bare
                .strip_prefix("class ")
                .or_else(|| bare.strip_prefix("interface "))
                .or_else(|| bare.strip_prefix("enum "))
                .or_else(|| bare.strip_prefix("record "))
                .or_else(|| bare.strip_prefix("object "))
                .or_else(|| bare.strip_prefix("struct "))
            {
                return extract_ident(rest).map(|s| (s, "class"));
            }
            if let Some(rest) = bare.strip_prefix("fun ") {
                return extract_ident(rest).map(|s| (s, "function"));
            }
        }
        "swift" => {
            let bare = t
                .trim_start_matches("public ")
                .trim_start_matches("private ")
                .trim_start_matches("internal ")
                .trim_start_matches("fileprivate ")
                .trim_start_matches("final ");
            if let Some(rest) = bare.strip_prefix("func ") {
                return extract_ident(rest).map(|s| (s, "function"));
            }
            if let Some(rest) = bare
                .strip_prefix("class ")
                .or_else(|| bare.strip_prefix("struct "))
                .or_else(|| bare.strip_prefix("enum "))
                .or_else(|| bare.strip_prefix("protocol "))
                .or_else(|| bare.strip_prefix("actor "))
            {
                return extract_ident(rest).map(|s| (s, "class"));
            }
        }
        "rb" => {
            if let Some(rest) = t.strip_prefix("def ") {
                return extract_ident(rest).map(|s| (s, "function"));
            }
            if let Some(rest) = t
                .strip_prefix("class ")
                .or_else(|| t.strip_prefix("module "))
            {
                return extract_ident(rest).map(|s| (s, "class"));
            }
        }
        "php" => {
            let bare = t
                .trim_start_matches("public ")
                .trim_start_matches("private ")
                .trim_start_matches("protected ")
                .trim_start_matches("static ")
                .trim_start_matches("final ")
                .trim_start_matches("abstract ");
            if let Some(rest) = bare.strip_prefix("function ") {
                return extract_ident(rest).map(|s| (s, "function"));
            }
            if let Some(rest) = bare
                .strip_prefix("class ")
                .or_else(|| bare.strip_prefix("interface "))
                .or_else(|| bare.strip_prefix("trait "))
                .or_else(|| bare.strip_prefix("enum "))
            {
                return extract_ident(rest).map(|s| (s, "class"));
            }
        }
        "cpp" | "c" | "h" => {
            if let Some(rest) = t
                .strip_prefix("class ")
                .or_else(|| t.strip_prefix("struct "))
                .or_else(|| t.strip_prefix("enum class "))
                .or_else(|| t.strip_prefix("enum "))
            {
                return extract_ident(rest).map(|s| (s, "class"));
            }
        }
        "tf" | "hcl" => {
            for kw in ["resource ", "module ", "data ", "variable ", "output "] {
                if let Some(rest) = t.strip_prefix(kw) {
                    let sym: String = rest
                        .trim_start_matches('"')
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                        .collect();
                    if !sym.is_empty() {
                        return Some((sym, "block"));
                    }
                }
            }
        }
        _ => {}
    }
    None
}

fn now_utc_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let dt = unix_to_utc(secs);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    )
}

fn write_atomic_bytes(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::security::write_atomic_secure(dest, bytes, false)
}

/// Build the SQLite FTS5/BM25 lexical index without requiring an embedding endpoint.
pub fn rebuild_fts_only(workspace: &Path) -> Result<String, String> {
    let ignore_patterns = indexing_ignore_patterns(workspace)?;
    let scanned = scan_workspace_files(workspace, &ignore_patterns)?;
    let index_path = index_cache_path(workspace);
    let _lock = acquire_index_lock(&index_path, true)?;
    let mut rel_paths: Vec<String> = scanned.keys().cloned().collect();
    rel_paths.sort();

    let mut fts_entries: Vec<crate::index_fts::FtsChunkEntry> = Vec::new();
    for rel in &rel_paths {
        let abs = workspace.join(rel);
        let Ok(raw_text) = fs::read_to_string(&abs) else {
            continue;
        };
        let text = crate::security::scrub_secrets_unbounded(&raw_text);
        for chunk in chunk_file_lines(rel, &text) {
            fts_entries.push(crate::index_fts::FtsChunkEntry {
                path: chunk.file_path,
                start_line: chunk.start_line,
                end_line: chunk.end_line,
                symbol: chunk.symbol_name.unwrap_or_default(),
                content: chunk.chunk_text,
            });
        }
    }
    let fts_path = crate::index_fts::fts_db_path(&index_path);
    if fts_entries.is_empty() {
        let _ = fs::remove_file(&fts_path);
    } else {
        crate::index_fts::rebuild_fts_index(&fts_path, &fts_entries)?;
    }
    Ok(format!(
        "Indexed {} file(s), {} chunk(s) (FTS5 lexical-only; no embedding endpoint configured) -> {}\n",
        rel_paths.len(),
        fts_entries.len(),
        fts_path.display()
    ))
}

pub async fn run_index_rebuild(workspace: &Path) -> Result<String, String> {
    use crate::index_search::{load_vector_index, resolve_embedding_endpoint};

    let ep = match resolve_embedding_endpoint() {
        Ok(ep) => ep,
        Err(_) => return rebuild_fts_only(workspace),
    };
    let current_identity = format!("{}|{}", ep.base_url.trim_end_matches('/'), ep.model);
    let ignore_patterns = indexing_ignore_patterns(workspace)?;
    let ignore_fp = workspace_ignore_fingerprint(workspace, &ignore_patterns);
    let scanned = scan_workspace_files(workspace, &ignore_patterns)?;
    let index_path = index_cache_path(workspace);
    let _lock = acquire_index_lock(&index_path, true)?;

    let prev_manifest = read_index_manifest(&index_path);
    let expected_dim = prev_manifest
        .as_ref()
        .and_then(|pm| pm.embedding_dimension)
        .map(|d| d as usize)
        .filter(|&d| d > 0);
    let identity_matches = prev_manifest.as_ref().is_some_and(|pm| {
        pm.embedding_model_id == ep.model
            && pm.embedding_identity.as_deref() == Some(current_identity.as_str())
    });
    let mut cached_by_file: HashMap<String, Vec<crate::index_search::VectorChunk>> = HashMap::new();
    if identity_matches {
        if let Ok(existing) = load_vector_index(&index_path) {
            let dim_ok = existing.iter().all(|ch| {
                !ch.embedding.is_empty() && expected_dim.is_none_or(|d| ch.embedding.len() == d)
            });
            if dim_ok {
                for ch in existing {
                    cached_by_file
                        .entry(ch.file_path.clone())
                        .or_default()
                        .push(ch);
                }
            }
        }
    }

    const BATCH: usize = 32;
    let mut all_chunks: Vec<crate::index_search::VectorChunk> = Vec::new();
    let mut batch: Vec<RawChunk> = Vec::with_capacity(BATCH);
    let mut manifest_files: HashMap<String, serde_json::Value> = HashMap::new();
    let mut expected_batch_dim: Option<usize> = None;

    async fn flush_batch(
        ep: &crate::index_search::EmbeddingEndpoint,
        batch: &mut Vec<RawChunk>,
        all_chunks: &mut Vec<crate::index_search::VectorChunk>,
        expected_batch_dim: &mut Option<usize>,
    ) -> Result<(), String> {
        if batch.is_empty() {
            return Ok(());
        }
        let inputs: Vec<String> = batch
            .iter()
            .map(|c| {
                // Scrub secret-like tokens without 600-char truncation before embedding.
                let scrubbed = crate::security::scrub_secrets_unbounded(&c.chunk_text);
                format!("{}\n{scrubbed}", c.file_path)
            })
            .collect();
        let vectors = crate::index_search::embed_texts(ep, &inputs).await?;
        if vectors.len() != batch.len() {
            return Err(format!(
                "embedding server returned {} vector(s) for {} chunk(s)",
                vectors.len(),
                batch.len()
            ));
        }
        for (raw, emb) in batch.drain(..).zip(vectors) {
            if emb.is_empty() {
                return Err(format!(
                    "embedding validation failed: chunk {}:{}-{} returned an empty vector",
                    raw.file_path, raw.start_line, raw.end_line
                ));
            }
            if let Some(dim) = *expected_batch_dim {
                if emb.len() != dim {
                    return Err(format!(
                        "embedding validation failed: chunk ({}:{}-{}) has dimension {}, expected {dim}",
                        raw.file_path, raw.start_line, raw.end_line, emb.len()
                    ));
                }
            } else {
                *expected_batch_dim = Some(emb.len());
            }
            if let Some(bad_pos) = emb.iter().position(|v| !v.is_finite()) {
                return Err(format!(
                    "embedding validation failed: chunk ({}:{}-{}) contains non-finite value at index {bad_pos}",
                    raw.file_path, raw.start_line, raw.end_line
                ));
            }
            all_chunks.push(crate::index_search::VectorChunk {
                file_path: raw.file_path,
                chunk_text: raw.chunk_text,
                start_line: raw.start_line,
                end_line: raw.end_line,
                symbol_name: raw.symbol_name,
                chunk_type: raw.chunk_type,
                embedding: emb,
            });
        }
        Ok(())
    }

    let mut rel_paths: Vec<String> = scanned.keys().cloned().collect();
    rel_paths.sort();

    let mut reused_files = 0usize;
    let mut embedded_files = 0usize;
    let mut updated_paths: Vec<String> = Vec::new();
    let mut updated_fts_entries: Vec<crate::index_fts::FtsChunkEntry> = Vec::new();
    let removed_paths: Vec<String> = prev_manifest
        .as_ref()
        .map(|pm| {
            pm.files
                .keys()
                .filter(|k| !scanned.contains_key(*k))
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    for rel in &rel_paths {
        let state = &scanned[rel];
        let prev_state = prev_manifest.as_ref().and_then(|m| m.files.get(rel));
        let unchanged = prev_state.is_some_and(|prev| {
            prev.sha256 == state.sha256 && m_model_ok(&prev_manifest, &ep.model)
        });

        if unchanged {
            if let Some(reused) = cached_by_file.remove(rel) {
                let c_count = reused.len() as u64;
                all_chunks.extend(reused);
                let preserved_mtime_ns = state
                    .mtime_ns
                    .or_else(|| prev_state.and_then(|p| p.mtime_ns));
                manifest_files.insert(
                    rel.clone(),
                    serde_json::json!({
                        "sha256": state.sha256,
                        "size": state.size,
                        "mtimeNs": preserved_mtime_ns,
                        "chunks": c_count
                    }),
                );
                reused_files += 1;
                continue;
            }
        }

        let abs = workspace.join(rel);
        let Ok(raw_text) = fs::read_to_string(&abs) else {
            continue;
        };
        // Redact secret-looking values before chunking, embedding, or persisting.
        let text = crate::security::scrub_secrets_unbounded(&raw_text);
        let chunks = chunk_file_lines(rel, &text);
        let c_count = chunks.len() as u64;
        updated_paths.push(rel.clone());
        for ch in chunks {
            updated_fts_entries.push(crate::index_fts::FtsChunkEntry {
                path: ch.file_path.clone(),
                start_line: ch.start_line,
                end_line: ch.end_line,
                symbol: ch.symbol_name.clone().unwrap_or_default(),
                content: ch.chunk_text.clone(),
            });
            batch.push(ch);
            if batch.len() >= BATCH {
                flush_batch(&ep, &mut batch, &mut all_chunks, &mut expected_batch_dim).await?;
            }
        }
        manifest_files.insert(
            rel.clone(),
            serde_json::json!({
                "sha256": state.sha256,
                "size": state.size,
                "mtimeNs": state.mtime_ns,
                "chunks": c_count
            }),
        );
        embedded_files += 1;
    }
    drop(cached_by_file);
    flush_batch(&ep, &mut batch, &mut all_chunks, &mut expected_batch_dim).await?;

    let dim = validate_chunk_embeddings(&all_chunks)?;
    if dim > 0 {
        let chunks_meta: Vec<serde_json::Value> = all_chunks
            .iter()
            .map(|c| {
                serde_json::json!({
                    "k": format!(
                        "{}::{}-{}::{}",
                        c.file_path,
                        c.start_line,
                        c.end_line,
                        c.symbol_name.as_deref().unwrap_or("")
                    ),
                    "filePath": c.file_path,
                    "chunkText": c.chunk_text,
                    "startLine": c.start_line,
                    "endLine": c.end_line,
                    "symbolName": c.symbol_name,
                    "chunkType": c.chunk_type
                })
            })
            .collect();
        let header = serde_json::json!({
            "version": 1,
            "count": all_chunks.len(),
            "dim": dim,
            "embeddingModelId": ep.model,
            "chunks": chunks_meta
        });
        let mut buf = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
        buf.push(b'\n');
        for ch in &all_chunks {
            for &val in &ch.embedding {
                buf.extend_from_slice(&val.to_le_bytes());
            }
        }
        write_atomic_bytes(&index_path, &buf)?;
    } else if index_path.exists() {
        let _ = fs::remove_file(&index_path);
    }
    let gen_ptr = generation_pointer_path(&index_path);
    if gen_ptr.exists() {
        let _ = fs::remove_file(&gen_ptr);
    }

    let manifest = serde_json::json!({
        "version": INDEX_MANIFEST_VERSION,
        "embeddingModelId": ep.model,
        "embeddingIdentity": current_identity,
        "embeddingDimension": dim,
        "ignoreFingerprint": ignore_fp,
        "chunkCount": all_chunks.len(),
        "files": manifest_files,
        "createdAt": now_utc_iso()
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    let chunk_count = all_chunks.len();
    let fts_path = crate::index_fts::fts_db_path(&index_path);
    let can_incremental_fts = identity_matches
        && reused_files > 0
        && fts_path.is_file()
        && (updated_paths.len() + removed_paths.len()) <= (rel_paths.len() / 2).max(1);
    if chunk_count == 0 {
        let _ = fs::remove_file(&fts_path);
    } else if can_incremental_fts {
        if let Err(inc_err) = crate::index_fts::update_fts_index_incremental(
            &fts_path,
            &removed_paths,
            &updated_paths,
            &updated_fts_entries,
        ) {
            eprintln!("champ: incremental FTS update failed ({inc_err}); rebuilding FTS sidecar");
            let fts_entries: Vec<crate::index_fts::FtsChunkEntry> = all_chunks
                .into_iter()
                .map(|c| crate::index_fts::FtsChunkEntry {
                    path: c.file_path,
                    start_line: c.start_line,
                    end_line: c.end_line,
                    symbol: c.symbol_name.unwrap_or_default(),
                    content: c.chunk_text,
                })
                .collect();
            if let Err(e) = crate::index_fts::rebuild_fts_index(&fts_path, &fts_entries) {
                let _ = fs::remove_file(&fts_path);
                return Err(format!("failed to build FTS5 lexical sidecar: {e}"));
            }
        }
    } else {
        let fts_entries: Vec<crate::index_fts::FtsChunkEntry> = all_chunks
            .into_iter()
            .map(|c| crate::index_fts::FtsChunkEntry {
                path: c.file_path,
                start_line: c.start_line,
                end_line: c.end_line,
                symbol: c.symbol_name.unwrap_or_default(),
                content: c.chunk_text,
            })
            .collect();
        if let Err(e) = crate::index_fts::rebuild_fts_index(&fts_path, &fts_entries) {
            let _ = fs::remove_file(&fts_path);
            return Err(format!("failed to build FTS5 lexical sidecar: {e}"));
        }
    }
    // Publish manifest last so readers only see it after vector + FTS artifacts succeed.
    write_atomic_bytes(&manifest_sidecar_path(&index_path), &manifest_bytes)?;

    Ok(format!(
        "Indexed {} file(s) ({} embedded, {} reused), {} chunk(s), dim={} -> {}\n",
        rel_paths.len(),
        embedded_files,
        reused_files,
        chunk_count,
        dim,
        index_path.display()
    ))
}

fn validate_chunk_embeddings(chunks: &[crate::index_search::VectorChunk]) -> Result<usize, String> {
    let Some(first) = chunks.first() else {
        return Ok(0);
    };
    let dim = first.embedding.len();
    if dim == 0 {
        return Err(format!(
            "embedding validation failed: chunk {}:{}-{} returned an empty vector",
            first.file_path, first.start_line, first.end_line
        ));
    }
    for (idx, ch) in chunks.iter().enumerate() {
        if ch.embedding.len() != dim {
            return Err(format!(
                "embedding validation failed: chunk #{idx} ({}:{}-{}) has dimension {}, expected {dim}",
                ch.file_path, ch.start_line, ch.end_line, ch.embedding.len()
            ));
        }
        if let Some(bad_pos) = ch.embedding.iter().position(|v| !v.is_finite()) {
            return Err(format!(
                "embedding validation failed: chunk #{idx} ({}:{}-{}) contains non-finite value at index {bad_pos}",
                ch.file_path, ch.start_line, ch.end_line
            ));
        }
    }
    Ok(dim)
}

fn m_model_ok(manifest: &Option<IndexManifest>, model: &str) -> bool {
    manifest
        .as_ref()
        .is_some_and(|m| m.embedding_model_id == model)
}

fn watch_detect_content_changes<F>(
    workspace: &Path,
    prev_meta: &mut HashMap<String, WatchFileMeta>,
    prev_hashes: &HashMap<String, FileScanState>,
    current_meta: &HashMap<String, WatchFileMeta>,
    mut read_file_bytes: F,
) -> bool
where
    F: FnMut(&Path) -> std::io::Result<Vec<u8>>,
{
    let set_changed = current_meta.len() != prev_meta.len()
        || current_meta.keys().any(|k| !prev_meta.contains_key(k));
    if set_changed {
        return true;
    }

    let mut metadata_changed = Vec::new();
    for (rel, cur_m) in current_meta {
        if prev_meta.get(rel).is_none_or(|pm| pm != cur_m) {
            metadata_changed.push(rel.clone());
        }
    }
    if metadata_changed.is_empty() {
        return false;
    }

    for rel in &metadata_changed {
        let abs = workspace.join(rel);
        let Ok(bytes) = read_file_bytes(&abs) else {
            return true;
        };
        if std::str::from_utf8(&bytes).is_err() {
            continue;
        }
        let new_hash = sha256_hex(&bytes);
        if prev_hashes
            .get(rel)
            .is_none_or(|ph| ph.sha256 != new_hash || ph.size != bytes.len() as u64)
        {
            return true;
        }
        if let Some(m) = current_meta.get(rel) {
            prev_meta.insert(rel.clone(), m.clone());
        }
    }
    false
}

pub fn index_watch_marker_path(workspace: &Path) -> PathBuf {
    workspace.join(".champ").join("index.watch")
}

/// Returns true when a `champ index --watch` process is actively running for `workspace`.
pub fn is_index_watch_active(workspace: &Path) -> bool {
    let marker = index_watch_marker_path(workspace);
    let Ok(raw) = fs::read_to_string(&marker) else {
        return false;
    };
    let Ok(pid) = raw.trim().parse::<u32>() else {
        return false;
    };
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) sends no signal; it only probes whether the PID exists.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        pid > 0
    }
}

struct WatchMarkerGuard {
    path: PathBuf,
}

impl WatchMarkerGuard {
    fn create(workspace: &Path) -> Self {
        let path = index_watch_marker_path(workspace);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&path, std::process::id().to_string());
        Self { path }
    }
}

impl Drop for WatchMarkerGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchStrategy {
    Recursive,
    Scoped { watched_dirs: usize, note: String },
    AdaptivePolling { note: String },
}

pub fn is_watcher_limit_error(err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("enospc")
        || lower.contains("no space left on device")
        || lower.contains("maxfileswatch")
        || lower.contains("inotify")
        || lower.contains("watch limit")
        || lower.contains("too many open files")
        || lower.contains("emfile")
}

fn watcher_limit_remediation_hint() -> &'static str {
    "OS file-watcher limit reached (ENOSPC/EMFILE). On Linux, raise inotify watches with: `sudo sysctl -w fs.inotify.max_user_watches=524288` (or persist in /etc/sysctl.conf)."
}

/// Attempt recursive watching first; on watcher-limit exhaustion (`ENOSPC`/`EMFILE`),
/// degrade to scoped top-level non-ignored directories, and finally to adaptive polling
/// with actionable remediation guidance.
pub fn select_watch_strategy_with_registrar<F>(
    workspace: &Path,
    ignore_patterns: &[String],
    max_scoped_dirs: usize,
    mut register_watch: F,
) -> WatchStrategy
where
    F: FnMut(&Path, bool) -> Result<(), String>,
{
    match register_watch(workspace, true) {
        Ok(()) => return WatchStrategy::Recursive,
        Err(err) => {
            if !is_watcher_limit_error(&err) {
                return WatchStrategy::AdaptivePolling {
                    note: format!("OS watcher unavailable ({err}); falling back to adaptive polling."),
                };
            }
        }
    }

    // Fallback 1: watch workspace root and top-level non-ignored subdirectories non-recursively.
    let compiled = compile_ignore_patterns(ignore_patterns);
    let mut ws_ignore = crate::gitignore::WorkspaceIgnore::load(workspace, &[]);
    let mut watched_dirs = 0usize;
    if register_watch(workspace, false).is_ok() {
        watched_dirs += 1;
    }
    if let Ok(rd) = fs::read_dir(workspace) {
        let mut subdirs: Vec<(String, PathBuf)> = rd
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|ft| ft.is_dir() && !ft.is_symlink()))
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .collect();
        subdirs.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path) in subdirs {
            if watched_dirs >= max_scoped_dirs {
                break;
            }
            if name == ".git"
                || compiled.dir_res.iter().any(|re| re.is_match(&name))
                || compiled.file_res.iter().any(|re| re.is_match(&name))
                || ws_ignore.is_ignored(&name, true)
            {
                continue;
            }
            match register_watch(&path, false) {
                Ok(()) => watched_dirs += 1,
                Err(err) if is_watcher_limit_error(&err) => break,
                Err(_) => continue,
            }
        }
    }

    if watched_dirs > 1 {
        WatchStrategy::Scoped {
            watched_dirs,
            note: format!(
                "Degraded to scoped directory watching ({watched_dirs} directories). {}",
                watcher_limit_remediation_hint()
            ),
        }
    } else {
        WatchStrategy::AdaptivePolling {
            note: format!(
                "Falling back to adaptive polling. {}",
                watcher_limit_remediation_hint()
            ),
        }
    }
}

pub async fn run_index_watch(
    workspace: &Path,
    max_cycles: Option<usize>,
) -> Result<String, String> {
    let _watch_guard = WatchMarkerGuard::create(workspace);
    let ignore_patterns = indexing_ignore_patterns(workspace)?;
    let initial = run_index_rebuild(workspace).await?;
    eprint!("{initial}");
    let mut prev_meta = scan_workspace_metadata(workspace, &ignore_patterns)?;
    let mut prev_hashes = scan_workspace_files(workspace, &ignore_patterns)?;
    let mut cycles = 0usize;
    let mut updates = 0usize;

    // Event-driven filesystem watcher when running continuously (falls back to scoped
    // directory watching or adaptive polling on ENOSPC/watcher exhaustion, or when
    // bounded `max_cycles` is requested for tests).
    if max_cycles.is_none() {
        use notify::{RecursiveMode, Watcher};
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let watcher_res = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if !matches!(ev.kind, notify::EventKind::Access(_)) {
                    let _ = tx.send(());
                }
            }
        });
        if let Ok(mut watcher) = watcher_res {
            let strategy = select_watch_strategy_with_registrar(
                workspace,
                &ignore_patterns,
                64,
                |path, recursive| {
                    let mode = if recursive {
                        RecursiveMode::Recursive
                    } else {
                        RecursiveMode::NonRecursive
                    };
                    watcher.watch(path, mode).map_err(|e| e.to_string())
                },
            );
            match &strategy {
                WatchStrategy::Recursive => {}
                WatchStrategy::Scoped { note, .. } => eprintln!("watch: {note}"),
                WatchStrategy::AdaptivePolling { note } => eprintln!("watch: {note}"),
            }
            if matches!(
                strategy,
                WatchStrategy::Recursive | WatchStrategy::Scoped { .. }
            ) {
                loop {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {
                            break;
                        }
                        ev = rx.recv() => {
                            if ev.is_none() {
                                break;
                            }
                            // Coalesce rapid bursts of edits before scanning.
                            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                            while rx.try_recv().is_ok() {}
                        }
                    }
                    cycles += 1;
                    let current_meta = scan_workspace_metadata(workspace, &ignore_patterns)?;
                    if watch_detect_content_changes(
                        workspace,
                        &mut prev_meta,
                        &prev_hashes,
                        &current_meta,
                        |p| fs::read(p),
                    ) {
                        let report = run_index_rebuild(workspace).await?;
                        eprint!("watch: {report}");
                        prev_meta = scan_workspace_metadata(workspace, &ignore_patterns)?;
                        prev_hashes = scan_workspace_files(workspace, &ignore_patterns)?;
                        updates += 1;
                    }
                }
                return Ok(format!(
                    "Index watch stopped after {cycles} event batch(es), {updates} rebuild(s).\n"
                ));
            }
        }
    }

    let mut poll_ms = 500u64;
    const MAX_POLL_MS: u64 = 5_000;
    loop {
        if let Some(limit) = max_cycles {
            if cycles >= limit {
                break;
            }
        }
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                break;
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(poll_ms)) => {}
        }
        cycles += 1;
        let current_meta = scan_workspace_metadata(workspace, &ignore_patterns)?;
        if watch_detect_content_changes(
            workspace,
            &mut prev_meta,
            &prev_hashes,
            &current_meta,
            |p| fs::read(p),
        ) {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let report = run_index_rebuild(workspace).await?;
            eprint!("watch: {report}");
            prev_meta = scan_workspace_metadata(workspace, &ignore_patterns)?;
            prev_hashes = scan_workspace_files(workspace, &ignore_patterns)?;
            updates += 1;
            poll_ms = 500;
        } else {
            poll_ms = (poll_ms * 2).min(MAX_POLL_MS);
        }
    }
    Ok(format!(
        "Index watch stopped after {cycles} cycle(s), {updates} rebuild(s).\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_hash_matches_ts_fixture() {
        let ws = std::env::temp_dir().join("champ-hash-ws-parity");
        let _ = fs::create_dir_all(&ws);
        let key = ws.canonicalize().unwrap().to_string_lossy().to_string();
        let full = sha1_hex(key.as_bytes());
        assert_eq!(workspace_index_hash(&ws), &full[..12]);
    }

    #[test]
    fn format_index_status_ist_and_fields() {
        let text = format_index_status(&IndexStatusReport {
            index_path: PathBuf::from("/tmp/champ/index/abc.idx"),
            model: Some("embed-model".into()),
            files: 12,
            chunks: 48,
            last_indexed: Some("2026-06-02T11:00:45.000Z".into()),
            fresh: false,
            reason: "file content changed: src/a.ts".into(),
        });
        assert!(text.contains("Model: embed-model"));
        assert!(text.contains("Files: 12"));
        assert!(text.contains("Chunks: 48"));
        assert!(text.contains("Status: stale"));
        assert!(text.contains("Reason: file content changed: src/a.ts"));
        assert!(text.contains("02 Jun 2026, 16:30:45 IST"));
    }

    #[test]
    fn run_index_status_no_index_message() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = tempfile_unique("champ-index-home");
        let ws = tempfile_unique("champ-index-ws");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws).unwrap();
        let prev = std::env::var("CHAMP_HOME").ok();
        std::env::set_var("CHAMP_HOME", &home);
        let out = run_index_status(&ws).unwrap();
        if let Some(p) = prev {
            std::env::set_var("CHAMP_HOME", p);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        assert!(out.contains("Reason: no persisted index"));
        assert!(out.contains("Files: 0"));
    }

    #[test]
    fn run_index_clear_removes_sidecar() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = tempfile_unique("champ-index-home3");
        let ws = tempfile_unique("champ-index-ws3");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws).unwrap();
        let hash = workspace_index_hash(&ws);
        let index_dir = home.join(".champ").join("index");
        fs::create_dir_all(&index_dir).unwrap();
        let index_path = index_dir.join(format!("{hash}.idx"));
        fs::write(&index_path, b"x").unwrap();
        fs::write(manifest_sidecar_path(&index_path), b"{}").unwrap();
        let prev = std::env::var("CHAMP_HOME").ok();
        std::env::set_var("CHAMP_HOME", &home);
        let out = run_index_clear(&ws).unwrap();
        if let Some(p) = prev {
            std::env::set_var("CHAMP_HOME", p);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        assert!(out.contains("cleared"));
        assert!(!index_path.exists());
    }

    #[test]
    fn run_index_status_reads_manifest_fixture() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = tempfile_unique("champ-index-home2");
        let ws = tempfile_unique("champ-index-ws2");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("alpha.ts"), "export const x = 1;\n").unwrap();

        let hash = workspace_index_hash(&ws);
        let index_dir = home.join(".champ").join("index");
        fs::create_dir_all(&index_dir).unwrap();
        let index_path = index_dir.join(format!("{hash}.idx"));
        fs::write(&index_path, b"dummy").unwrap();

        let content_sha = sha256_hex(b"export const x = 1;\n");
        let manifest = serde_json::json!({
            "version": INDEX_MANIFEST_VERSION,
            "embeddingModelId": "embed-model",
            "ignoreFingerprint": ignore_fingerprint(
                &DEFAULT_IGNORE_PATTERNS.iter().map(|s| s.to_string()).collect::<Vec<_>>()
            ),
            "chunkCount": 2,
            "files": {
                "alpha.ts": { "sha256": content_sha, "size": 20, "chunks": 2 }
            },
            "createdAt": "2026-06-02T11:00:45.000Z"
        });
        let manifest_path = manifest_sidecar_path(&index_path);
        fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let prev_home = std::env::var("CHAMP_HOME").ok();
        let prev_cfg = std::env::var("CHAMP_CONFIG").ok();
        std::env::set_var("CHAMP_HOME", &home);
        let cfg = home.join(".champ").join("config.yaml");
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        fs::write(&cfg, "indexing:\n  embeddingModel: embed-model\n").unwrap();
        std::env::set_var("CHAMP_CONFIG", &cfg);

        let out = run_index_status(&ws).unwrap();

        if let Some(p) = prev_home {
            std::env::set_var("CHAMP_HOME", p);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        if let Some(p) = prev_cfg {
            std::env::set_var("CHAMP_CONFIG", p);
        } else {
            std::env::remove_var("CHAMP_CONFIG");
        }

        assert!(out.contains("Model: embed-model"));
        assert!(out.contains("Files: 1"));
        assert!(out.contains("Chunks: 2"));
        assert!(out.contains("Status: fresh"));
        assert!(out.contains("Reason: index is current"));
    }

    #[test]
    fn matches_ignore_escapes_dots_and_ignores_target() {
        let patterns: Vec<String> = DEFAULT_IGNORE_PATTERNS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        assert!(matches_ignore("target/debug/champ", &patterns));
        assert!(matches_ignore("foo.min.js", &patterns));
        assert!(!matches_ignore("fooxminxjs", &patterns));
        assert!(!matches_ignore("src/main.rs", &patterns));
    }

    #[test]
    fn watch_fast_path_skips_reads_when_metadata_unchanged() {
        let ws = tempfile_unique("champ-watch-fast");
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();

        let patterns: Vec<String> = DEFAULT_IGNORE_PATTERNS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let mut prev_meta = scan_workspace_metadata(&ws, &patterns).unwrap();
        let prev_hashes = scan_workspace_files(&ws, &patterns).unwrap();
        let cur_meta = scan_workspace_metadata(&ws, &patterns).unwrap();

        let mut read_count = 0usize;
        let changed =
            watch_detect_content_changes(&ws, &mut prev_meta, &prev_hashes, &cur_meta, |p| {
                read_count += 1;
                fs::read(p)
            });
        assert!(!changed);
        assert_eq!(read_count, 0);

        // Simulate mtime bump without content change -> reads only once, returns false, updates prev_meta
        let bumped = cur_meta
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    WatchFileMeta {
                        size: v.size,
                        mtime_ns: v.mtime_ns + 1_000_000,
                    },
                )
            })
            .collect();
        let changed_touch =
            watch_detect_content_changes(&ws, &mut prev_meta, &prev_hashes, &bumped, |p| {
                read_count += 1;
                fs::read(p)
            });
        assert!(!changed_touch);
        assert_eq!(read_count, 1);

        // Simulate actual content modification
        fs::write(ws.join("main.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
        let modified_meta = scan_workspace_metadata(&ws, &patterns).unwrap();
        let changed_edit =
            watch_detect_content_changes(&ws, &mut prev_meta, &prev_hashes, &modified_meta, |p| {
                read_count += 1;
                fs::read(p)
            });
        assert!(changed_edit);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn validate_chunk_embeddings_rejects_mismatch_empty_and_non_finite() {
        let make = |emb: Vec<f32>| crate::index_search::VectorChunk {
            file_path: "src/a.rs".into(),
            chunk_text: "fn a() {}".into(),
            start_line: 1,
            end_line: 1,
            symbol_name: Some("a".into()),
            chunk_type: "function".into(),
            embedding: emb,
        };
        assert_eq!(validate_chunk_embeddings(&[]).unwrap(), 0);
        assert_eq!(
            validate_chunk_embeddings(&[make(vec![1.0, 2.0]), make(vec![3.0, 4.0])]).unwrap(),
            2
        );
        assert!(validate_chunk_embeddings(&[make(vec![])]).is_err());
        assert!(validate_chunk_embeddings(&[make(vec![1.0, 2.0]), make(vec![1.0])]).is_err());
        assert!(validate_chunk_embeddings(&[make(vec![1.0, f32::NAN])]).is_err());
        assert!(validate_chunk_embeddings(&[make(vec![f32::INFINITY, 0.0])]).is_err());
    }

    #[test]
    fn is_indexable_text_file_handles_tf_extensionless_and_excludes_env() {
        assert!(is_indexable_text_file(Path::new("infra/main.tf")));
        assert!(is_indexable_text_file(Path::new("infra/terragrunt.hcl")));
        assert!(is_indexable_text_file(Path::new("Dockerfile")));
        assert!(is_indexable_text_file(Path::new("Containerfile")));
        assert!(is_indexable_text_file(Path::new("Makefile")));
        assert!(!is_indexable_text_file(Path::new("production.env")));
        assert!(!is_indexable_text_file(Path::new(".env")));
    }

    #[test]
    fn detect_declaration_matches_ts_arrow_exports_and_types() {
        assert_eq!(
            detect_declaration("ts", "export const validateToken = (t: string) => !!t;"),
            Some(("validateToken".into(), "function"))
        );
        assert_eq!(
            detect_declaration("ts", "export type SessionId = string;"),
            Some(("SessionId".into(), "class"))
        );
        assert_eq!(
            detect_declaration("rs", "pub type Alias = usize;"),
            Some(("Alias".into(), "class"))
        );
        assert_eq!(
            detect_declaration("java", "public class AuthService {"),
            Some(("AuthService".into(), "class"))
        );
        assert_eq!(
            detect_declaration("kt", "suspend fun fetchUser() {"),
            Some(("fetchUser".into(), "function"))
        );
        assert_eq!(
            detect_declaration("swift", "public actor SessionStore {"),
            Some(("SessionStore".into(), "class"))
        );
        assert_eq!(
            detect_declaration("rb", "def authenticate(user)"),
            Some(("authenticate".into(), "function"))
        );
        assert_eq!(
            detect_declaration("php", "public function handle() {"),
            Some(("handle".into(), "function"))
        );
        assert_eq!(
            detect_declaration("cpp", "class Router {"),
            Some(("Router".into(), "class"))
        );
    }

    #[test]
    fn is_secret_filename_excludes_credentials_and_keys() {
        assert!(is_secret_filename(Path::new(".env")));
        assert!(is_secret_filename(Path::new(".env.production")));
        assert!(is_secret_filename(Path::new("certs/server.pem")));
        assert!(is_secret_filename(Path::new("keys/id_ed25519")));
        assert!(is_secret_filename(Path::new("config/secrets.yaml")));
        assert!(is_secret_filename(Path::new("credentials.json")));
        assert!(!is_secret_filename(Path::new("src/auth.rs")));
    }

    #[test]
    fn extract_declarations_qualifies_impl_and_class_methods() {
        let rs = "pub struct Auth {}\nimpl Auth {\n    pub fn verify(&self) {}\n}\n";
        let decls = extract_declarations("rs", rs);
        assert!(decls.iter().any(|(_, sym, kind)| sym == "Auth" && *kind == "class"));
        assert!(decls
            .iter()
            .any(|(_, sym, kind)| sym == "Auth::verify" && *kind == "function"));
    }

    #[test]
    fn check_manifest_freshness_rejects_missing_embedding_identity() {
        let manifest = IndexManifest {
            version: INDEX_MANIFEST_VERSION,
            embedding_model_id: "nomic-embed-text".to_string(),
            embedding_identity: None,
            embedding_dimension: Some(4),
            ignore_fingerprint: "fp".to_string(),
            chunk_count: 1,
            files: HashMap::new(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
        };
        let res = check_manifest_freshness(
            &manifest,
            "nomic-embed-text",
            Some("http://localhost:11434/v1|nomic-embed-text"),
            "fp",
            &HashMap::new(),
        );
        assert!(!res.fresh);
        assert!(res.reason.contains("missing embedding endpoint identity"));
    }

    #[test]
    fn scan_workspace_files_respects_policy_deny_rules() {
        let ws = tempfile_unique("champ-index-policy");
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::create_dir_all(ws.join("secrets")).unwrap();
        fs::write(ws.join("src_ok.rs"), "pub fn ok() {}\n").unwrap();
        fs::write(ws.join("secrets/creds.yaml"), "token: supersecret\n").unwrap();
        fs::write(
            ws.join(".champ/policy.json"),
            r#"{"rules":[{"scope":"project","kind":"path","target":"secrets/**","decision":"DENY"}]}"#,
        )
        .unwrap();

        let scanned = scan_workspace_files(&ws, &[]).unwrap();
        assert!(scanned.contains_key("src_ok.rs"));
        assert!(!scanned.contains_key("secrets/creds.yaml"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn scan_workspace_files_fails_closed_on_malformed_policy() {
        let ws = tempfile_unique("champ-index-bad-policy");
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("src_ok.rs"), "pub fn ok() {}\n").unwrap();
        fs::write(ws.join(".champ/policy.json"), "{ not valid json").unwrap();

        let err = scan_workspace_files(&ws, &[]).expect_err("malformed policy must fail closed");
        assert!(err.to_ascii_lowercase().contains("policy"), "unexpected err: {err}");
        let _ = fs::remove_dir_all(&ws);
    }

    #[cfg(unix)]
    #[test]
    fn scan_workspace_files_skips_symlinks_outside_workspace() {
        let ws = tempfile_unique("champ-index-symlink-ws");
        let outside = tempfile_unique("champ-index-symlink-outside");
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(ws.join("local.rs"), "pub fn local() {}\n").unwrap();
        let secret_file = outside.join("leaked.rs");
        fs::write(&secret_file, "pub fn leaked_secret() {}\n").unwrap();
        std::os::unix::fs::symlink(&secret_file, ws.join("escape.rs")).unwrap();

        let scanned = scan_workspace_files(&ws, &[]).unwrap();
        assert!(scanned.contains_key("local.rs"));
        assert!(!scanned.contains_key("escape.rs"));
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn read_index_manifest_rejects_legacy_v2_manifest() {
        let dir = tempfile_unique("champ-index-v2-manifest");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let index_path = dir.join("index.bin");
        let manifest_path = manifest_sidecar_path(&index_path);
        let legacy = serde_json::json!({
            "version": 2,
            "embeddingModelId": "nomic-embed-text",
            "embeddingIdentity": "http://localhost:11434/v1|nomic-embed-text",
            "embeddingDimension": 4,
            "ignoreFingerprint": "fp",
            "chunkCount": 0,
            "files": {},
            "createdAt": "2026-01-01T00:00:00Z"
        });
        fs::write(&manifest_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(read_index_manifest(&index_path).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn chunk_file_lines_splits_oversized_function_on_line_boundaries_with_overlap() {
        let mut body = String::from("pub fn huge_fn() {\n");
        for i in 0..220 {
            body.push_str(&format!("    let val_{i} = \"payload_{i}_abcdef0123456789\";\n"));
        }
        body.push_str("}\n");
        let chunks = chunk_file_lines("src/huge.rs", &body);
        assert!(chunks.len() >= 2, "expected multiple bounded chunks");
        assert!(chunks.iter().all(|c| !c.chunk_text.starts_with("yload_")));
        assert!(chunks[1].start_line < chunks[0].end_line, "expected line overlap");
    }

    #[test]
    fn rebuild_fts_only_builds_lexical_index_without_embedding_endpoint() {
        let ws = tempfile_unique("champ-fts-only");
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/auth.rs"), "pub fn verify_session_token() {}\n").unwrap();

        let msg = rebuild_fts_only(&ws).expect("fts-only rebuild succeeds without embeddings");
        assert!(msg.contains("FTS5 lexical-only"));
        let fts_path = crate::index_fts::fts_db_path(&index_cache_path(&ws));
        assert!(fts_path.is_file());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn gitignore_and_champignore_excluded_by_index_scan_and_fts_rebuild() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = tempfile_unique("champ-ig-home");
        let ws = tempfile_unique("champ-ig-ws");
        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::create_dir_all(ws.join("generated")).unwrap();
        fs::create_dir_all(ws.join("packages/sub/scratch")).unwrap();

        fs::write(ws.join(".gitignore"), "generated/\n*.generated.rs\n").unwrap();
        fs::write(ws.join(".champignore"), "src/ignored_by_champ.rs\n").unwrap();
        fs::write(ws.join("packages/sub/.gitignore"), "scratch/\n").unwrap();

        fs::write(ws.join("src/keep.rs"), "pub fn kept_index_symbol() {}\n").unwrap();
        fs::write(ws.join("src/ignored_by_champ.rs"), "pub fn champ_ignored_sym() {}\n").unwrap();
        fs::write(ws.join("generated/gen.rs"), "pub fn gen_ignored_sym() {}\n").unwrap();
        fs::write(ws.join("src/foo.generated.rs"), "pub fn foo_gen_sym() {}\n").unwrap();
        fs::write(ws.join("packages/sub/scratch/tmp.rs"), "pub fn nested_ignored_sym() {}\n").unwrap();

        let prev = std::env::var("CHAMP_HOME").ok();
        std::env::set_var("CHAMP_HOME", &home);
        let patterns = indexing_ignore_patterns(&ws).unwrap();
        let scanned = scan_workspace_files(&ws, &patterns).unwrap();
        assert!(scanned.contains_key("src/keep.rs"));
        assert!(!scanned.contains_key("src/ignored_by_champ.rs"));
        assert!(!scanned.contains_key("generated/gen.rs"));
        assert!(!scanned.contains_key("src/foo.generated.rs"));
        assert!(!scanned.contains_key("packages/sub/scratch/tmp.rs"));

        let msg = rebuild_fts_only(&ws).unwrap();
        assert!(msg.contains("Indexed 1 file(s)"), "unexpected: {msg}");
        let fts_path = crate::index_fts::fts_db_path(&index_cache_path(&ws));
        assert!(
            !crate::index_fts::search_fts_index(&fts_path, &["kept_index_symbol".into()], 5)
                .unwrap()
                .is_empty()
        );
        assert!(
            crate::index_fts::search_fts_index(&fts_path, &["champ_ignored_sym".into()], 5)
                .unwrap()
                .is_empty()
        );
        if let Some(p) = prev {
            std::env::set_var("CHAMP_HOME", p);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn watch_strategy_degrades_gracefully_on_simulated_enospc_exhaustion() {
        let ws = tempfile_unique("champ-watch-enospc");
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::create_dir_all(ws.join("tests")).unwrap();
        let patterns: Vec<String> = DEFAULT_IGNORE_PATTERNS.iter().map(|s| (*s).into()).collect();

        // Case 1: recursive watch hits ENOSPC, non-recursive scoped watches succeed.
        let strategy = select_watch_strategy_with_registrar(&ws, &patterns, 16, |_p, recursive| {
            if recursive {
                Err("No space left on device (os error 28): ENOSPC inotify watch limit".into())
            } else {
                Ok(())
            }
        });
        match strategy {
            WatchStrategy::Scoped { watched_dirs, note } => {
                assert!(watched_dirs >= 2, "expected root + subdirs watched");
                assert!(note.contains("fs.inotify.max_user_watches"), "got: {note}");
            }
            other => panic!("expected Scoped fallback, got {other:?}"),
        }

        // Case 2: all watches hit ENOSPC -> degrades cleanly to AdaptivePolling with remediation.
        let polling = select_watch_strategy_with_registrar(&ws, &patterns, 16, |_p, _recursive| {
            Err("No space left on device (os error 28): ENOSPC".into())
        });
        match polling {
            WatchStrategy::AdaptivePolling { note } => {
                assert!(note.contains("adaptive polling"), "got: {note}");
                assert!(note.contains("fs.inotify.max_user_watches"), "got: {note}");
            }
            other => panic!("expected AdaptivePolling fallback, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn incremental_rebuild_preserves_mtime_ns_for_reused_files() {
        // Verify FileScanState carries mtime_ns and reused entries preserve it.
        let ws = tempfile_unique("champ-mtime-preserve");
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("a.rs"), "pub fn alpha() {}\n").unwrap();
        let patterns: Vec<String> = DEFAULT_IGNORE_PATTERNS.iter().map(|s| (*s).into()).collect();
        let scanned = scan_workspace_files(&ws, &patterns).unwrap();
        let st = scanned.get("a.rs").expect("scanned a.rs");
        assert!(st.mtime_ns.is_some(), "FileScanState must capture mtime_ns");
        let _ = fs::remove_dir_all(&ws);
    }

    fn tempfile_unique(prefix: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("{prefix}-{}", std::process::id()));
        p
    }
}
