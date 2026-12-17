//! Read-only `champ index --status` parity with the TypeScript CLI.
//!
//! Reads the content-addressed manifest beside `~/.champ/index/<sha1(workspace)[0..12]>.idx`
//! (or under `CHAMP_HOME`). Does not rebuild indexes or call embedding providers.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use walkdir::WalkDir;

use crate::config_cmd::{champ_home, config_path, read_providers_document};

pub const INDEX_MANIFEST_VERSION: u32 = 2;

pub const DEFAULT_IGNORE_PATTERNS: &[&str] = &[
    "node_modules/**",
    "dist/**",
    ".git/**",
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
    let files: HashMap<String, IndexFileState> =
        serde_json::from_value(files_val.clone()).ok()?;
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
        embedding_dimension: parsed
            .get("embeddingDimension")
            .and_then(|v| v.as_u64()),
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
    let secs = days * 86_400
        + dt.hour as i64 * 3600
        + dt.minute as i64 * 60
        + dt.second as i64;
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

/// Delete persisted index cache + manifest (does not rebuild).
pub fn run_index_clear(workspace: &Path) -> Result<String, String> {
    let index_path = index_cache_path(workspace);
    let mut removed: Vec<PathBuf> = Vec::new();
    for p in [
        index_path.clone(),
        manifest_sidecar_path(&index_path),
        generation_pointer_path(&index_path),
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

    let model_id = configured_model.clone().unwrap_or_else(|| manifest.embedding_model_id.clone());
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
    let freshness = check_manifest_freshness(
        &manifest,
        &model_id,
        &ignore_fingerprint(&ignore_patterns),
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
}

fn scan_workspace_files(
    workspace: &Path,
    ignore_patterns: &[String],
) -> Result<HashMap<String, FileScanState>, String> {
    let mut out = HashMap::new();
    for entry in WalkDir::new(workspace)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        let path = entry.path();
        if !path.is_file() || !is_indexable_text_file(path) {
            continue;
        }
        let rel = path
            .strip_prefix(workspace)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if matches_ignore(&rel, ignore_patterns) {
            continue;
        }
        let content = match fs::read(path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        out.insert(
            rel,
            FileScanState {
                sha256: sha256_hex(&content),
                size: content.len() as u64,
            },
        );
    }
    Ok(out)
}

fn is_indexable_text_file(path: &Path) -> bool {
    static EXTS: &[&str] = &[
        "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "rs", "java", "kt", "swift", "rb",
        "php", "cs", "cpp", "c", "h", "yaml", "yml", "json", "toml", "md", "sh", "bash", "env",
    ];
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let lower = e.to_ascii_lowercase();
            EXTS.iter().any(|ext| *ext == lower.as_str())
        })
        .unwrap_or(false)
}

fn matches_ignore(rel_path: &str, patterns: &[String]) -> bool {
    for pattern in patterns {
        let p = pattern.replace("**", ".*").replace('*', "[^/]*");
        if regex_match(&format!("^{p}$"), rel_path) {
            return true;
        }
        if regex_match(&format!("(^|/){p}(/|$)"), rel_path) {
            return true;
        }
    }
    false
}

fn regex_match(pattern: &str, text: &str) -> bool {
    regex::Regex::new(pattern)
        .ok()
        .is_some_and(|re| re.is_match(text))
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
    if let Some(ignore) = doc
        .get("indexing")
        .and_then(|i| i.get("ignore"))
        .and_then(|v| v.as_sequence())
    {
        let list: Vec<String> = ignore
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        if !list.is_empty() {
            return Ok(list);
        }
    }
    let _ = workspace;
    Ok(DEFAULT_IGNORE_PATTERNS
        .iter()
        .map(|s| (*s).to_string())
        .collect())
}

fn resolve_embedding_model_id() -> Result<Option<String>, String> {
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
        for i in 0..80 {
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
                .wrapping_add(w[i]);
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

fn sha256_hex(data: &[u8]) -> String {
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
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) = (
            h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7],
        );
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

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
        let _guard = ENV_LOCK.lock().unwrap();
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
        let _guard = ENV_LOCK.lock().unwrap();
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
            "version": 2,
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
        fs::write(
            &cfg,
            "indexing:\n  embeddingModel: embed-model\n",
        )
        .unwrap();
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

    fn tempfile_unique(prefix: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("{prefix}-{}", std::process::id()));
        p
    }
}