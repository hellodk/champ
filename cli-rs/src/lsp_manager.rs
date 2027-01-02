//! Native headless LSP client pool & manager for the Rust agent and CLI.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{watch, Mutex};
use walkdir::WalkDir;

const LSP_TIMEOUT_SECS: u64 = 15;
pub const MAX_LSP_DOC_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_LSP_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// Maximum bytes retained for a single LSP header line, independent of the payload cap.
pub const MAX_LSP_HEADER_BYTES: usize = 8 * 1024;
const DIAGNOSTICS_QUICK_WAIT_MS: u64 = 250;
const DOCTOR_PROBE_TIMEOUT_SECS: u64 = 5;

const LSP_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "TMP",
    "TEMP",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "RUSTC",
    "RUSTUP_TOOLCHAIN",
    "GOPATH",
    "GOROOT",
    "GOMODCACHE",
    "GOCACHE",
    "NODE_PATH",
    "NVM_DIR",
    "VIRTUAL_ENV",
    "PYTHONPATH",
    "PYENV_ROOT",
    "CONDA_PREFIX",
    "SystemRoot",
    "SYSTEMROOT",
    "ComSpec",
    "COMSPEC",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PATHEXT",
    "WINDIR",
];

fn configure_safe_lsp_env(cmd: &mut Command) {
    cmd.env_clear();
    for key in LSP_ENV_ALLOWLIST {
        if let Ok(val) = std::env::var(key) {
            cmd.env(key, val);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspServerDef {
    pub id: String,
    pub command: String,
    pub args: Vec<String>,
    pub root_patterns: Vec<String>,
    pub file_extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initialization_options: Option<Value>,
}

/// Canonical effective LSP configuration resolved across all layers.
/// Precedence (lowest to highest):
/// 1. Built-in defaults (`default_lsp_servers`)
/// 2. User config (`~/.champ/lsp.{yaml,yml,json}`)
/// 3. Trusted project config (`<workspace>/.champ/lsp.{yaml,yml,json}`)
/// 4. Explicit runtime overrides
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedLspConfig {
    pub enabled: bool,
    pub auto_diagnostics: bool,
    pub servers: Vec<LspServerDef>,
    pub has_custom_config: bool,
    pub diagnostics: Vec<String>,
    pub sources: Vec<String>,
}

const MAX_LSP_STDERR_BYTES: usize = 8 * 1024;
const MAX_CONSECUTIVE_RESTARTS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LspServerState {
    Starting,
    Ready,
    Unhealthy,
    Restarting,
    Stopped,
}

#[derive(Debug, Clone, Serialize)]
pub struct LspServerStatus {
    pub id: String,
    pub command: String,
    pub running: bool,
    pub state: LspServerState,
    pub root: Option<String>,
    pub diagnostics_files: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LspDiagnosticSeverity {
    Error,
    Warning,
    Info,
    Hint,
}

impl LspDiagnosticSeverity {
    pub fn from_lsp_code(code: u64) -> Self {
        match code {
            1 => Self::Error,
            2 => Self::Warning,
            3 => Self::Info,
            4 => Self::Hint,
            _ => Self::Error,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
            Self::Hint => "hint",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnosticEntry {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub severity: LspDiagnosticSeverity,
    pub message: String,
    pub server_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LspDiagnosticsStatus {
    Loading,
    Empty,
    Ready,
    Stale,
    ServerError { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnosticsSnapshot {
    pub status: LspDiagnosticsStatus,
    pub items: Vec<LspDiagnosticEntry>,
    pub total_count: usize,
}

impl LspDiagnosticsSnapshot {
    pub fn loading() -> Self {
        Self {
            status: LspDiagnosticsStatus::Loading,
            items: Vec::new(),
            total_count: 0,
        }
    }

    pub fn empty() -> Self {
        Self {
            status: LspDiagnosticsStatus::Empty,
            items: Vec::new(),
            total_count: 0,
        }
    }

    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let mut errors = 0usize;
        let mut warnings = 0usize;
        let mut infos = 0usize;
        let mut hints = 0usize;
        for item in &self.items {
            match item.severity {
                LspDiagnosticSeverity::Error => errors += 1,
                LspDiagnosticSeverity::Warning => warnings += 1,
                LspDiagnosticSeverity::Info => infos += 1,
                LspDiagnosticSeverity::Hint => hints += 1,
            }
        }
        (errors, warnings, infos, hints)
    }

    pub fn error_count(&self) -> usize {
        self.counts().0
    }

    pub fn warning_count(&self) -> usize {
        self.counts().1
    }

    pub fn has_diagnostics(&self) -> bool {
        !self.items.is_empty()
    }

    pub fn compact_counts_label(&self) -> String {
        let (e, w, i, h) = self.counts();
        let mut parts = Vec::new();
        if e > 0 {
            parts.push(format!("{e}E"));
        }
        if w > 0 {
            parts.push(format!("{w}W"));
        }
        if i > 0 && parts.len() < 2 {
            parts.push(format!("{i}I"));
        }
        if h > 0 && parts.len() < 2 {
            parts.push(format!("{h}H"));
        }
        if parts.is_empty() {
            "0 issues".to_string()
        } else {
            parts.join(" ")
        }
    }
}

pub fn default_lsp_servers() -> Vec<LspServerDef> {
    vec![
        LspServerDef {
            id: "rust".into(),
            command: "rust-analyzer".into(),
            args: vec![],
            root_patterns: vec!["Cargo.toml".into()],
            file_extensions: vec![".rs".into()],
            initialization_options: None,
        },
        LspServerDef {
            id: "typescript".into(),
            command: "typescript-language-server".into(),
            args: vec!["--stdio".into()],
            root_patterns: vec!["tsconfig.json".into(), "package.json".into()],
            file_extensions: vec![
                ".ts".into(),
                ".tsx".into(),
                ".js".into(),
                ".jsx".into(),
                ".mjs".into(),
                ".cjs".into(),
            ],
            initialization_options: None,
        },
        LspServerDef {
            id: "python".into(),
            command: "pyright-langserver".into(),
            args: vec!["--stdio".into()],
            root_patterns: vec![
                "pyproject.toml".into(),
                "setup.py".into(),
                "requirements.txt".into(),
            ],
            file_extensions: vec![".py".into(), ".pyi".into()],
            initialization_options: None,
        },
        LspServerDef {
            id: "go".into(),
            command: "gopls".into(),
            args: vec![],
            root_patterns: vec!["go.mod".into()],
            file_extensions: vec![".go".into()],
            initialization_options: None,
        },
    ]
}

fn read_lsp_config_doc(path: &Path) -> Result<Option<Value>, String> {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: failed to read: {e}", path.display())),
    };
    if path.extension().and_then(|s| s.to_str()) == Some("json") {
        serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| format!("{}: invalid JSON: {e}", path.display()))
    } else {
        let yaml_val: serde_yaml::Value = serde_yaml::from_str(&raw)
            .map_err(|e| format!("{}: invalid YAML: {e}", path.display()))?;
        serde_json::to_value(yaml_val)
            .map(Some)
            .map_err(|e| format!("{}: failed to normalize YAML: {e}", path.display()))
    }
}

fn parse_string_list_field(
    val: &Value,
    field: &str,
    server_id: &str,
    source: &str,
    diagnostics: &mut Vec<String>,
) -> Option<Vec<String>> {
    let raw = val.get(field)?;
    let Some(arr) = raw.as_array() else {
        diagnostics.push(format!(
            "{source}: server '{server_id}' field '{field}' must be an array of strings"
        ));
        return None;
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(s) = item.as_str() {
            out.push(s.to_string());
        } else {
            diagnostics.push(format!(
                "{source}: server '{server_id}' field '{field}' contains a non-string entry"
            ));
        }
    }
    Some(out)
}

fn apply_lsp_config_layer(
    doc: &Value,
    source: &str,
    replace_servers: bool,
    enabled: &mut bool,
    auto_diagnostics: &mut bool,
    servers: &mut Vec<LspServerDef>,
    has_custom_config: &mut bool,
    diagnostics: &mut Vec<String>,
) {
    if let Some(raw_enabled) = doc.get("enabled") {
        if let Some(b) = raw_enabled.as_bool() {
            *enabled = b;
        } else {
            diagnostics.push(format!("{source}: 'enabled' must be a boolean"));
        }
    }
    if let Some(raw_auto) = doc.get("autoDiagnostics") {
        if let Some(b) = raw_auto.as_bool() {
            *auto_diagnostics = b;
        } else {
            diagnostics.push(format!("{source}: 'autoDiagnostics' must be a boolean"));
        }
    }
    let Some(raw_servers) = doc.get("servers") else {
        return;
    };
    let Some(servers_obj) = raw_servers.as_object() else {
        diagnostics.push(format!("{source}: 'servers' must be an object/map"));
        return;
    };
    let defaults = default_lsp_servers();
    let mut parsed = Vec::new();
    let mut disabled_ids = Vec::new();
    for (id, val) in servers_obj {
        if !val.is_object() {
            diagnostics.push(format!(
                "{source}: server '{id}' definition must be an object"
            ));
            continue;
        }
        if val.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
            disabled_ids.push(id.clone());
            continue;
        }
        let base_def = servers
            .iter()
            .find(|d| d.id == *id)
            .cloned()
            .or_else(|| defaults.iter().find(|d| d.id == *id).cloned());
        let cmd = match val.get("command") {
            Some(v) => match v.as_str() {
                Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                _ => {
                    diagnostics.push(format!(
                        "{source}: server '{id}' has empty or non-string 'command'; skipping"
                    ));
                    continue;
                }
            },
            None => match &base_def {
                Some(b) => b.command.clone(),
                None => {
                    diagnostics.push(format!(
                        "{source}: server '{id}' is missing required 'command'; skipping"
                    ));
                    continue;
                }
            },
        };
        let args =
            parse_string_list_field(val, "args", id, source, diagnostics).unwrap_or_else(|| {
                base_def
                    .as_ref()
                    .map(|d| d.args.clone())
                    .unwrap_or_default()
            });
        let root_patterns = parse_string_list_field(val, "rootPatterns", id, source, diagnostics)
            .unwrap_or_else(|| {
                base_def
                    .as_ref()
                    .map(|d| d.root_patterns.clone())
                    .unwrap_or_else(|| vec!["package.json".into()])
            });
        let file_extensions =
            parse_string_list_field(val, "fileExtensions", id, source, diagnostics).unwrap_or_else(
                || {
                    base_def
                        .as_ref()
                        .map(|d| d.file_extensions.clone())
                        .unwrap_or_default()
                },
            );
        let initialization_options = match val.get("initializationOptions") {
            Some(Value::Null) => None,
            Some(v) => Some(v.clone()),
            None => base_def.and_then(|d| d.initialization_options),
        };
        parsed.push(LspServerDef {
            id: id.clone(),
            command: cmd,
            args,
            root_patterns,
            file_extensions,
            initialization_options,
        });
    }
    if parsed.is_empty() && disabled_ids.is_empty() {
        return;
    }
    if replace_servers {
        *servers = parsed;
    } else {
        if !disabled_ids.is_empty() {
            servers.retain(|s| !disabled_ids.iter().any(|d| d == &s.id));
        }
        let mut custom_new = Vec::new();
        for def in parsed {
            if let Some(existing) = servers.iter_mut().find(|s| s.id == def.id) {
                *existing = def;
            } else {
                custom_new.push(def);
            }
        }
        if !custom_new.is_empty() {
            // Prepend newly-defined custom servers so their fileExtensions take
            // precedence over built-in defaults while preserving all built-in defaults.
            custom_new.append(servers);
            *servers = custom_new;
        }
    }
    *has_custom_config = true;
}

/// Resolve LSP configuration through the single canonical precedence pipeline:
/// defaults -> user config -> trusted project config -> explicit overrides.
pub fn resolve_lsp_config_with_layers(
    workspace: &Path,
    user_home: Option<&Path>,
    overrides: Option<&Value>,
) -> ResolvedLspConfig {
    let mut enabled = true;
    let mut auto_diagnostics = true;
    let mut servers = default_lsp_servers();
    let mut has_custom_config = false;
    let mut diagnostics = Vec::new();
    let mut sources = vec!["defaults".to_string()];

    // Layer 2: User config (~/.champ/lsp.{yaml,yml,json})
    if let Some(home) = user_home {
        for rel in [".champ/lsp.yaml", ".champ/lsp.yml", ".champ/lsp.json"] {
            let path = home.join(rel);
            match read_lsp_config_doc(&path) {
                Ok(Some(doc)) => {
                    let label = format!("user:{}", path.display());
                    apply_lsp_config_layer(
                        &doc,
                        &label,
                        false,
                        &mut enabled,
                        &mut auto_diagnostics,
                        &mut servers,
                        &mut has_custom_config,
                        &mut diagnostics,
                    );
                    sources.push(label);
                    break;
                }
                Ok(None) => {}
                Err(err) => diagnostics.push(err),
            }
        }
    }

    // Layer 3: Project config (<workspace>/.champ/lsp.{yaml,yml,json}), gated by trust
    let project_candidates = [
        workspace.join(".champ/lsp.yaml"),
        workspace.join(".champ/lsp.yml"),
        workspace.join(".champ/lsp.json"),
    ];
    let project_present = project_candidates.iter().any(|p| p.exists());
    if project_present && !crate::security::is_workspace_trusted(workspace) {
        diagnostics.push(
            "project LSP config ignored because workspace is untrusted; run in a trusted workspace to enable project overrides"
                .to_string(),
        );
    } else {
        for path in project_candidates {
            match read_lsp_config_doc(&path) {
                Ok(Some(doc)) => {
                    let label = format!("project:{}", path.display());
                    apply_lsp_config_layer(
                        &doc,
                        &label,
                        false,
                        &mut enabled,
                        &mut auto_diagnostics,
                        &mut servers,
                        &mut has_custom_config,
                        &mut diagnostics,
                    );
                    sources.push(label);
                    break;
                }
                Ok(None) => {}
                Err(err) => diagnostics.push(err),
            }
        }
    }

    // Layer 4: Explicit runtime / CLI overrides
    if let Some(ov) = overrides {
        apply_lsp_config_layer(
            ov,
            "override",
            false,
            &mut enabled,
            &mut auto_diagnostics,
            &mut servers,
            &mut has_custom_config,
            &mut diagnostics,
        );
        sources.push("override".to_string());
    }

    ResolvedLspConfig {
        enabled,
        auto_diagnostics,
        servers,
        has_custom_config,
        diagnostics,
        sources,
    }
}

pub fn resolve_lsp_config(workspace: &Path) -> ResolvedLspConfig {
    let user_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    resolve_lsp_config_with_layers(workspace, user_home.as_deref(), None)
}

pub fn load_lsp_config(workspace: &Path) -> Vec<LspServerDef> {
    resolve_lsp_config(workspace).servers
}

pub fn pick_server_for_path<'a>(
    servers: &'a [LspServerDef],
    rel_path: &str,
) -> Option<&'a LspServerDef> {
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))?;
    servers.iter().find(|s| {
        s.file_extensions
            .iter()
            .any(|e| e.eq_ignore_ascii_case(&ext))
    })
}

pub fn language_id_for_path(rel_path: &str) -> &'static str {
    match Path::new(rel_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("rs") => "rust",
        Some("ts" | "mts" | "cts") => "typescript",
        Some("tsx") => "typescriptreact",
        Some("js" | "mjs" | "cjs") => "javascript",
        Some("jsx") => "javascriptreact",
        Some("py" | "pyi") => "python",
        Some("go") => "go",
        Some("json") => "json",
        Some("yaml" | "yml") => "yaml",
        _ => "plaintext",
    }
}

fn is_within_workspace(cur: &Path, ws: &Path, ws_norm: &str) -> bool {
    if cur.starts_with(ws) {
        return true;
    }
    let cur_norm = normalize_path_str_key(&cur.to_string_lossy());
    let cur_trimmed = cur_norm.trim_end_matches('/');
    let ws_trimmed = ws_norm.trim_end_matches('/');
    cur_trimmed == ws_trimmed
        || cur_trimmed
            .strip_prefix(ws_trimmed)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub fn find_project_root(workspace: &Path, file_path: &Path, patterns: &[String]) -> PathBuf {
    let ws = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let ws_norm = normalize_path_str_key(&ws.to_string_lossy());
    let file_parent = file_path.parent().unwrap_or(&ws);
    let mut cur = file_parent
        .canonicalize()
        .unwrap_or_else(|_| file_parent.to_path_buf());
    while is_within_workspace(&cur, &ws, &ws_norm) {
        if patterns.iter().any(|pat| cur.join(pat).exists()) {
            return cur.canonicalize().unwrap_or(cur);
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent == cur {
            break;
        }
        cur = parent.to_path_buf();
    }
    ws
}

fn strip_windows_prefix(raw: &str) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!("//{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

fn percent_encode_uri_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len() + 8);
    for (i, &b) in bytes.iter().enumerate() {
        let is_drive_colon = i == 1 && bytes[0].is_ascii_alphabetic() && b == b':';
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
            || is_drive_colon
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn path_to_uri(path: &Path) -> String {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let stripped = strip_windows_prefix(&canon.to_string_lossy()).replace('\\', "/");
    if let Some(unc_rest) = stripped.strip_prefix("//") {
        let encoded = percent_encode_uri_path(unc_rest);
        return format!("file://{encoded}");
    }
    let encoded = percent_encode_uri_path(&stripped);
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn percent_decode_uri_path(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn uri_to_path_str(uri: &str) -> String {
    let (decoded, is_unc_authority) = if let Some(rest) = uri.strip_prefix("file://") {
        if rest.starts_with("localhost/") {
            (percent_decode_uri_path(&rest["localhost".len()..]), false)
        } else if !rest.is_empty() && !rest.starts_with('/') {
            // RFC 8089 UNC authority form: file://server/share/path
            (percent_decode_uri_path(rest), true)
        } else {
            (percent_decode_uri_path(rest), false)
        }
    } else {
        (percent_decode_uri_path(uri), false)
    };
    let mut clean = strip_windows_prefix(&decoded).replace('\\', "/");
    if is_unc_authority && !clean.starts_with("//") {
        clean = format!("//{clean}");
    }
    let bytes = clean.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        clean = clean[1..].to_string();
    }
    clean
}

fn normalize_path_key(path: &Path) -> String {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    normalize_path_str_key(&canon.to_string_lossy())
}

fn normalize_path_str_key(raw: &str) -> String {
    let mut clean = strip_windows_prefix(raw).replace('\\', "/");
    let bytes = clean.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        clean = clean[1..].to_string();
    }
    let mut chars: Vec<char> = clean.chars().collect();
    if chars.len() >= 2 && chars[0].is_ascii_alphabetic() && chars[1] == ':' {
        chars[0] = chars[0].to_ascii_lowercase();
        return chars.into_iter().collect();
    }
    clean
}

fn normalize_uri_key(uri: &str) -> String {
    let path_str = uri_to_path_str(uri);
    let p = Path::new(&path_str);
    if let Ok(canon) = p.canonicalize() {
        normalize_path_str_key(&canon.to_string_lossy())
    } else {
        normalize_path_str_key(&path_str)
    }
}

fn uri_to_rel(workspace: &Path, uri: &str) -> String {
    let p_key = normalize_uri_key(uri);
    let ws_key = normalize_path_key(workspace);
    let ws_trimmed = ws_key.trim_end_matches('/');
    if p_key == ws_trimmed {
        return ".".to_string();
    }
    let prefix = format!("{ws_trimmed}/");
    if let Some(rest) = p_key.strip_prefix(&prefix) {
        rest.to_string()
    } else {
        p_key
    }
}

#[derive(Clone, Default)]
struct DocSyncState {
    version: i64,
    content_hash: [u8; 32],
    synced_gen: u64,
    pending_publishes: u32,
    sync_in_progress: bool,
    coalesced_fallback: Option<(String, Vec<Value>, tokio::time::Instant)>,
}

#[derive(Clone, Default)]
struct DiagnosticRecord {
    uri: String,
    diagnostics: Vec<Value>,
    published_seq: u64,
    published_at_gen: u64,
    stale: bool,
    versionless: bool,
    received_at: Option<tokio::time::Instant>,
}

#[derive(Default)]
struct SessionDocDiagState {
    docs: HashMap<String, DocSyncState>,
    diagnostics: HashMap<String, DiagnosticRecord>,
}

struct SyncedDocument {
    uri: String,
    key: String,
    synced_gen: u64,
    changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspSessionDebugState {
    pub alive: bool,
    pub pending_requests: usize,
    pub synced_docs: usize,
    pub doc_versions: HashMap<String, i64>,
    pub doc_synced_gens: HashMap<String, u64>,
    pub doc_pending_publishes: HashMap<String, u32>,
    pub doc_sync_in_progress: HashMap<String, bool>,
    pub diagnostic_entries: usize,
    pub stale_diagnostics: usize,
}

struct LspSession {
    def: LspServerDef,
    root: PathBuf,
    child: Mutex<Option<Child>>,
    stdin: Arc<Mutex<Box<dyn AsyncWrite + Unpin + Send>>>,
    next_id: AtomicU64,
    next_sync_gen: AtomicU64,
    last_activity_ms: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>>,
    diag_state: Arc<Mutex<SessionDocDiagState>>,
    diag_rx: watch::Receiver<u64>,
    sync_lock: Mutex<()>,
    supports_pull_diagnostics: AtomicBool,
    alive: Arc<AtomicBool>,
    request_timeout: Duration,
    _reader_task: tokio::task::JoinHandle<()>,
}

fn lsp_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn binary_available_on_path(cmd: &str) -> bool {
    let p = Path::new(cmd);
    if p.is_absolute() || cmd.contains(std::path::MAIN_SEPARATOR) {
        return p.is_file();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(cmd);
        if cand.is_file() {
            return true;
        }
        #[cfg(windows)]
        if dir.join(format!("{cmd}.exe")).is_file() {
            return true;
        }
    }
    false
}

impl LspSession {
    async fn is_alive(&self) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        let mut guard = self.child.lock().await;
        match guard.as_mut() {
            Some(ch) => ch.try_wait().ok().flatten().is_none(),
            None => true,
        }
    }

    async fn debug_state(&self) -> LspSessionDebugState {
        let alive = self.is_alive().await;
        let pending_requests = self.pending.lock().await.len();
        let state = self.diag_state.lock().await;
        let doc_versions = state
            .docs
            .iter()
            .map(|(k, d)| (k.clone(), d.version))
            .collect();
        let doc_synced_gens = state
            .docs
            .iter()
            .map(|(k, d)| (k.clone(), d.synced_gen))
            .collect();
        let doc_pending_publishes = state
            .docs
            .iter()
            .map(|(k, d)| (k.clone(), d.pending_publishes))
            .collect();
        let doc_sync_in_progress = state
            .docs
            .iter()
            .map(|(k, d)| (k.clone(), d.sync_in_progress))
            .collect();
        let stale_diagnostics = state.diagnostics.values().filter(|d| d.stale).count();
        LspSessionDebugState {
            alive,
            pending_requests,
            synced_docs: state.docs.len(),
            doc_versions,
            doc_synced_gens,
            doc_pending_publishes,
            doc_sync_in_progress,
            diagnostic_entries: state.diagnostics.len(),
            stale_diagnostics,
        }
    }

    async fn start(def: LspServerDef, root: PathBuf) -> Result<Arc<Self>, String> {
        Self::start_with_cancel(def, root, None).await
    }

    async fn start_with_cancel(
        def: LspServerDef,
        root: PathBuf,
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Result<Arc<Self>, String> {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err("LSP request cancelled".into());
        }
        let mut cmd = Command::new(&def.command);
        cmd.args(&def.args)
            .current_dir(&root)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        configure_safe_lsp_env(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| crate::remote_ssh::format_spawn_error(&def.command, &e))?;
        let stdin_raw = child.stdin.take().ok_or("missing LSP stdin")?;
        let stdout = child.stdout.take().ok_or("missing LSP stdout")?;
        let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let buf_ref = Arc::clone(&stderr_buf);
            tokio::spawn(async move {
                let mut chunk = [0u8; 1024];
                loop {
                    match stderr.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = buf_ref.lock().await;
                            let remaining = MAX_LSP_STDERR_BYTES.saturating_sub(guard.len());
                            if remaining > 0 {
                                guard.extend_from_slice(&chunk[..n.min(remaining)]);
                            }
                        }
                    }
                }
            });
        }
        let res = Self::start_with_io(
            def,
            root,
            Some(child),
            stdout,
            stdin_raw,
            Duration::from_secs(LSP_TIMEOUT_SECS),
            cancel,
        )
        .await;
        match res {
            Ok(sess) => Ok(sess),
            Err(err) => {
                // Brief yield so the stderr reader task can drain startup diagnostics.
                tokio::time::sleep(Duration::from_millis(20)).await;
                let bytes = stderr_buf.lock().await.clone();
                if bytes.is_empty() {
                    Err(err)
                } else {
                    let text = String::from_utf8_lossy(&bytes);
                    let scrubbed = crate::security::scrub_secrets_in_text(text.trim());
                    if scrubbed.is_empty() {
                        Err(err)
                    } else {
                        Err(format!("{err} (stderr: {scrubbed})"))
                    }
                }
            }
        }
    }

    async fn start_with_io<R, W>(
        def: LspServerDef,
        root: PathBuf,
        child: Option<Child>,
        stdout: R,
        stdin_raw: W,
        request_timeout: Duration,
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Result<Arc<Self>, String>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err("LSP request cancelled".into());
        }
        let stdin: Arc<Mutex<Box<dyn AsyncWrite + Unpin + Send>>> =
            Arc::new(Mutex::new(Box::new(stdin_raw)));

        let pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let diag_state: Arc<Mutex<SessionDocDiagState>> =
            Arc::new(Mutex::new(SessionDocDiagState::default()));
        let (diag_tx_raw, diag_rx) = watch::channel(0u64);
        let diag_tx = Arc::new(diag_tx_raw);
        let alive = Arc::new(AtomicBool::new(true));

        let pending_bg = Arc::clone(&pending);
        let diag_bg = Arc::clone(&diag_state);
        let diag_tx_bg = Arc::clone(&diag_tx);
        let stdin_bg = Arc::clone(&stdin);
        let alive_bg = Arc::clone(&alive);
        let reader_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(msg)) = read_lsp_message(&mut reader).await {
                let method_opt = msg.get("method").and_then(|v| v.as_str());
                if method_opt.is_none() {
                    if let Some(id) = msg.get("id").and_then(|v| v.as_u64()) {
                        if let Some(tx) = pending_bg.lock().await.remove(&id) {
                            let _ = tx.send(msg);
                        }
                    }
                } else if msg.get("id").is_some() {
                    // Server-initiated request: acknowledge known client capability/config
                    // requests and return JSON-RPC MethodNotFound (-32601) for unsupported ones.
                    let method = method_opt.unwrap_or("");
                    let reply = match method {
                        "workspace/configuration" => {
                            let count = msg
                                .get("params")
                                .and_then(|p| p.get("items"))
                                .and_then(|i| i.as_array())
                                .map(|a| a.len())
                                .unwrap_or(0);
                            json!({
                                "jsonrpc": "2.0",
                                "id": msg["id"],
                                "result": Value::Array(vec![Value::Null; count])
                            })
                        }
                        "client/registerCapability"
                        | "client/unregisterCapability"
                        | "window/workDoneProgress/create" => {
                            json!({
                                "jsonrpc": "2.0",
                                "id": msg["id"],
                                "result": Value::Null
                            })
                        }
                        _ => {
                            json!({
                                "jsonrpc": "2.0",
                                "id": msg["id"],
                                "error": {
                                    "code": -32601,
                                    "message": format!("Method not found: {method}")
                                }
                            })
                        }
                    };
                    if let Ok(bytes) = serde_json::to_vec(&reply) {
                        let header = format!("Content-Length: {}\r\n\r\n", bytes.len());
                        let mut s = stdin_bg.lock().await;
                        let _ = s.write_all(header.as_bytes()).await;
                        let _ = s.write_all(&bytes).await;
                        let _ = s.flush().await;
                    }
                } else if method_opt == Some("textDocument/publishDiagnostics") {
                    if let Some(params) = msg.get("params") {
                        if let Some(uri) = params.get("uri").and_then(|v| v.as_str()) {
                            let diags = params
                                .get("diagnostics")
                                .and_then(|v| v.as_array())
                                .cloned()
                                .unwrap_or_default();
                            let pub_version = params.get("version").and_then(|v| v.as_i64());
                            let key = normalize_uri_key(uri);
                            let mut should_notify = false;
                            {
                                let mut state = diag_bg.lock().await;
                                let mut accept = true;
                                let mut current_gen = 0u64;
                                let mut is_versionless = pub_version.is_none();
                                let (entry_stale, entry_gen, entry_fresh) = state
                                    .diagnostics
                                    .get(&key)
                                    .map(|e| (e.stale, e.published_at_gen, !e.stale))
                                    .unwrap_or((true, 0, false));
                                if let Some(doc) = state.docs.get_mut(&key) {
                                    current_gen = doc.synced_gen;
                                    match pub_version {
                                        Some(pv) if pv < doc.version => {
                                            accept = false;
                                        }
                                        Some(_) => {
                                            doc.pending_publishes = 0;
                                            doc.coalesced_fallback = None;
                                            is_versionless = false;
                                        }
                                        None => {
                                            if entry_gen >= current_gen
                                                && entry_fresh
                                                && doc.version > 1
                                            {
                                                // Supersede trailing versionless publishes after a fresh gen snapshot.
                                                accept = false;
                                            } else if doc.sync_in_progress {
                                                if doc.pending_publishes > 1 {
                                                    doc.pending_publishes -= 1;
                                                }
                                                accept = false;
                                            } else if doc.pending_publishes > 1 {
                                                doc.pending_publishes -= 1;
                                                doc.coalesced_fallback = Some((
                                                    uri.to_string(),
                                                    diags.clone(),
                                                    tokio::time::Instant::now(),
                                                ));
                                                accept = false;
                                            } else if entry_stale
                                                && doc.version > 1
                                                && doc.pending_publishes == 0
                                            {
                                                // Orphan versionless publish from a pre-edit didOpen/delay.
                                                accept = false;
                                            } else if entry_stale
                                                && doc.version > 1
                                                && doc.pending_publishes > 0
                                            {
                                                doc.pending_publishes -= 1;
                                                doc.coalesced_fallback = None;
                                            } else {
                                                doc.pending_publishes = 0;
                                                doc.coalesced_fallback = None;
                                            }
                                        }
                                    }
                                }
                                if accept {
                                    let entry = state.diagnostics.entry(key).or_default();
                                    entry.uri = uri.to_string();
                                    entry.diagnostics = diags;
                                    entry.published_seq += 1;
                                    entry.published_at_gen = current_gen;
                                    entry.stale = false;
                                    entry.versionless = is_versionless;
                                    entry.received_at = Some(tokio::time::Instant::now());
                                    should_notify = true;
                                }
                            }
                            if should_notify {
                                let next = *diag_tx_bg.borrow() + 1;
                                let _ = diag_tx_bg.send(next);
                            }
                        }
                    }
                }
            }
            alive_bg.store(false, Ordering::SeqCst);
            pending_bg.lock().await.clear();
        });

        let sess = Arc::new(Self {
            def,
            root: root.clone(),
            child: Mutex::new(child),
            stdin,
            next_id: AtomicU64::new(1),
            next_sync_gen: AtomicU64::new(0),
            last_activity_ms: AtomicU64::new(lsp_now_ms()),
            pending,
            diag_state,
            diag_rx,
            sync_lock: Mutex::new(()),
            supports_pull_diagnostics: AtomicBool::new(false),
            alive,
            request_timeout,
            _reader_task: reader_task,
        });

        let root_uri = path_to_uri(&root);
        let mut init_params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "capabilities": {
                "textDocument": {
                    "publishDiagnostics": {},
                    "diagnostic": {},
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "definition": {},
                    "references": {},
                    "documentSymbol": {}
                },
                "workspace": { "symbol": {} }
            }
        });
        if let Some(opts) = &sess.def.initialization_options {
            init_params["initializationOptions"] = opts.clone();
        }
        let init_res = match sess
            .request_with_cancel("initialize", init_params, cancel)
            .await
        {
            Ok(v) => v,
            Err(e) => {
                sess.terminate().await;
                return Err(e);
            }
        };
        if init_res
            .get("capabilities")
            .and_then(|c| c.get("diagnosticProvider"))
            .is_some_and(|v| !v.is_null() && *v != Value::Bool(false))
        {
            sess.supports_pull_diagnostics.store(true, Ordering::SeqCst);
        }
        if let Err(e) = sess.notify("initialized", json!({})).await {
            sess.terminate().await;
            return Err(e);
        }
        Ok(sess)
    }

    async fn terminate(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self._reader_task.abort();
        self.pending.lock().await.clear();
        let mut ch_opt = self.child.lock().await;
        if let Some(ch) = ch_opt.as_mut() {
            let _ = ch.kill().await;
            let _ = ch.wait().await;
        }
    }

    async fn shutdown_cleanly(&self) {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.request("shutdown", Value::Null),
        )
        .await;
        let _ = self.notify("exit", Value::Null).await;
        self.terminate().await;
    }

    async fn write_frame(&self, body: &Value) -> Result<(), String> {
        self.last_activity_ms.store(lsp_now_ms(), Ordering::SeqCst);
        let bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
        let header = format!("Content-Length: {}\r\n\r\n", bytes.len());
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(header.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        stdin.write_all(&bytes).await.map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        self.request_with_cancel(method, params, None).await
    }

    async fn request_with_cancel(
        &self,
        method: &str,
        params: Value,
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Result<Value, String> {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err("LSP request cancelled".into());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        if let Err(e) = self
            .write_frame(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params
            }))
            .await
        {
            self.pending.lock().await.remove(&id);
            return Err(e);
        }
        let msg = tokio::select! {
            biased;
            _ = async {
                match cancel {
                    Some(c) => c.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                self.pending.lock().await.remove(&id);
                let _ = self.notify("$/cancelRequest", json!({ "id": id })).await;
                return Err("LSP request cancelled".into());
            }
            res = rx => match res {
                Ok(m) => m,
                Err(_) => {
                    self.pending.lock().await.remove(&id);
                    return Err(format!("LSP closed before {method} completed"));
                }
            },
            _ = tokio::time::sleep(self.request_timeout) => {
                self.pending.lock().await.remove(&id);
                let _ = self.notify("$/cancelRequest", json!({ "id": id })).await;
                return Err(format!("LSP request {method} timed out"));
            }
        };
        if let Some(err) = msg.get("error") {
            return Err(format!("LSP error: {err}"));
        }
        Ok(msg.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        self.write_frame(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }))
        .await
    }

    async fn sync_document(&self, path: &Path, rel: &str) -> Result<SyncedDocument, String> {
        let _sync_guard = self.sync_lock.lock().await;
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|e| format!("stat {}: {e}", path.display()))?;
        if meta.len() > MAX_LSP_DOC_BYTES {
            return Err(format!(
                "file {rel} exceeds LSP sync size limit ({} > {MAX_LSP_DOC_BYTES} bytes)",
                meta.len()
            ));
        }
        let text = tokio::fs::read_to_string(path)
            .await
            .map_err(|e| e.to_string())?;
        let uri = path_to_uri(path);
        let key = normalize_path_key(path);
        let hash = crate::security::sha256_bytes(text.as_bytes());

        let (is_open, next_ver, gen, prev_doc, prev_diag) = {
            let mut state = self.diag_state.lock().await;
            if let Some(doc) = state.docs.get(&key) {
                if doc.content_hash == hash {
                    return Ok(SyncedDocument {
                        uri,
                        key,
                        synced_gen: doc.synced_gen,
                        changed: false,
                    });
                }
            }
            let prev_doc = state.docs.get(&key).cloned();
            let prev_diag = state.diagnostics.get(&key).cloned();
            let is_open = prev_doc.is_some();
            let next_ver = prev_doc.as_ref().map(|d| d.version + 1).unwrap_or(1);
            let next_pending = prev_doc
                .as_ref()
                .map(|d| d.pending_publishes.saturating_add(1))
                .unwrap_or(1);
            let gen = self.next_sync_gen.fetch_add(1, Ordering::SeqCst) + 1;
            state.docs.insert(
                key.clone(),
                DocSyncState {
                    version: next_ver,
                    content_hash: hash,
                    synced_gen: gen,
                    pending_publishes: next_pending,
                    sync_in_progress: true,
                    coalesced_fallback: None,
                },
            );
            let entry = state.diagnostics.entry(key.clone()).or_default();
            if entry.uri.is_empty() {
                entry.uri = uri.clone();
            }
            entry.diagnostics.clear();
            entry.stale = true;
            (is_open, next_ver, gen, prev_doc, prev_diag)
        };

        let notify_res = if is_open {
            self.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": next_ver },
                    "contentChanges": [{ "text": text }]
                }),
            )
            .await
        } else {
            self.notify(
                "textDocument/didOpen",
                json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": language_id_for_path(rel),
                        "version": 1,
                        "text": text
                    }
                }),
            )
            .await
        };

        if let Err(e) = notify_res {
            let mut state = self.diag_state.lock().await;
            match prev_doc {
                Some(prev) => {
                    state.docs.insert(key.clone(), prev);
                }
                None => {
                    state.docs.remove(&key);
                }
            }
            match prev_diag {
                Some(prev) => {
                    state.diagnostics.insert(key, prev);
                }
                None => {
                    state.diagnostics.remove(&key);
                }
            }
            return Err(e);
        }

        {
            let mut state = self.diag_state.lock().await;
            if let Some(doc) = state.docs.get_mut(&key) {
                doc.sync_in_progress = false;
            }
        }

        Ok(SyncedDocument {
            uri,
            key,
            synced_gen: gen,
            changed: true,
        })
    }

    async fn pull_document_diagnostics(
        &self,
        key: &str,
        uri: &str,
        synced_gen: u64,
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Result<Option<(String, Vec<Value>)>, String> {
        if !self.supports_pull_diagnostics.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let resp = match self
            .request_with_cancel(
                "textDocument/diagnostic",
                json!({ "textDocument": { "uri": uri } }),
                cancel,
            )
            .await
        {
            Ok(v) => v,
            Err(e) if cancel.is_some_and(|c| c.is_cancelled()) => return Err(e),
            Err(_) => return Ok(None),
        };
        let Some(items) = resp.get("items").and_then(|v| v.as_array()).cloned() else {
            return Ok(None);
        };
        let mut state = self.diag_state.lock().await;
        if let Some(doc) = state.docs.get_mut(key) {
            doc.pending_publishes = 0;
            doc.coalesced_fallback = None;
        }
        let entry = state.diagnostics.entry(key.to_string()).or_default();
        entry.uri = uri.to_string();
        entry.diagnostics = items.clone();
        entry.published_seq += 1;
        entry.published_at_gen = synced_gen;
        entry.stale = false;
        entry.versionless = false;
        entry.received_at = Some(tokio::time::Instant::now());
        Ok(Some((uri.to_string(), items)))
    }

    async fn maybe_promote_coalesced(&self, key: &str, synced_gen: u64, settle: Duration) -> bool {
        let mut state = self.diag_state.lock().await;
        if state.diagnostics.get(key).is_some_and(|e| e.stale) {
            if let Some(doc) = state.docs.get_mut(key) {
                doc.coalesced_fallback = None;
            }
            return false;
        }
        let promoted = if let Some(doc) = state.docs.get_mut(key) {
            if let Some((_, _, received_at)) = &doc.coalesced_fallback {
                if received_at.elapsed() >= settle {
                    doc.pending_publishes = 0;
                    doc.coalesced_fallback.take()
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some((uri, diags, received_at)) = promoted {
            let entry = state.diagnostics.entry(key.to_string()).or_default();
            entry.uri = uri;
            entry.diagnostics = diags;
            entry.published_seq += 1;
            entry.published_at_gen = synced_gen;
            entry.stale = false;
            entry.versionless = true;
            entry.received_at = Some(received_at);
            true
        } else {
            false
        }
    }

    async fn close_document(&self, key: &str) -> Result<(), String> {
        let uri = {
            let mut state = self.diag_state.lock().await;
            let existed = state.docs.remove(key).is_some();
            state.diagnostics.remove(key);
            if !existed {
                return Ok(());
            }
            key.to_string()
        };
        self.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": uri } }),
        )
        .await
    }

    async fn diagnostics_for_range(&self, key: &str, start_line: u64, end_line: u64) -> Vec<Value> {
        let state = self.diag_state.lock().await;
        let Some(entry) = state.diagnostics.get(key) else {
            return Vec::new();
        };
        entry
            .diagnostics
            .iter()
            .filter(|d| {
                let Some(r) = d.get("range") else {
                    return true;
                };
                let ds = r
                    .get("start")
                    .and_then(|p| p.get("line"))
                    .and_then(|l| l.as_u64())
                    .unwrap_or(0);
                let de = r
                    .get("end")
                    .and_then(|p| p.get("line"))
                    .and_then(|l| l.as_u64())
                    .unwrap_or(ds);
                ds <= end_line && de >= start_line
            })
            .cloned()
            .collect()
    }

    async fn diagnostics_snapshot(&self, key: &str, synced_gen: u64) -> (bool, String, Vec<Value>) {
        let state = self.diag_state.lock().await;
        if let Some(entry) = state.diagnostics.get(key) {
            let fresh = entry.published_at_gen >= synced_gen && !entry.stale;
            let uri = if entry.uri.is_empty() {
                key.to_string()
            } else {
                entry.uri.clone()
            };
            (fresh, uri, entry.diagnostics.clone())
        } else {
            (false, key.to_string(), Vec::new())
        }
    }

    async fn needs_versionless_settle(&self, key: &str, settle: Duration) -> Option<Duration> {
        let state = self.diag_state.lock().await;
        let doc = state.docs.get(key)?;
        if doc.version <= 1 {
            return None;
        }
        let entry = state.diagnostics.get(key)?;
        if !entry.versionless {
            return None;
        }
        let received = entry.received_at?;
        let elapsed = received.elapsed();
        if elapsed < settle {
            Some(settle - elapsed)
        } else {
            None
        }
    }
}

impl Drop for LspSession {
    fn drop(&mut self) {
        self._reader_task.abort();
    }
}

/// Read one LSP header line with a strict byte cap before allocation.
async fn read_lsp_header_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<Option<String>, String> {
    let mut kept: Vec<u8> = Vec::new();
    loop {
        let available = reader.fill_buf().await.map_err(|e| e.to_string())?;
        if available.is_empty() {
            if kept.is_empty() {
                return Ok(None);
            }
            return Err(format!(
                "LSP header line exceeds {MAX_LSP_HEADER_BYTES} bytes or lacks newline"
            ));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if kept.len().saturating_add(pos) > MAX_LSP_HEADER_BYTES {
                return Err(format!(
                    "LSP header line exceeds {MAX_LSP_HEADER_BYTES} bytes"
                ));
            }
            kept.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            return Ok(Some(String::from_utf8_lossy(&kept).trim().to_string()));
        }
        let len = available.len();
        if kept.len().saturating_add(len) > MAX_LSP_HEADER_BYTES {
            return Err(format!(
                "LSP header line exceeds {MAX_LSP_HEADER_BYTES} bytes"
            ));
        }
        kept.extend_from_slice(available);
        reader.consume(len);
    }
}

pub async fn read_lsp_message<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<Option<Value>, String> {
    let mut content_len: Option<usize> = None;
    let mut saw_header = false;
    loop {
        let Some(trimmed) = read_lsp_header_line(reader).await? else {
            return Ok(None);
        };
        if trimmed.is_empty() {
            if !saw_header {
                continue;
            }
            break;
        }
        saw_header = true;
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                if content_len.is_some() {
                    return Err("LSP duplicate Content-Length header".into());
                }
                content_len = Some(
                    v.trim()
                        .parse::<usize>()
                        .map_err(|_| "LSP invalid Content-Length header".to_string())?,
                );
            }
        }
    }
    let Some(len) = content_len else {
        return Err("LSP message missing Content-Length header".into());
    };
    if len > MAX_LSP_FRAME_BYTES {
        return Err(format!(
            "LSP frame exceeds maximum allowed size ({len} bytes)"
        ));
    }
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .await
        .map_err(|e| e.to_string())?;
    let val = serde_json::from_slice::<Value>(&buf).map_err(|e| e.to_string())?;
    Ok(Some(val))
}

type SessionKey = (String, PathBuf);
type SlotLockMap = HashMap<SessionKey, Arc<Mutex<()>>>;

struct WorkspaceTarget {
    def: LspServerDef,
    root: PathBuf,
    files: Vec<(PathBuf, String)>,
}

struct WorkspaceDiscovery {
    targets: Vec<WorkspaceTarget>,
    truncated_files: usize,
}

pub struct LspManager {
    workspace: PathBuf,
    defs: Vec<LspServerDef>,
    enabled: bool,
    auto_diagnostics: bool,
    config_diagnostics: Vec<String>,
    has_custom_config: bool,
    sessions: Mutex<HashMap<SessionKey, Arc<LspSession>>>,
    slot_locks: Mutex<SlotLockMap>,
    errors: Mutex<HashMap<String, String>>,
    restart_counts: Mutex<HashMap<SessionKey, u32>>,
}

impl LspManager {
    pub fn new(workspace: &Path) -> Self {
        let resolved = resolve_lsp_config(workspace);
        Self {
            workspace: workspace.to_path_buf(),
            defs: resolved.servers,
            enabled: resolved.enabled,
            auto_diagnostics: resolved.auto_diagnostics,
            config_diagnostics: resolved.diagnostics,
            has_custom_config: resolved.has_custom_config,
            sessions: Mutex::new(HashMap::new()),
            slot_locks: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            restart_counts: Mutex::new(HashMap::new()),
        }
    }

    /// Construct an `LspManager` with explicit server definitions (primarily for
    /// deterministic in-process protocol lifecycle tests).
    pub fn with_servers(workspace: &Path, defs: Vec<LspServerDef>) -> Self {
        Self {
            workspace: workspace.to_path_buf(),
            defs,
            enabled: true,
            auto_diagnostics: true,
            config_diagnostics: Vec::new(),
            has_custom_config: true,
            sessions: Mutex::new(HashMap::new()),
            slot_locks: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
            restart_counts: Mutex::new(HashMap::new()),
        }
    }

    /// Public helper for reproducible workspace-discovery benchmarking (#649).
    /// Returns `(target_groups, total_files, truncated_files)`.
    pub fn benchmark_discovery(&self) -> (usize, usize, usize) {
        let disc = self.discover_workspace_targets();
        let total: usize = disc.targets.iter().map(|t| t.files.len()).sum();
        (disc.targets.len(), total, disc.truncated_files)
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn auto_diagnostics(&self) -> bool {
        if let Ok(v) = std::env::var("CHAMP_AUTO_DIAGNOSTICS") {
            let trimmed = v.trim();
            if trimmed == "0"
                || trimmed.eq_ignore_ascii_case("false")
                || trimmed.eq_ignore_ascii_case("off")
            {
                return false;
            }
            if trimmed == "1"
                || trimmed.eq_ignore_ascii_case("true")
                || trimmed.eq_ignore_ascii_case("on")
            {
                return true;
            }
        }
        self.auto_diagnostics
    }

    /// Close a previously synced document (`textDocument/didClose`) across matching sessions.
    pub async fn close_document(&self, rel: &str) -> crate::error::ChampResult<()> {
        let abs = crate::agent::tools::resolve_in_workspace(&self.workspace, rel)
            .map_err(|e| crate::error::ChampError::lsp("workspace", e))?;
        let key = normalize_uri_key(&path_to_uri(&abs));
        let sessions: Vec<Arc<LspSession>> = self.sessions.lock().await.values().cloned().collect();
        for sess in sessions {
            let _ = sess.close_document(&key).await;
        }
        Ok(())
    }

    /// Evict idle LSP sessions whose last activity is older than `max_idle`.
    pub async fn evict_idle_sessions(&self, max_idle: Duration) -> usize {
        let now = lsp_now_ms();
        let threshold_ms = max_idle.as_millis() as u64;
        let to_evict: Vec<(SessionKey, Arc<LspSession>)> = {
            let mut guard = self.sessions.lock().await;
            let keys: Vec<SessionKey> = guard
                .iter()
                .filter(|(_, s)| {
                    now.saturating_sub(s.last_activity_ms.load(Ordering::SeqCst)) >= threshold_ms
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k).map(|s| (k, s)))
                .collect()
        };
        let count = to_evict.len();
        for (_, sess) in to_evict {
            sess.shutdown_cleanly().await;
        }
        count
    }

    /// Push edited file changes (`didOpen`/`didChange`) to applicable LSP servers and wait
    /// briefly for newly published error diagnostics to inject directly into edit tool results.
    pub async fn post_edit_diagnostics(
        &self,
        paths: &[String],
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Option<String> {
        if !self.enabled || !self.auto_diagnostics() || paths.is_empty() {
            return None;
        }
        let wait_ms: u64 = std::env::var("CHAMP_LSP_AUTO_DIAG_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(500)
            .clamp(50, 5_000);
        let mut seen = std::collections::HashSet::new();
        let mut blocks = Vec::new();
        for raw_rel in paths.iter().take(5) {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                break;
            }
            let rel = raw_rel.trim();
            if rel.is_empty() || !seen.insert(rel.to_string()) {
                continue;
            }
            let Ok(abs) = crate::agent::tools::resolve_in_workspace(&self.workspace, rel) else {
                continue;
            };
            if !abs.is_file() {
                continue;
            }
            let Some(def) = pick_server_for_path(&self.defs, rel).cloned() else {
                continue;
            };
            let root = find_project_root(&self.workspace, &abs, &def.root_patterns);
            let root_canon = root.canonicalize().unwrap_or_else(|_| root.clone());
            let key = (def.id.clone(), root_canon);
            let already_running = self.sessions.lock().await.contains_key(&key);
            if !already_running && !binary_available_on_path(&def.command) {
                continue;
            }
            let Ok(sess) = self.ensure_session(&def, root, cancel).await else {
                continue;
            };
            let Ok(sync) = sess.sync_document(&abs, rel).await else {
                continue;
            };
            let diags = if let Ok(Some((_, pulled))) = sess
                .pull_document_diagnostics(&sync.key, &sync.uri, sync.synced_gen, cancel)
                .await
            {
                pulled
            } else {
                let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
                let mut rx = sess.diag_rx.clone();
                rx.borrow_and_update();
                loop {
                    let (fresh, _, current) =
                        sess.diagnostics_snapshot(&sync.key, sync.synced_gen).await;
                    if fresh {
                        break current;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        let (_, _, fallback) =
                            sess.diagnostics_snapshot(&sync.key, sync.synced_gen).await;
                        break fallback;
                    }
                    let next_poll =
                        (tokio::time::Instant::now() + Duration::from_millis(50)).min(deadline);
                    tokio::select! {
                        biased;
                        _ = async {
                            match cancel {
                                Some(c) => c.cancelled().await,
                                None => std::future::pending::<()>().await,
                            }
                        } => {
                            return None;
                        }
                        res = rx.changed() => {
                            if res.is_err() {
                                break Vec::new();
                            }
                        }
                        _ = tokio::time::sleep_until(next_poll) => {}
                    }
                }
            };
            let errors: Vec<String> = diags
                .iter()
                .filter(|d| d.get("severity").and_then(|s| s.as_u64()).unwrap_or(1) == 1)
                .take(12)
                .map(|d| {
                    let line = d
                        .get("range")
                        .and_then(|r| r.get("start"))
                        .and_then(|s| s.get("line"))
                        .and_then(|l| l.as_u64())
                        .map(|l| l + 1)
                        .unwrap_or(1);
                    let col = d
                        .get("range")
                        .and_then(|r| r.get("start"))
                        .and_then(|s| s.get("character"))
                        .and_then(|c| c.as_u64())
                        .map(|c| c + 1)
                        .unwrap_or(1);
                    let msg = d
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("diagnostic")
                        .replace('\n', " ");
                    format!("  [error] {rel}:{line}:{col} {msg}")
                })
                .collect();
            if !errors.is_empty() {
                blocks.push(format!(
                    "<lsp_diagnostics path=\"{rel}\">\n{}\n</lsp_diagnostics>",
                    errors.join("\n")
                ));
            }
        }
        if blocks.is_empty() {
            None
        } else {
            Some(blocks.join("\n"))
        }
    }

    pub fn config_diagnostics(&self) -> &[String] {
        &self.config_diagnostics
    }

    /// Attach an in-process async read/write transport as an initialized LSP session.
    pub async fn attach_io_session<R, W>(
        &self,
        def: LspServerDef,
        root: PathBuf,
        reader: R,
        writer: W,
        request_timeout: Duration,
    ) -> Result<(), String>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let root_canon = root.canonicalize().unwrap_or(root);
        let key = (def.id.clone(), root_canon.clone());
        let sess =
            LspSession::start_with_io(def, root_canon, None, reader, writer, request_timeout, None)
                .await?;
        self.sessions.lock().await.insert(key, sess);
        Ok(())
    }

    /// Snapshot internal session synchronization and pending-request state for a server/root.
    pub async fn session_debug_state(
        &self,
        server_id: &str,
        root: &Path,
    ) -> Option<LspSessionDebugState> {
        let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let sess = {
            let guard = self.sessions.lock().await;
            guard.get(&(server_id.to_string(), root_canon)).cloned()
        }?;
        Some(sess.debug_state().await)
    }

    /// Returns true if LSP is enabled and either a custom LSP config exists or
    /// the workspace contains project root markers or source files matching any
    /// configured LSP server.
    pub fn has_applicable_servers(&self) -> bool {
        if !self.enabled {
            return false;
        }
        if self.has_custom_config {
            return true;
        }
        if self.defs.is_empty() {
            return false;
        }
        for def in &self.defs {
            for pat in &def.root_patterns {
                if self.workspace.join(pat).exists() {
                    return true;
                }
            }
        }
        let mut checked = 0usize;
        for entry in walkdir::WalkDir::new(&self.workspace)
            .max_depth(3)
            .into_iter()
            .filter_entry(|e| {
                e.path() == self.workspace.as_path()
                    || !e.file_type().is_dir()
                    || !e
                        .file_name()
                        .to_str()
                        .is_some_and(crate::agent::tools::is_ignored_dir_name)
            })
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }
            checked += 1;
            if checked > 200 {
                break;
            }
            let rel = entry.path().to_string_lossy();
            if pick_server_for_path(&self.defs, &rel).is_some() {
                return true;
            }
        }
        false
    }

    pub fn tool_specs() -> Vec<Value> {
        vec![
            lsp_tool("lsp_diagnostics", "Return current language-server diagnostics for a file or workspace.", json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "severity": { "type": "string" }
                }
            })),
            lsp_tool("wait_for_diagnostics", "Wait until language-server diagnostics settle for a file and return them.", json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "timeoutMs": { "type": "integer" },
                    "stableMs": { "type": "integer" }
                },
                "required": ["path"]
            })),
            lsp_tool("lsp_definition", "Go to definition for a symbol at (path, 1-based line, 0-based character).", json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "line": { "type": "integer" },
                    "character": { "type": "integer" }
                },
                "required": ["path", "line", "character"]
            })),
            lsp_tool("lsp_references", "Find references for a symbol at (path, 1-based line, 0-based character).", json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "line": { "type": "integer" },
                    "character": { "type": "integer" },
                    "includeDeclaration": { "type": "boolean" }
                },
                "required": ["path", "line", "character"]
            })),
            lsp_tool("lsp_hover", "Return type signature / documentation hover at (path, 1-based line, 0-based character).", json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "line": { "type": "integer" },
                    "character": { "type": "integer" }
                },
                "required": ["path", "line", "character"]
            })),
            lsp_tool("lsp_document_symbols", "List symbols in a file.", json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            })),
            lsp_tool("lsp_workspace_symbols", "Search workspace symbols by query.", json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "path": { "type": "string" }
                },
                "required": ["query"]
            })),
            lsp_tool("lsp_completion", "Return completion candidates at (path, 1-based line, 0-based character).", json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "line": { "type": "integer" },
                    "character": { "type": "integer" }
                },
                "required": ["path", "line", "character"]
            })),
            lsp_tool("lsp_code_actions", "List available code actions/quick-fixes for a line range (read-only proposal).", json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "line": { "type": "integer" },
                    "character": { "type": "integer" },
                    "endLine": { "type": "integer" },
                    "endCharacter": { "type": "integer" }
                },
                "required": ["path", "line", "character"]
            })),
            lsp_tool("lsp_format", "Return language-server formatting edits for a file without modifying it.", json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "tabSize": { "type": "integer" },
                    "insertSpaces": { "type": "boolean" }
                },
                "required": ["path"]
            })),
            lsp_tool("lsp_rename", "Preview workspace rename edits for a symbol at (path, 1-based line, 0-based character) without modifying files.", json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "line": { "type": "integer" },
                    "character": { "type": "integer" },
                    "newName": { "type": "string" }
                },
                "required": ["path", "line", "character", "newName"]
            })),
        ]
    }

    pub fn is_lsp_tool(name: &str) -> bool {
        matches!(
            name,
            "lsp_diagnostics"
                | "wait_for_diagnostics"
                | "lsp_definition"
                | "lsp_references"
                | "lsp_hover"
                | "lsp_document_symbols"
                | "lsp_workspace_symbols"
                | "lsp_completion"
                | "lsp_code_actions"
                | "lsp_format"
                | "lsp_rename"
        )
    }

    async fn ensure_session(
        &self,
        def: &LspServerDef,
        root: PathBuf,
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Result<Arc<LspSession>, String> {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err("LSP request cancelled".into());
        }
        let key = (def.id.clone(), root.clone());
        let existing = {
            let guard = self.sessions.lock().await;
            guard.get(&key).cloned()
        };
        if let Some(sess) = existing {
            if sess.is_alive().await {
                return Ok(sess);
            }
        }

        let slot_lock = {
            let mut locks = self.slot_locks.lock().await;
            Arc::clone(
                locks
                    .entry(key.clone())
                    .or_insert_with(|| Arc::new(Mutex::new(()))),
            )
        };
        let _slot_guard = slot_lock.lock().await;
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err("LSP request cancelled".into());
        }

        let recheck = {
            let guard = self.sessions.lock().await;
            guard.get(&key).cloned()
        };
        if let Some(sess) = recheck {
            if sess.is_alive().await {
                return Ok(sess);
            }
            {
                let mut guard = self.sessions.lock().await;
                guard.remove(&key);
            }
            sess.terminate().await;
        }

        let failures = self
            .restart_counts
            .lock()
            .await
            .get(&key)
            .copied()
            .unwrap_or(0);
        if failures >= MAX_CONSECUTIVE_RESTARTS {
            let msg = format!(
                "LSP server '{}' exceeded {MAX_CONSECUTIVE_RESTARTS} consecutive startup/crash failures; run `champ lsp doctor` for diagnostics",
                def.id
            );
            self.errors.lock().await.insert(def.id.clone(), msg.clone());
            return Err(msg);
        }
        if failures > 0 {
            let backoff_ms = 50u64.saturating_mul(1u64 << (failures - 1)).min(500);
            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
        }

        match LspSession::start_with_cancel(def.clone(), root, cancel).await {
            Ok(sess) => {
                self.restart_counts.lock().await.remove(&key);
                {
                    let mut guard = self.sessions.lock().await;
                    guard.insert(key, Arc::clone(&sess));
                }
                {
                    let mut errs = self.errors.lock().await;
                    errs.remove(&def.id);
                }
                Ok(sess)
            }
            Err(e) => {
                {
                    let mut rc = self.restart_counts.lock().await;
                    *rc.entry(key).or_insert(0) += 1;
                }
                self.errors.lock().await.insert(def.id.clone(), e.clone());
                Err(e)
            }
        }
    }

    async fn session_for_file(
        &self,
        rel: &str,
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Result<(Arc<LspSession>, PathBuf, String), String> {
        let abs = crate::agent::tools::resolve_in_workspace(&self.workspace, rel)?;
        let def = pick_server_for_path(&self.defs, rel)
            .cloned()
            .ok_or_else(|| format!("no LSP server configured for {rel}"))?;
        let root = find_project_root(&self.workspace, &abs, &def.root_patterns);
        let sess = self.ensure_session(&def, root, cancel).await?;
        Ok((sess, abs, def.id))
    }

    fn discover_workspace_targets(&self) -> WorkspaceDiscovery {
        const SKIP_DIRS: &[&str] = &[
            ".git",
            "node_modules",
            "target",
            ".champ",
            "dist",
            "build",
            "__pycache__",
            ".venv",
            ".next",
            "coverage",
        ];

        let ws_canon = self
            .workspace
            .canonicalize()
            .unwrap_or_else(|_| self.workspace.clone());
        let mut grouped: HashMap<SessionKey, WorkspaceTarget> = HashMap::new();
        let mut order: Vec<SessionKey> = Vec::new();
        let max_files: Option<usize> = match std::env::var("CHAMP_LSP_MAX_DISCOVER_FILES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
        {
            Some(0) => None,
            Some(n) => Some(n),
            None => Some(500),
        };
        let mut discovered_files = 0usize;
        let mut truncated_files = 0usize;

        let walker = WalkDir::new(&ws_canon).into_iter().filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_dir() {
                let name = entry.file_name().to_string_lossy();
                return !SKIP_DIRS.iter().any(|d| *d == name);
            }
            true
        });

        for entry in walker.flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let abs = entry.path().to_path_buf();
            let Ok(rel_path) = abs.strip_prefix(&ws_canon) else {
                continue;
            };
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            if let Some(def) = pick_server_for_path(&self.defs, &rel) {
                if max_files.is_some_and(|cap| discovered_files >= cap) {
                    truncated_files += 1;
                    continue;
                }
                let root = find_project_root(&ws_canon, &abs, &def.root_patterns);
                let key = (def.id.clone(), root.clone());
                let bucket = grouped.entry(key.clone()).or_insert_with(|| {
                    order.push(key);
                    WorkspaceTarget {
                        def: def.clone(),
                        root,
                        files: Vec::new(),
                    }
                });
                bucket.files.push((abs, rel));
                discovered_files += 1;
            }
        }

        if order.is_empty() {
            for def in &self.defs {
                if def
                    .root_patterns
                    .iter()
                    .any(|pat| ws_canon.join(pat).exists())
                {
                    let root = find_project_root(&ws_canon, &ws_canon, &def.root_patterns);
                    let key = (def.id.clone(), root.clone());
                    grouped.entry(key.clone()).or_insert_with(|| {
                        order.push(key);
                        WorkspaceTarget {
                            def: def.clone(),
                            root,
                            files: Vec::new(),
                        }
                    });
                }
            }
        }

        if order.is_empty() && self.has_custom_config {
            if let Some(def) = self.defs.first() {
                let root = find_project_root(&ws_canon, &ws_canon, &def.root_patterns);
                let key = (def.id.clone(), root.clone());
                grouped.insert(
                    key.clone(),
                    WorkspaceTarget {
                        def: def.clone(),
                        root,
                        files: Vec::new(),
                    },
                );
                order.push(key);
            }
        }

        let targets = order
            .into_iter()
            .filter_map(|k| grouped.remove(&k))
            .collect();
        WorkspaceDiscovery {
            targets,
            truncated_files,
        }
    }

    async fn sync_workspace_files(
        sess: &Arc<LspSession>,
        files: &[(PathBuf, String)],
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Result<(), String> {
        let mut to_wait = Vec::new();
        for (abs, rel) in files {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return Err("LSP request cancelled".into());
            }
            if let Ok(s) = sess.sync_document(abs, rel).await {
                if s.changed {
                    to_wait.push(s);
                } else {
                    let (fresh, _, _) = sess.diagnostics_snapshot(&s.key, s.synced_gen).await;
                    if !fresh {
                        to_wait.push(s);
                    }
                }
            }
        }
        if to_wait.is_empty() {
            return Ok(());
        }
        let mut rx = sess.diag_rx.clone();
        let deadline =
            tokio::time::Instant::now() + Duration::from_millis(DIAGNOSTICS_QUICK_WAIT_MS);
        loop {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return Err("LSP request cancelled".into());
            }
            rx.borrow_and_update();
            let mut all_fresh = true;
            for s in &to_wait {
                let (fresh, _, _) = sess.diagnostics_snapshot(&s.key, s.synced_gen).await;
                if !fresh {
                    all_fresh = false;
                    break;
                }
            }
            if all_fresh || tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::select! {
                biased;
                _ = async {
                    match cancel {
                        Some(c) => c.cancelled().await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    return Err("LSP request cancelled".into());
                }
                res = rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {
                    break;
                }
            }
        }
        Ok(())
    }

    async fn ensure_workspace_sessions(
        &self,
        sync_files: bool,
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Result<(Vec<Arc<LspSession>>, usize), String> {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err("LSP request cancelled".into());
        }
        let discovery = self.discover_workspace_targets();
        let existing: Vec<(SessionKey, Arc<LspSession>)> = {
            let guard = self.sessions.lock().await;
            guard
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let mut active_by_key: HashMap<SessionKey, Arc<LspSession>> = HashMap::new();
        for (key, sess) in existing {
            if sess.is_alive().await {
                active_by_key.insert(key, sess);
            }
        }
        if discovery.targets.is_empty() {
            return Ok((
                active_by_key.into_values().collect(),
                discovery.truncated_files,
            ));
        }

        let mut sessions_out = Vec::new();
        let mut seen_keys = HashSet::new();
        let mut first_err: Option<String> = None;
        for WorkspaceTarget { def, root, files } in discovery.targets {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return Err("LSP request cancelled".into());
            }
            let key = (def.id.clone(), root.clone());
            seen_keys.insert(key.clone());
            let sess_res = if let Some(existing_sess) = active_by_key.get(&key) {
                Ok(Arc::clone(existing_sess))
            } else {
                self.ensure_session(&def, root, cancel).await
            };
            match sess_res {
                Ok(sess) => {
                    if sync_files {
                        Self::sync_workspace_files(&sess, &files, cancel).await?;
                    }
                    sessions_out.push(sess);
                }
                Err(e) => {
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return Err(e);
                    }
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }

        for (key, sess) in active_by_key {
            if !seen_keys.contains(&key) {
                sessions_out.push(sess);
            }
        }

        if sessions_out.is_empty() {
            if let Some(err) = first_err {
                return Err(err);
            }
        }
        Ok((sessions_out, discovery.truncated_files))
    }

    pub async fn execute_tool(
        &self,
        name: &str,
        args: &Value,
    ) -> crate::error::ChampResult<String> {
        self.execute_tool_with_cancel(name, args, None).await
    }

    pub async fn execute_tool_with_cancel(
        &self,
        name: &str,
        args: &Value,
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> crate::error::ChampResult<String> {
        self.execute_tool_with_cancel_inner(name, args, cancel)
            .await
            .map_err(|msg| {
                if msg.to_ascii_lowercase().contains("cancelled") {
                    crate::error::ChampError::Cancelled
                } else {
                    crate::error::ChampError::lsp(name, msg)
                }
            })
    }

    async fn execute_tool_with_cancel_inner(
        &self,
        name: &str,
        args: &Value,
        cancel: Option<&crate::cancel::CancelHandle>,
    ) -> Result<String, String> {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err("LSP request cancelled".into());
        }
        if !self.enabled {
            return Err("LSP is disabled by configuration (enabled: false)".into());
        }
        match name {
            "lsp_diagnostics" => {
                let path_opt = args.get("path").and_then(|v| v.as_str());
                let sev_filter = args.get("severity").and_then(|v| v.as_str());
                if let Some(rel) = path_opt {
                    let (sess, abs, _) = self.session_for_file(rel, cancel).await?;
                    let sync = sess.sync_document(&abs, rel).await?;
                    if let Some((uri, list)) = sess
                        .pull_document_diagnostics(&sync.key, &sync.uri, sync.synced_gen, cancel)
                        .await?
                    {
                        return Ok(format_diagnostics(
                            &self.workspace,
                            &[(uri, list)],
                            sev_filter,
                        ));
                    }
                    let mut rx = sess.diag_rx.clone();
                    let quick_deadline = tokio::time::Instant::now()
                        + Duration::from_millis(DIAGNOSTICS_QUICK_WAIT_MS);
                    const VERSIONLESS_SETTLE: Duration = Duration::from_millis(180);
                    const COALESCED_SETTLE: Duration = Duration::from_millis(400);
                    loop {
                        if cancel.is_some_and(|c| c.is_cancelled()) {
                            return Err("LSP request cancelled".into());
                        }
                        rx.borrow_and_update();
                        let _ = sess
                            .maybe_promote_coalesced(&sync.key, sync.synced_gen, COALESCED_SETTLE)
                            .await;
                        let (fresh, uri, list) =
                            sess.diagnostics_snapshot(&sync.key, sync.synced_gen).await;
                        if fresh {
                            if let Some(rem) = sess
                                .needs_versionless_settle(&sync.key, VERSIONLESS_SETTLE)
                                .await
                            {
                                let settle_until =
                                    (tokio::time::Instant::now() + rem).min(quick_deadline);
                                if settle_until > tokio::time::Instant::now() {
                                    tokio::select! {
                                        biased;
                                        _ = async {
                                            match cancel {
                                                Some(c) => c.cancelled().await,
                                                None => std::future::pending::<()>().await,
                                            }
                                        } => {
                                            return Err("LSP request cancelled".into());
                                        }
                                        _ = rx.changed() => {
                                            continue;
                                        }
                                        _ = tokio::time::sleep_until(settle_until) => {
                                            let (_, u2, l2) = sess
                                                .diagnostics_snapshot(&sync.key, sync.synced_gen)
                                                .await;
                                            return Ok(format_diagnostics(
                                                &self.workspace,
                                                &[(u2, l2)],
                                                sev_filter,
                                            ));
                                        }
                                    }
                                }
                            }
                            return Ok(format_diagnostics(
                                &self.workspace,
                                &[(uri, list)],
                                sev_filter,
                            ));
                        }
                        if tokio::time::Instant::now() >= quick_deadline {
                            return Ok(format!(
                                "Diagnostics pending for {rel} (no publishDiagnostics received within {DIAGNOSTICS_QUICK_WAIT_MS}ms; use wait_for_diagnostics).\n"
                            ));
                        }
                        let next_poll = (tokio::time::Instant::now() + Duration::from_millis(100))
                            .min(quick_deadline);
                        tokio::select! {
                            biased;
                            _ = async {
                                match cancel {
                                    Some(c) => c.cancelled().await,
                                    None => std::future::pending::<()>().await,
                                }
                            } => {
                                return Err("LSP request cancelled".into());
                            }
                            res = rx.changed() => {
                                if res.is_err() {
                                    return Ok(format!(
                                        "Diagnostics pending for {rel} (LSP closed before publishDiagnostics).\n"
                                    ));
                                }
                            }
                            _ = tokio::time::sleep_until(next_poll) => {}
                        }
                    }
                }

                let (sessions, truncated_files) =
                    self.ensure_workspace_sessions(true, cancel).await?;
                let mut pairs = Vec::new();
                let mut pending_files = Vec::new();
                for sess in sessions {
                    let state = sess.diag_state.lock().await;
                    for (key, rec) in &state.diagnostics {
                        let uri = if rec.uri.is_empty() {
                            key.clone()
                        } else {
                            rec.uri.clone()
                        };
                        if rec.stale {
                            pending_files.push(uri_to_rel(&self.workspace, &uri));
                        }
                        if !rec.diagnostics.is_empty() {
                            pairs.push((uri, rec.diagnostics.clone()));
                        }
                    }
                }
                pending_files.sort();
                pending_files.dedup();
                let mut out = if pairs.is_empty() && !pending_files.is_empty() {
                    format!(
                        "Diagnostics pending for {} (no publishDiagnostics received yet; use wait_for_diagnostics).\n",
                        pending_files.join(", ")
                    )
                } else {
                    let mut body = format_diagnostics(&self.workspace, &pairs, sev_filter);
                    if !pending_files.is_empty() {
                        body.push_str(&format!(
                            "Diagnostics pending for {} (partial results; use wait_for_diagnostics for pending files).\n",
                            pending_files.join(", ")
                        ));
                    }
                    body
                };
                if truncated_files > 0 {
                    out.push_str(&format!(
                        "Note: workspace scan omitted {truncated_files} additional file(s) due to safety cap; pass path=\"...\" for specific files.\n"
                    ));
                }
                Ok(out)
            }
            "wait_for_diagnostics" => {
                let rel = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or("missing arg path")?;
                let timeout_ms = args
                    .get("timeoutMs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(3_000)
                    .min(15_000);
                let stable_ms = args.get("stableMs").and_then(|v| v.as_u64()).unwrap_or(350);
                let (sess, abs, _) = self.session_for_file(rel, cancel).await?;
                let sync = sess.sync_document(&abs, rel).await?;
                if let Some((uri, list)) = sess
                    .pull_document_diagnostics(&sync.key, &sync.uri, sync.synced_gen, cancel)
                    .await?
                {
                    return Ok(format_diagnostics(&self.workspace, &[(uri, list)], None));
                }
                let mut rx = sess.diag_rx.clone();
                let start = tokio::time::Instant::now();
                let deadline = start + Duration::from_millis(timeout_ms);
                const COALESCED_SETTLE: Duration = Duration::from_millis(400);

                // Phase 1: wait until diagnostics have been published at least once since sync_document.
                let (mut last_uri, mut last_diags) = loop {
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return Err("LSP request cancelled".into());
                    }
                    rx.borrow_and_update();
                    let _ = sess
                        .maybe_promote_coalesced(&sync.key, sync.synced_gen, COALESCED_SETTLE)
                        .await;
                    let (fresh, uri, current) =
                        sess.diagnostics_snapshot(&sync.key, sync.synced_gen).await;
                    if fresh {
                        break (uri, current);
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Ok(format!(
                            "Timed out waiting for diagnostics for {rel} after {timeout_ms}ms (no publishDiagnostics received since sync).\n"
                        ));
                    }
                    let next_poll =
                        (tokio::time::Instant::now() + Duration::from_millis(100)).min(deadline);
                    tokio::select! {
                        biased;
                        _ = async {
                            match cancel {
                                Some(c) => c.cancelled().await,
                                None => std::future::pending::<()>().await,
                            }
                        } => {
                            return Err("LSP request cancelled".into());
                        }
                        res = rx.changed() => {
                            if res.is_err() {
                                return Ok(format!(
                                    "LSP closed before publishing diagnostics for {rel}.\n"
                                ));
                            }
                        }
                        _ = tokio::time::sleep_until(next_poll) => {}
                    }
                };

                // Phase 2: apply stable_ms debouncing after first post-sync publication.
                let mut last_snap = serde_json::to_string(&last_diags).unwrap_or_default();
                let mut last_change = tokio::time::Instant::now();
                loop {
                    if cancel.is_some_and(|c| c.is_cancelled()) {
                        return Err("LSP request cancelled".into());
                    }
                    let settle_at = (last_change + Duration::from_millis(stable_ms)).min(deadline);
                    if tokio::time::Instant::now() >= settle_at {
                        return Ok(format_diagnostics(
                            &self.workspace,
                            &[(last_uri, last_diags)],
                            None,
                        ));
                    }
                    tokio::select! {
                        biased;
                        _ = async {
                            match cancel {
                                Some(c) => c.cancelled().await,
                                None => std::future::pending::<()>().await,
                            }
                        } => {
                            return Err("LSP request cancelled".into());
                        }
                        res = rx.changed() => {
                            if res.is_err() {
                                return Ok(format_diagnostics(&self.workspace, &[(last_uri, last_diags)], None));
                            }
                            rx.borrow_and_update();
                            let (fresh, uri, current) = sess.diagnostics_snapshot(&sync.key, sync.synced_gen).await;
                            if !fresh {
                                last_change = tokio::time::Instant::now();
                                continue;
                            }
                            let serialized = serde_json::to_string(&current).unwrap_or_default();
                            last_uri = uri;
                            last_diags = current;
                            if serialized != last_snap {
                                last_snap = serialized;
                                last_change = tokio::time::Instant::now();
                            }
                        }
                        _ = tokio::time::sleep_until(settle_at) => {
                            let (fresh, uri, current) = sess.diagnostics_snapshot(&sync.key, sync.synced_gen).await;
                            if fresh {
                                return Ok(format_diagnostics(&self.workspace, &[(uri, current)], None));
                            }
                            if tokio::time::Instant::now() >= deadline {
                                return Ok(format_diagnostics(&self.workspace, &[(last_uri, last_diags)], None));
                            }
                            last_change = tokio::time::Instant::now();
                        }
                    }
                }
            }
            "lsp_definition" | "lsp_references" | "lsp_hover" => {
                let rel = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or("missing path")?;
                let line1 = args
                    .get("line")
                    .and_then(|v| v.as_u64())
                    .ok_or("missing line")?;
                let ch = args
                    .get("character")
                    .and_then(|v| v.as_u64())
                    .ok_or("missing character")?;
                let (sess, abs, _) = self.session_for_file(rel, cancel).await?;
                let sync = sess.sync_document(&abs, rel).await?;
                let pos = json!({ "line": line1.saturating_sub(1), "character": ch });
                match name {
                    "lsp_definition" => {
                        let res = sess
                            .request_with_cancel(
                                "textDocument/definition",
                                json!({ "textDocument": { "uri": sync.uri }, "position": pos }),
                                cancel,
                            )
                            .await?;
                        Ok(format_locations(&self.workspace, &res))
                    }
                    "lsp_references" => {
                        let incl = args
                            .get("includeDeclaration")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        let res = sess
                            .request_with_cancel(
                                "textDocument/references",
                                json!({
                                    "textDocument": { "uri": sync.uri },
                                    "position": pos,
                                    "context": { "includeDeclaration": incl }
                                }),
                                cancel,
                            )
                            .await?;
                        Ok(format_locations(&self.workspace, &res))
                    }
                    _ => {
                        let res = sess
                            .request_with_cancel(
                                "textDocument/hover",
                                json!({ "textDocument": { "uri": sync.uri }, "position": pos }),
                                cancel,
                            )
                            .await?;
                        Ok(format_hover(&res))
                    }
                }
            }
            "lsp_document_symbols" => {
                let rel = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or("missing path")?;
                let (sess, abs, _) = self.session_for_file(rel, cancel).await?;
                let sync = sess.sync_document(&abs, rel).await?;
                let res = sess
                    .request_with_cancel(
                        "textDocument/documentSymbol",
                        json!({ "textDocument": { "uri": sync.uri } }),
                        cancel,
                    )
                    .await?;
                Ok(format_symbols(&res))
            }
            "lsp_completion" | "lsp_code_actions" | "lsp_rename" => {
                let rel = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or("missing path")?;
                let line1 = args
                    .get("line")
                    .and_then(|v| v.as_u64())
                    .ok_or("missing line")?;
                let ch = args
                    .get("character")
                    .and_then(|v| v.as_u64())
                    .ok_or("missing character")?;
                let (sess, abs, _) = self.session_for_file(rel, cancel).await?;
                let sync = sess.sync_document(&abs, rel).await?;
                let pos = json!({ "line": line1.saturating_sub(1), "character": ch });
                match name {
                    "lsp_completion" => {
                        let res = sess
                            .request_with_cancel(
                                "textDocument/completion",
                                json!({ "textDocument": { "uri": sync.uri }, "position": pos }),
                                cancel,
                            )
                            .await?;
                        Ok(format_completions(&res))
                    }
                    "lsp_code_actions" => {
                        let end_line1 = args
                            .get("endLine")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(line1);
                        let end_ch = args
                            .get("endCharacter")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(ch);
                        let start_l0 = line1.saturating_sub(1);
                        let end_l0 = end_line1.saturating_sub(1);
                        let range = json!({
                            "start": pos,
                            "end": { "line": end_l0, "character": end_ch }
                        });
                        let cached_diags = sess
                            .diagnostics_for_range(&sync.key, start_l0, end_l0)
                            .await;
                        let res = sess
                            .request_with_cancel(
                                "textDocument/codeAction",
                                json!({
                                    "textDocument": { "uri": sync.uri },
                                    "range": range,
                                    "context": { "diagnostics": cached_diags }
                                }),
                                cancel,
                            )
                            .await?;
                        Ok(format_code_actions(&res))
                    }
                    _ => {
                        let new_name = args
                            .get("newName")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .ok_or("missing newName")?;
                        let res = sess
                            .request_with_cancel(
                                "textDocument/rename",
                                json!({
                                    "textDocument": { "uri": sync.uri },
                                    "position": pos,
                                    "newName": new_name
                                }),
                                cancel,
                            )
                            .await?;
                        Ok(format_workspace_edit(&self.workspace, &res))
                    }
                }
            }
            "lsp_format" => {
                let rel = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or("missing path")?;
                let tab_size = args.get("tabSize").and_then(|v| v.as_u64()).unwrap_or(4);
                let insert_spaces = args
                    .get("insertSpaces")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let (sess, abs, _) = self.session_for_file(rel, cancel).await?;
                let sync = sess.sync_document(&abs, rel).await?;
                let res = sess
                    .request_with_cancel(
                        "textDocument/formatting",
                        json!({
                            "textDocument": { "uri": sync.uri },
                            "options": { "tabSize": tab_size, "insertSpaces": insert_spaces }
                        }),
                        cancel,
                    )
                    .await?;
                Ok(format_text_edits(rel, &res))
            }
            "lsp_workspace_symbols" => {
                let query = args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .ok_or("missing query")?;
                if let Some(rel) = args.get("path").and_then(|v| v.as_str()) {
                    let (sess, _, _) = self.session_for_file(rel, cancel).await?;
                    let res = sess
                        .request_with_cancel("workspace/symbol", json!({ "query": query }), cancel)
                        .await?;
                    return Ok(format_symbols(&res));
                }
                let (sessions, _) = self.ensure_workspace_sessions(false, cancel).await?;
                if sessions.is_empty() {
                    return Ok("No matching language server found for workspace.\n".into());
                }
                let mut combined = Vec::new();
                let mut errors = Vec::new();
                for sess in sessions {
                    match sess
                        .request_with_cancel("workspace/symbol", json!({ "query": query }), cancel)
                        .await
                    {
                        Ok(res) => {
                            if let Some(arr) = res.as_array() {
                                combined.extend(arr.iter().cloned());
                            }
                        }
                        Err(e) => {
                            if cancel.is_some_and(|c| c.is_cancelled()) {
                                return Err(e);
                            }
                            errors.push(format!("{}: {e}", sess.def.id));
                        }
                    }
                }
                if combined.is_empty() && !errors.is_empty() {
                    return Err(format!(
                        "LSP workspace/symbol failed: {}",
                        errors.join("; ")
                    ));
                }
                let mut out = format_symbols(&Value::Array(combined));
                if !errors.is_empty() {
                    out.push_str(&format!(
                        "Warning: some LSP servers failed during workspace/symbol: {}\n",
                        errors.join("; ")
                    ));
                }
                Ok(out)
            }
            other => Err(format!("unknown LSP tool: {other}")),
        }
    }

    pub async fn statuses(&self) -> Vec<LspServerStatus> {
        let sessions: Vec<((String, PathBuf), Arc<LspSession>)> = {
            let guard = self.sessions.lock().await;
            guard
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let errors = self.errors.lock().await.clone();
        let mut out = Vec::new();
        for def in &self.defs {
            let matching: Vec<&Arc<LspSession>> = sessions
                .iter()
                .filter(|((id, _), _)| id == &def.id)
                .map(|(_, s)| s)
                .collect();
            if let Some(sess) = matching.first().copied() {
                let mut any_alive = false;
                let mut diag_count = 0usize;
                for s in &matching {
                    if s.is_alive().await {
                        any_alive = true;
                    }
                    diag_count += s.diag_state.lock().await.diagnostics.len();
                }
                let err = if any_alive {
                    None
                } else {
                    errors.get(&def.id).cloned()
                };
                let state = if any_alive {
                    LspServerState::Ready
                } else if err.is_some() {
                    LspServerState::Unhealthy
                } else {
                    LspServerState::Stopped
                };
                out.push(LspServerStatus {
                    id: def.id.clone(),
                    command: def.command.clone(),
                    running: any_alive,
                    state,
                    root: Some(sess.root.display().to_string()),
                    diagnostics_files: diag_count,
                    error: err,
                });
            } else {
                out.push(LspServerDefStatus::from_def(
                    def,
                    errors.get(&def.id).cloned(),
                ));
            }
        }
        out
    }

    /// Return a lightweight, non-blocking snapshot of current cached LSP diagnostics
    /// across active sessions without spawning new servers.
    pub async fn diagnostics_snapshot_all(&self) -> LspDiagnosticsSnapshot {
        let sessions: Vec<((String, PathBuf), Arc<LspSession>)> = {
            let guard = self.sessions.lock().await;
            guard
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let errors = self.errors.lock().await.clone();

        let mut items = Vec::new();
        let mut any_pending = false;
        let mut any_stale = false;

        for ((server_id, _), sess) in &sessions {
            let state = sess.diag_state.lock().await;
            for doc in state.docs.values() {
                if doc.sync_in_progress || doc.pending_publishes > 0 {
                    any_pending = true;
                }
            }
            for (key, rec) in &state.diagnostics {
                if rec.stale {
                    any_stale = true;
                }
                let uri = if rec.uri.is_empty() {
                    key.as_str()
                } else {
                    rec.uri.as_str()
                };
                let rel = uri_to_rel(&self.workspace, uri);
                for d in &rec.diagnostics {
                    let sev = LspDiagnosticSeverity::from_lsp_code(
                        d.get("severity").and_then(|v| v.as_u64()).unwrap_or(1),
                    );
                    let line = d
                        .get("range")
                        .and_then(|r| r.get("start"))
                        .and_then(|s| s.get("line"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                        .saturating_add(1) as u32;
                    let column = d
                        .get("range")
                        .and_then(|r| r.get("start"))
                        .and_then(|s| s.get("character"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                        .saturating_add(1) as u32;
                    let message = d
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    items.push(LspDiagnosticEntry {
                        file: rel.clone(),
                        line,
                        column,
                        severity: sev,
                        message,
                        server_id: Some(server_id.clone()),
                    });
                }
            }
        }

        items.sort_by(|a, b| {
            a.severity
                .cmp(&b.severity)
                .then_with(|| a.file.cmp(&b.file))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.column.cmp(&b.column))
                .then_with(|| a.message.cmp(&b.message))
        });

        let total_count = items.len();
        let status = if !errors.is_empty() {
            let mut errs: Vec<String> = errors
                .iter()
                .map(|(id, msg)| format!("{id}: {msg}"))
                .collect();
            errs.sort();
            LspDiagnosticsStatus::ServerError {
                message: errs.join("; "),
            }
        } else if any_stale {
            LspDiagnosticsStatus::Stale
        } else if any_pending && items.is_empty() {
            LspDiagnosticsStatus::Loading
        } else if items.is_empty() {
            LspDiagnosticsStatus::Empty
        } else {
            LspDiagnosticsStatus::Ready
        };

        LspDiagnosticsSnapshot {
            status,
            items,
            total_count,
        }
    }

    pub async fn shutdown(&self) {
        let drained: Vec<Arc<LspSession>> = {
            let mut guard = self.sessions.lock().await;
            guard.drain().map(|(_, s)| s).collect()
        };
        for sess in drained {
            sess.shutdown_cleanly().await;
        }
    }
}

struct LspServerDefStatus;
impl LspServerDefStatus {
    fn from_def(def: &LspServerDef, error: Option<String>) -> LspServerStatus {
        let state = if error.is_some() {
            LspServerState::Unhealthy
        } else {
            LspServerState::Stopped
        };
        LspServerStatus {
            id: def.id.clone(),
            command: def.command.clone(),
            running: false,
            state,
            root: None,
            diagnostics_files: 0,
            error,
        }
    }
}

fn lsp_tool(name: &str, description: &str, parameters: Value) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": parameters
        }
    })
}

fn severity_label(code: u64) -> &'static str {
    match code {
        1 => "error",
        2 => "warning",
        3 => "information",
        4 => "hint",
        _ => "unknown",
    }
}

fn format_diagnostics(
    workspace: &Path,
    items: &[(String, Vec<Value>)],
    sev_filter: Option<&str>,
) -> String {
    let mut lines = Vec::new();
    for (uri, diags) in items {
        let rel = uri_to_rel(workspace, uri);
        for d in diags {
            let sev = severity_label(d.get("severity").and_then(|v| v.as_u64()).unwrap_or(1));
            if let Some(f) = sev_filter {
                if !sev.eq_ignore_ascii_case(f) {
                    continue;
                }
            }
            let line = d
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get("line"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                + 1;
            let col = d
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get("character"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let msg = d.get("message").and_then(|v| v.as_str()).unwrap_or("");
            lines.push(format!("{rel}:{line}:{col} [{sev}] {msg}"));
        }
    }
    if lines.is_empty() {
        "No diagnostics.\n".into()
    } else {
        lines.join("\n") + "\n"
    }
}

fn format_locations(workspace: &Path, res: &Value) -> String {
    let arr: Vec<&Value> = if let Some(a) = res.as_array() {
        a.iter().collect()
    } else if res.is_object() {
        vec![res]
    } else {
        Vec::new()
    };
    let mut lines = Vec::new();
    for item in arr {
        let uri = item
            .get("uri")
            .or_else(|| item.get("targetUri"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let range = item
            .get("range")
            .or_else(|| item.get("targetSelectionRange"))
            .or_else(|| item.get("targetRange"));
        let line = range
            .and_then(|r| r.get("start"))
            .and_then(|s| s.get("line"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            + 1;
        let col = range
            .and_then(|r| r.get("start"))
            .and_then(|s| s.get("character"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if !uri.is_empty() {
            lines.push(format!("{}:{line}:{col}", uri_to_rel(workspace, uri)));
        }
    }
    if lines.is_empty() {
        "No locations found.\n".into()
    } else {
        lines.join("\n") + "\n"
    }
}

fn format_hover(res: &Value) -> String {
    if res.is_null() {
        return "No hover info.\n".into();
    }
    let contents = &res["contents"];
    if let Some(s) = contents.as_str() {
        return format!("{s}\n");
    }
    if let Some(s) = contents.get("value").and_then(|v| v.as_str()) {
        return format!("{s}\n");
    }
    if let Some(arr) = contents.as_array() {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|x| {
                x.as_str().map(|s| s.to_string()).or_else(|| {
                    x.get("value")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
            })
            .collect();
        if !parts.is_empty() {
            return parts.join("\n") + "\n";
        }
    }
    format!("{res}\n")
}

fn collect_symbols_recursive(
    items: &[Value],
    depth: usize,
    lines: &mut Vec<String>,
    max_lines: usize,
) {
    for item in items {
        if lines.len() >= max_lines {
            return;
        }
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let kind = item.get("kind").and_then(|v| v.as_u64()).unwrap_or(0);
        let line = item
            .get("location")
            .and_then(|l| l.get("range"))
            .or_else(|| item.get("selectionRange"))
            .or_else(|| item.get("range"))
            .and_then(|r| r.get("start"))
            .and_then(|s| s.get("line"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            + 1;
        let indent = "  ".repeat(depth);
        lines.push(format!("{indent}{name}\tkind={kind}\tline={line}"));
        if let Some(children) = item.get("children").and_then(|v| v.as_array()) {
            collect_symbols_recursive(children, depth + 1, lines, max_lines);
        }
    }
}

fn format_completions(res: &Value) -> String {
    let items = if let Some(arr) = res.as_array() {
        arr
    } else if let Some(arr) = res.get("items").and_then(|v| v.as_array()) {
        arr
    } else {
        return "No completions.".into();
    };
    if items.is_empty() {
        return "No completions.".into();
    }
    const MAX_ITEMS: usize = 50;
    let mut lines = Vec::new();
    for item in items.iter().take(MAX_ITEMS) {
        let label = item.get("label").and_then(|v| v.as_str()).unwrap_or("");
        if label.is_empty() {
            continue;
        }
        let detail = item
            .get("detail")
            .and_then(|v| v.as_str())
            .filter(|d| !d.trim().is_empty())
            .map(|d| format!(" — {d}"))
            .unwrap_or_default();
        lines.push(format!("- {label}{detail}"));
    }
    if items.len() > MAX_ITEMS {
        lines.push(format!("... and {} more", items.len() - MAX_ITEMS));
    }
    if lines.is_empty() {
        "No completions.".into()
    } else {
        lines.join("\n")
    }
}

fn format_code_actions(res: &Value) -> String {
    let Some(arr) = res.as_array() else {
        return "No code actions.".into();
    };
    if arr.is_empty() {
        return "No code actions.".into();
    }
    const MAX_ACTIONS: usize = 30;
    let mut lines = Vec::new();
    for action in arr.iter().take(MAX_ACTIONS) {
        let title = action.get("title").and_then(|v| v.as_str()).unwrap_or("");
        if title.is_empty() {
            continue;
        }
        let kind = action
            .get("kind")
            .and_then(|v| v.as_str())
            .filter(|k| !k.trim().is_empty())
            .map(|k| format!(" [{k}]"))
            .unwrap_or_default();
        lines.push(format!("- {title}{kind}"));
    }
    if arr.len() > MAX_ACTIONS {
        lines.push(format!("... and {} more", arr.len() - MAX_ACTIONS));
    }
    if lines.is_empty() {
        "No code actions.".into()
    } else {
        lines.join("\n")
    }
}

fn format_text_edits(path: &str, res: &Value) -> String {
    let Some(arr) = res.as_array() else {
        return format!("No formatting edits for {path}.");
    };
    if arr.is_empty() {
        return format!("No formatting edits for {path}.");
    }
    const MAX_EDITS: usize = 40;
    let mut lines = vec![format!(
        "Formatting preview for {path} ({} edit(s)):",
        arr.len()
    )];
    for edit in arr.iter().take(MAX_EDITS) {
        let start_line = edit
            .pointer("/range/start/line")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            + 1;
        let end_line = edit
            .pointer("/range/end/line")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            + 1;
        let new_text = edit
            .get("newText")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .replace('\r', "\\r")
            .replace('\n', "\\n");
        let preview: String = new_text.chars().take(80).collect();
        lines.push(format!("- L{start_line}-L{end_line}: `{preview}`"));
    }
    if arr.len() > MAX_EDITS {
        lines.push(format!("... and {} more edit(s)", arr.len() - MAX_EDITS));
    }
    lines.join("\n")
}

fn format_workspace_edit(workspace: &Path, res: &Value) -> String {
    if res.is_null() {
        return "No rename edits proposed.".into();
    }
    let mut lines = Vec::new();
    if let Some(changes) = res.get("changes").and_then(|v| v.as_object()) {
        for (uri, edits) in changes {
            let rel = uri_to_rel(workspace, uri);
            let count = edits.as_array().map(|a| a.len()).unwrap_or(0);
            lines.push(format!("- {rel}: {count} edit(s)"));
        }
    }
    if let Some(doc_changes) = res.get("documentChanges").and_then(|v| v.as_array()) {
        for dc in doc_changes {
            if let Some(kind) = dc.get("kind").and_then(|v| v.as_str()) {
                match kind {
                    "rename" => {
                        let old_rel = dc
                            .get("oldUri")
                            .and_then(|v| v.as_str())
                            .map(|u| uri_to_rel(workspace, u))
                            .unwrap_or_default();
                        let new_rel = dc
                            .get("newUri")
                            .and_then(|v| v.as_str())
                            .map(|u| uri_to_rel(workspace, u))
                            .unwrap_or_default();
                        lines.push(format!("- rename file: {old_rel} -> {new_rel}"));
                    }
                    "create" | "delete" => {
                        let rel = dc
                            .get("uri")
                            .and_then(|v| v.as_str())
                            .map(|u| uri_to_rel(workspace, u))
                            .unwrap_or_default();
                        lines.push(format!("- {kind} file: {rel}"));
                    }
                    _ => {}
                }
                continue;
            }
            let uri = dc
                .pointer("/textDocument/uri")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !uri.is_empty() {
                let rel = uri_to_rel(workspace, uri);
                let count = dc
                    .get("edits")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                lines.push(format!("- {rel}: {count} edit(s)"));
            }
        }
    }
    if lines.is_empty() {
        "No rename edits proposed.".into()
    } else {
        format!(
            "Rename preview (read-only, apply via edit_file):\n{}",
            lines.join("\n")
        )
    }
}

fn format_symbols(res: &Value) -> String {
    let Some(arr) = res.as_array() else {
        return "No symbols found.\n".into();
    };
    let mut lines = Vec::new();
    collect_symbols_recursive(arr, 0, &mut lines, 200);
    if lines.is_empty() {
        "No symbols found.\n".into()
    } else {
        lines.join("\n") + "\n"
    }
}

pub fn run_lsp_cli(workspace: &Path, argv: &[String]) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("status");
    let mgr = LspManager::new(workspace);
    match sub {
        "status" | "list" => {
            let mut lines: Vec<String> = Vec::new();
            if !mgr.enabled {
                lines.push("LSP disabled (enabled: false)".into());
            }
            lines.extend(mgr.defs.iter().map(|d| {
                format!(
                    "{}\tcmd={}\text=[{}]",
                    d.id,
                    d.command,
                    d.file_extensions.join(", ")
                )
            }));
            for diag in mgr.config_diagnostics() {
                lines.push(format!("warning\t{diag}"));
            }
            (0, lines.join("\n") + "\n", String::new())
        }
        "diagnostics" => {
            let args = match argv.get(2) {
                Some(p) => json!({ "path": p }),
                None => json!({}),
            };
            let res = crate::runtime::block_on(async {
                let r = mgr.execute_tool("lsp_diagnostics", &args).await;
                mgr.shutdown().await;
                r
            });
            match res {
                Ok(out) => (0, out, String::new()),
                Err(e) => (e.exit_code(), String::new(), format!("error: {e}\n")),
            }
        }
        "doctor" => {
            let ws_canon = workspace
                .canonicalize()
                .unwrap_or_else(|_| workspace.to_path_buf());
            let (code, lines) = crate::runtime::block_on(async {
                let mut lines = Vec::new();
                let mut code = 0i32;
                for def in &mgr.defs {
                    let root = find_project_root(&ws_canon, &ws_canon, &def.root_patterns);
                    let probe = tokio::time::timeout(
                        Duration::from_secs(DOCTOR_PROBE_TIMEOUT_SECS),
                        LspSession::start(def.clone(), root),
                    )
                    .await;
                    match probe {
                        Ok(Ok(sess)) => {
                            let shutdown_res = tokio::time::timeout(
                                Duration::from_secs(2),
                                sess.request("shutdown", Value::Null),
                            )
                            .await;
                            let _ = sess.notify("exit", Value::Null).await;
                            sess.terminate().await;
                            match shutdown_res {
                                Ok(Ok(_)) => {
                                    lines.push(format!("ok\t{}\tinitialized+shutdown", def.id));
                                }
                                Ok(Err(e)) => {
                                    code = 1;
                                    lines.push(format!("FAIL\t{}\tshutdown: {e}", def.id));
                                }
                                Err(_) => {
                                    code = 1;
                                    lines.push(format!("FAIL\t{}\tshutdown timed out", def.id));
                                }
                            }
                        }
                        Ok(Err(e)) => {
                            code = 1;
                            lines.push(format!("FAIL\t{}\t{e}", def.id));
                        }
                        Err(_) => {
                            code = 1;
                            lines.push(format!(
                                "FAIL\t{}\tinitialize timed out ({DOCTOR_PROBE_TIMEOUT_SECS}s)",
                                def.id
                            ));
                        }
                    }
                }
                mgr.shutdown().await;
                (code, lines)
            });
            (
                code,
                format!(
                    "LSP doctor (initialize + shutdown probe)\n{}\n",
                    lines.join("\n")
                ),
                String::new(),
            )
        }
        other => (
            2,
            String::new(),
            format!("unknown lsp subcommand: {other} (expected status|diagnostics|doctor)\n"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_default_and_custom_lsp_servers() {
        let _guard = crate::security::TEST_ENV_LOCK.lock().unwrap();
        let ws = std::env::temp_dir().join(format!("champ-lsp-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        let defs = load_lsp_config(&ws);
        assert_eq!(
            pick_server_for_path(&defs, "src/main.rs").unwrap().id,
            "rust"
        );
        assert_eq!(
            pick_server_for_path(&defs, "src/app.ts").unwrap().id,
            "typescript"
        );
        fs::write(
            ws.join(".champ/lsp.json"),
            r#"{"servers":{"custom":{"command":"my-ls","args":["--stdio"],"fileExtensions":[".zig"]}}}"#,
        )
        .unwrap();
        // Untrusted repo ignores custom command in .champ/lsp.json.
        assert!(pick_server_for_path(&load_lsp_config(&ws), "main.zig").is_none());

        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let custom = load_lsp_config(&ws);
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert_eq!(
            pick_server_for_path(&custom, "main.zig").unwrap().command,
            "my-ls"
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn crashed_lsp_server_auto_restarts_and_shutdown_is_idempotent() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-crash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();

        let script = r#"
import sys, json, os
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
marker = sys.argv[1]
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/definition":
        if not os.path.exists(marker):
            open(marker, "w").write("crashed-once")
            sys.exit(1)
        uri = m["params"]["textDocument"]["uri"]
        send_msg({"jsonrpc":"2.0","id":mid,"result":[{"uri":uri,"range":{"start":{"line":0,"character":0}}}]})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        let marker = ws.join("crashed.flag");
        fs::write(ws.join("crash_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("crash_lsp.py").to_string_lossy(), marker.to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["main.rs"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);

        // First definition triggers crash
        let err = mgr
            .execute_tool(
                "lsp_definition",
                &json!({ "path": "main.rs", "line": 1, "character": 0 }),
            )
            .await;
        assert!(err.is_err());

        // Second call detects dead session and transparently restarts LSP server
        tokio::time::sleep(Duration::from_millis(60)).await;
        let recovered = mgr
            .execute_tool(
                "lsp_definition",
                &json!({ "path": "main.rs", "line": 1, "character": 0 }),
            )
            .await
            .unwrap();
        assert!(recovered.contains("main.rs:1:0"));

        mgr.shutdown().await;
        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    fn trusted_lsp_manager(ws: &Path) -> LspManager {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let mgr = LspManager::new(ws);
        if let Some(p) = prev {
            std::env::set_var("CHAMP_TRUST_WORKSPACE", p);
        } else {
            std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        }
        mgr
    }

    #[tokio::test]
    async fn cold_start_slow_publish_and_post_edit_did_change_invalidation() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-races-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("main.rs"), "v1_error\n").unwrap();

        let script = r#"
import sys, json, time
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/didOpen":
        uri = m["params"]["textDocument"]["uri"]
        text = m["params"]["textDocument"]["text"]
        time.sleep(0.30)
        if "v1_error" in text:
            send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":0}},"severity":1,"message":"v1 broken"}]}})
        else:
            send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[]}})
    elif method == "textDocument/didChange":
        uri = m["params"]["textDocument"]["uri"]
        text = m["params"]["contentChanges"][0]["text"]
        if "hang_forever" in text:
            continue
        time.sleep(0.28)
        if "v3_error" in text:
            send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":2}},"severity":1,"message":"v3 new error"}]}})
        else:
            send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[]}})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("slow_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("slow_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["main.rs"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);

        // Cold-start slow publish (300ms > stableMs 80ms) must NOT be misclassified as clean.
        let v1 = mgr
            .execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "main.rs", "timeoutMs": 2000, "stableMs": 80 }),
            )
            .await
            .unwrap();
        assert!(v1.contains("[error] v1 broken"), "got: {v1}");

        // Edit to clean v2 -> old v1 error must be invalidated and wait for v2 publish [].
        fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();
        let v2 = mgr
            .execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "main.rs", "timeoutMs": 2000, "stableMs": 80 }),
            )
            .await
            .unwrap();
        assert_eq!(v2, "No diagnostics.\n");

        // Edit to v3 new error (280ms > stableMs 80ms) -> must NOT return early-empty!
        fs::write(ws.join("main.rs"), "v3_error\n").unwrap();
        let v3 = mgr
            .execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "main.rs", "timeoutMs": 2000, "stableMs": 80 }),
            )
            .await
            .unwrap();
        assert!(v3.contains("[error] v3 new error"), "got: {v3}");

        // Server never publishes after v4 edit -> returns explicit timeout indication, not "No diagnostics.\n".
        fs::write(ws.join("main.rs"), "hang_forever\n").unwrap();
        let v4 = mgr
            .execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "main.rs", "timeoutMs": 200, "stableMs": 50 }),
            )
            .await
            .unwrap();
        assert!(
            v4.contains("Timed out waiting for diagnostics"),
            "got: {v4}"
        );

        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn concurrent_session_init_does_not_block_other_language() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-conc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();
        fs::write(ws.join("app.py"), "def main(): pass\n").unwrap();

        let script = r#"
import sys, json, time
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
delay = float(sys.argv[1])
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        if delay > 0:
            time.sleep(delay)
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/definition":
        uri = m["params"]["textDocument"]["uri"]
        send_msg({"jsonrpc":"2.0","id":mid,"result":[{"uri":uri,"range":{"start":{"line":0,"character":0}}}]})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("lang_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("lang_lsp.py").to_string_lossy(), "1.2"],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["main.rs"]
                    },
                    "python": {
                        "command": "python3",
                        "args": [ws.join("lang_lsp.py").to_string_lossy(), "0"],
                        "fileExtensions": [".py"],
                        "rootPatterns": ["app.py"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);

        let rust_args = json!({ "path": "main.rs", "line": 1, "character": 0 });
        let rust_fut = mgr.execute_tool("lsp_definition", &rust_args);
        let py_fut = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let t0 = tokio::time::Instant::now();
            let res = mgr
                .execute_tool(
                    "lsp_definition",
                    &json!({ "path": "app.py", "line": 1, "character": 0 }),
                )
                .await;
            let statuses = mgr.statuses().await;
            (t0.elapsed(), res, statuses)
        };

        let (rust_res, (py_elapsed, py_res, statuses)) = tokio::join!(rust_fut, py_fut);
        assert!(rust_res.unwrap().contains("main.rs:1:0"));
        assert!(py_res.unwrap().contains("app.py:1:0"));
        assert!(
            py_elapsed < Duration::from_millis(700),
            "python + statuses() stalled behind rust init: {py_elapsed:?}"
        );
        assert!(
            statuses.iter().any(|s| s.id == "python" && s.running),
            "expected python running while rust still initializing: {statuses:?}"
        );
        assert!(statuses.iter().any(|s| s.id == "rust"));

        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn spaces_in_filenames_and_recursive_document_symbols() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-space-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::create_dir_all(ws.join("space dir")).unwrap();
        fs::write(ws.join("space dir/my file.rs"), "struct Foo {}\n").unwrap();

        let script = r#"
import sys, json
from urllib.parse import unquote
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/didOpen":
        uri = m["params"]["textDocument"]["uri"]
        assert "%20" in uri, f"expected percent-encoded URI, got {uri}"
        # Publish with decoded spaces to verify key normalization matches encoded URI too.
        send_msg({
            "jsonrpc":"2.0",
            "method":"textDocument/publishDiagnostics",
            "params":{"uri":unquote(uri),"diagnostics":[{"range":{"start":{"line":0,"character":7}},"severity":2,"message":"space warning"}]}
        })
    elif method == "textDocument/documentSymbol":
        send_msg({
            "jsonrpc":"2.0",
            "id":mid,
            "result":[{
                "name":"OuterMod",
                "kind":2,
                "selectionRange":{"start":{"line":0,"character":0}},
                "children":[{
                    "name":"MyStruct",
                    "kind":23,
                    "selectionRange":{"start":{"line":1,"character":0}},
                    "children":[{
                        "name":"my_method",
                        "kind":6,
                        "selectionRange":{"start":{"line":3,"character":4}}
                    }]
                }]
            }]
        })
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("space_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("space_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["space dir"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);

        let diags = mgr
            .execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "space dir/my file.rs", "timeoutMs": 1500, "stableMs": 80 }),
            )
            .await
            .unwrap();
        assert!(
            diags.contains("space dir/my file.rs:1:7 [warning] space warning"),
            "got: {diags}"
        );

        let syms = mgr
            .execute_tool(
                "lsp_document_symbols",
                &json!({ "path": "space dir/my file.rs" }),
            )
            .await
            .unwrap();
        assert!(syms.contains("OuterMod\tkind=2\tline=1"), "got: {syms}");
        assert!(syms.contains("  MyStruct\tkind=23\tline=2"), "got: {syms}");
        assert!(
            syms.contains("    my_method\tkind=6\tline=4"),
            "got: {syms}"
        );

        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn cold_start_workspace_diagnostics_and_workspace_symbols() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-coldws-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/lib.rs"), "pub fn widget() {}\n").unwrap();

        let script = r#"
import sys, json
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/didOpen":
        uri = m["params"]["textDocument"]["uri"]
        send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":0}},"severity":2,"message":"cold ws diag"}]}})
    elif method == "workspace/symbol":
        q = m["params"]["query"]
        send_msg({"jsonrpc":"2.0","id":mid,"result":[{"name":f"sym_{q}","kind":12,"location":{"uri":"file:///x.rs","range":{"start":{"line":2,"character":0}}}}]})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("ws_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("ws_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["src"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        // Workspace symbols on cold start without path
        let mgr1 = trusted_lsp_manager(&ws);
        let ws_syms = mgr1
            .execute_tool("lsp_workspace_symbols", &json!({ "query": "widget" }))
            .await
            .unwrap();
        assert!(
            ws_syms.contains("sym_widget\tkind=12\tline=3"),
            "got: {ws_syms}"
        );
        mgr1.shutdown().await;

        // Workspace diagnostics on cold start without path
        let mgr2 = trusted_lsp_manager(&ws);
        let ws_diags = mgr2
            .execute_tool("lsp_diagnostics", &json!({}))
            .await
            .unwrap();
        let ws_diags = if ws_diags.contains("Diagnostics pending for") {
            mgr2.execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "src/lib.rs", "timeoutMs": 3_000, "stableMs": 0 }),
            )
            .await
            .unwrap()
        } else {
            ws_diags
        };
        assert!(
            ws_diags.contains("src/lib.rs:1:0 [warning] cold ws diag"),
            "got: {ws_diags}"
        );
        mgr2.shutdown().await;

        // `champ lsp diagnostics` CLI on cold start without path
        let ws_cli = ws.clone();
        let (cli_code, cli_out, cli_err) = tokio::task::spawn_blocking(move || {
            let _guard = crate::security::TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let prev = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
            std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
            let res = run_lsp_cli(&ws_cli, &["lsp".into(), "diagnostics".into()]);
            if let Some(p) = prev {
                std::env::set_var("CHAMP_TRUST_WORKSPACE", p);
            } else {
                std::env::remove_var("CHAMP_TRUST_WORKSPACE");
            }
            res
        })
        .await
        .unwrap();
        assert_eq!(cli_code, 0, "stderr: {cli_err}");
        assert!(
            cli_out.contains("src/lib.rs:1:0 [warning] cold ws diag")
                || cli_out.contains("Diagnostics pending for src/lib.rs"),
            "got: {cli_out}"
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn sync_document_dedup_size_limit_and_env_allowlist() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-sync-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();

        let script = r#"
import sys, json, os
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
log_path = sys.argv[1]
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        has_secret = "OPENAI_API_KEY" in os.environ or "CUSTOM_SECRET_TOKEN" in os.environ
        open(log_path, "a").write(f"init:secret={has_secret}\n")
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        open(log_path, "a").write(method + "\n")
    elif method == "textDocument/hover":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"contents":"ok"}})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        let log_file = ws.join("events.log");
        fs::write(ws.join("sync_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("sync_lsp.py").to_string_lossy(), log_file.to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["main.rs"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = {
            let _guard = crate::security::TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let prev_key = std::env::var("OPENAI_API_KEY").ok();
            let prev_custom = std::env::var("CUSTOM_SECRET_TOKEN").ok();
            let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
            std::env::set_var("OPENAI_API_KEY", "sk-secret-value-12345");
            std::env::set_var("CUSTOM_SECRET_TOKEN", "should-be-cleared");
            std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
            let m = LspManager::new(&ws);
            if let Some(v) = prev_trust {
                std::env::set_var("CHAMP_TRUST_WORKSPACE", v);
            } else {
                std::env::remove_var("CHAMP_TRUST_WORKSPACE");
            }
            if let Some(v) = prev_key {
                std::env::set_var("OPENAI_API_KEY", v);
            } else {
                std::env::remove_var("OPENAI_API_KEY");
            }
            if let Some(v) = prev_custom {
                std::env::set_var("CUSTOM_SECRET_TOKEN", v);
            } else {
                std::env::remove_var("CUSTOM_SECRET_TOKEN");
            }
            m
        };

        // Two hover calls with identical file content -> only 1 didOpen, 0 didChange.
        mgr.execute_tool(
            "lsp_hover",
            &json!({ "path": "main.rs", "line": 1, "character": 0 }),
        )
        .await
        .unwrap();
        mgr.execute_tool(
            "lsp_hover",
            &json!({ "path": "main.rs", "line": 1, "character": 0 }),
        )
        .await
        .unwrap();

        // Modify file -> 1 didChange.
        fs::write(ws.join("main.rs"), "fn main() { let x = 1; }\n").unwrap();
        mgr.execute_tool(
            "lsp_hover",
            &json!({ "path": "main.rs", "line": 1, "character": 0 }),
        )
        .await
        .unwrap();

        let log = fs::read_to_string(&log_file).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(
            lines,
            vec![
                "init:secret=False",
                "textDocument/didOpen",
                "textDocument/didChange"
            ]
        );

        // Oversized file > MAX_LSP_DOC_BYTES must fail before reading into memory.
        {
            let big = fs::File::create(ws.join("huge.rs")).unwrap();
            big.set_len(MAX_LSP_DOC_BYTES + 1).unwrap();
        }
        let big_err = mgr
            .execute_tool(
                "lsp_hover",
                &json!({ "path": "huge.rs", "line": 1, "character": 0 }),
            )
            .await
            .unwrap_err();
        assert!(
            big_err.to_string().contains("exceeds LSP sync size limit"),
            "got: {big_err}"
        );

        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn leading_blank_lines_workspace_configuration_and_statuses_alive_check() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-proto-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();

        let script = r#"
import sys, json
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj, leading_blanks=False):
    data = json.dumps(obj).encode()
    prefix = b"\r\n\r\n" if leading_blanks else b""
    sys.stdout.buffer.write(prefix + f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}}, leading_blanks=True)
    elif method == "textDocument/hover":
        # Send server-initiated workspace/configuration request with 2 items, verify [null, null].
        send_msg({"jsonrpc":"2.0","id":999,"method":"workspace/configuration","params":{"items":[{"section":"rust"},{"section":"fmt"}]}}, leading_blanks=True)
        cfg_reply = read_msg()
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"contents":json.dumps(cfg_reply.get("result"))}}, leading_blanks=True)
    elif method == "textDocument/definition":
        sys.exit(0)
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("proto_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("proto_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["main.rs"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);

        let hover = mgr
            .execute_tool(
                "lsp_hover",
                &json!({ "path": "main.rs", "line": 1, "character": 0 }),
            )
            .await
            .unwrap();
        assert_eq!(hover.trim(), "[null, null]");

        let st_alive = mgr.statuses().await;
        assert!(st_alive[0].running);

        // Trigger clean exit of child and confirm statuses() reports running=false.
        let _ = mgr
            .execute_tool(
                "lsp_definition",
                &json!({ "path": "main.rs", "line": 1, "character": 0 }),
            )
            .await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        let st_dead = mgr.statuses().await;
        assert!(!st_dead[0].running);

        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn doctor_performs_initialize_and_shutdown_handshake() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-doc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();

        let ok_script = r#"
import sys, json
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
    elif method == "exit":
        break
"#;
        // A broken server that spawns fine (`cat` / `sleep`) but fails initialize handshake!
        let bad_script = r#"
import sys
sys.stdin.read()
"#;
        fs::write(ws.join("ok_lsp.py"), ok_script).unwrap();
        fs::write(ws.join("bad_lsp.py"), bad_script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "good": {
                        "command": "python3",
                        "args": [ws.join("ok_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"]
                    },
                    "broken": {
                        "command": "python3",
                        "args": [ws.join("bad_lsp.py").to_string_lossy()],
                        "fileExtensions": [".py"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let (code, out, _err) = run_lsp_cli(&ws, &["lsp".into(), "doctor".into()]);
        if let Some(p) = prev {
            std::env::set_var("CHAMP_TRUST_WORKSPACE", p);
        } else {
            std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        }
        drop(_guard);

        assert_eq!(code, 1);
        assert!(out.contains("ok\tgood\tinitialized+shutdown"), "got: {out}");
        assert!(out.contains("FAIL\tbroken\t"), "got: {out}");

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn uri_windows_prefix_and_drive_case_normalization() {
        assert_eq!(
            strip_windows_prefix(r"\\?\C:\Users\dev\my file.rs"),
            r"C:\Users\dev\my file.rs"
        );
        assert_eq!(
            percent_encode_uri_path("C:/Users/dev/space dir/my file.rs"),
            "C:/Users/dev/space%20dir/my%20file.rs"
        );
        assert_eq!(
            normalize_uri_key("file:///C:/Users/dev/space%20dir/my%20file.rs"),
            normalize_uri_key("file:///c%3A/Users/dev/space dir/my file.rs")
        );
        assert_eq!(
            normalize_path_str_key(r"\\?\C:\Users\dev\space dir\my file.rs"),
            "c:/Users/dev/space dir/my file.rs"
        );
        let win_ws = Path::new(r"\\?\C:\Users\dev\repo");
        assert_eq!(
            uri_to_rel(win_ws, "file:///c:/Users/dev/repo/space%20dir/my%20file.rs"),
            "space dir/my file.rs"
        );
    }

    #[tokio::test]
    async fn lsp_diagnostics_distinguishes_pending_from_confirmed_empty() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-pending-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();
        fs::write(ws.join("app.py"), "def main(): pass\n").unwrap();

        let script = r#"
import sys, json, time
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
mode = sys.argv[1]
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/didOpen":
        uri = m["params"]["textDocument"]["uri"]
        if mode == "slow":
            time.sleep(0.45)
        send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[]}})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        let mock_lsp = ws.join(".champ/pending_lsp.py");
        fs::write(&mock_lsp, script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [mock_lsp.to_string_lossy(), "slow"],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["main.rs"]
                    },
                    "python": {
                        "command": "python3",
                        "args": [mock_lsp.to_string_lossy(), "fast"],
                        "fileExtensions": [".py"],
                        "rootPatterns": ["app.py"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        // 1. Single-file lsp_diagnostics must report pending when 250ms expires before publishDiagnostics.
        let mgr1 = trusted_lsp_manager(&ws);
        let single_pending = mgr1
            .execute_tool("lsp_diagnostics", &json!({ "path": "main.rs" }))
            .await
            .unwrap();
        assert!(
            single_pending.contains("Diagnostics pending for main.rs"),
            "got: {single_pending}"
        );

        // Once the server finishes publishing [], subsequent lsp_diagnostics returns confirmed clean.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let single_clean = mgr1
            .execute_tool("lsp_diagnostics", &json!({ "path": "main.rs" }))
            .await
            .unwrap();
        assert_eq!(single_clean, "No diagnostics.\n");

        // 2. Polyglot reuse: python wasn't started yet; workspace lsp_diagnostics starts it while reusing rust.
        let ws_clean_after_py = mgr1
            .execute_tool("lsp_diagnostics", &json!({}))
            .await
            .unwrap();
        assert_eq!(ws_clean_after_py, "No diagnostics.\n");
        let statuses = mgr1.statuses().await;
        assert!(
            statuses.iter().any(|s| s.id == "rust" && s.running)
                && statuses.iter().any(|s| s.id == "python" && s.running),
            "expected both rust and python running: {statuses:?}"
        );
        mgr1.shutdown().await;

        // 3. Workspace-wide cold-start lsp_diagnostics must report pending when slow file hasn't published yet.
        let mgr2 = trusted_lsp_manager(&ws);
        let ws_pending = mgr2
            .execute_tool("lsp_diagnostics", &json!({}))
            .await
            .unwrap();
        assert!(
            ws_pending.contains("Diagnostics pending for main.rs"),
            "got: {ws_pending}"
        );
        mgr2.shutdown().await;

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn unc_paths_round_trip_rfc8089_uris_and_rel_paths() {
        assert_eq!(
            path_to_uri(Path::new(r"\\?\UNC\server\share\my dir\file.rs")),
            "file://server/share/my%20dir/file.rs"
        );
        assert_eq!(
            path_to_uri(Path::new(r"\\server\share\my dir\file.rs")),
            "file://server/share/my%20dir/file.rs"
        );
        assert_eq!(
            uri_to_path_str("file://server/share/my%20dir/file.rs"),
            "//server/share/my dir/file.rs"
        );
        assert_eq!(
            normalize_uri_key("file://server/share/my%20dir/file.rs"),
            normalize_path_str_key(r"\\?\UNC\server\share\my dir\file.rs")
        );
        assert_eq!(
            uri_to_rel(
                Path::new(r"\\?\UNC\server\share\repo"),
                "file://server/share/repo/src/lib.rs"
            ),
            "src/lib.rs"
        );
    }

    #[tokio::test]
    async fn workspace_diagnostics_covers_more_than_five_files_and_syncs_new_files_on_reuse() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-ws-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::create_dir_all(ws.join("src")).unwrap();
        for i in 1..=8 {
            let content = if i == 8 {
                "ERR_FILE_8\n"
            } else {
                "fn ok() {}\n"
            };
            fs::write(ws.join(format!("src/f{i}.rs")), content).unwrap();
        }

        let script = r#"
import sys, json
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        uri = m["params"]["textDocument"]["uri"]
        text = m["params"]["textDocument"]["text"] if method == "textDocument/didOpen" else m["params"]["contentChanges"][0]["text"]
        diags = []
        if "ERR_FILE_8" in text:
            diags.append({"range":{"start":{"line":0,"character":0}},"severity":1,"message":"err in file 8"})
        if "ERR_FILE_9" in text:
            diags.append({"range":{"start":{"line":0,"character":0}},"severity":1,"message":"err in file 9"})
        send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":diags}})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("full_ws_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("full_ws_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["src"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);

        // Cold workspace diagnostics must discover and sync all 8 files (not just 5 samples).
        let first = mgr
            .execute_tool("lsp_diagnostics", &json!({}))
            .await
            .unwrap();
        assert!(
            first.contains("src/f8.rs:1:0 [error] err in file 8"),
            "got: {first}"
        );

        // Add a brand-new 9th file while session is already warm -> reused session must sync it.
        fs::write(ws.join("src/f9.rs"), "ERR_FILE_9\n").unwrap();
        let second = mgr
            .execute_tool("lsp_diagnostics", &json!({}))
            .await
            .unwrap();
        assert!(
            second.contains("src/f9.rs:1:0 [error] err in file 9"),
            "got: {second}"
        );

        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn stale_versionless_diagnostics_rejected_and_partial_pending_disclosed() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-stale-part-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("a.rs"), "V1_STALE\n").unwrap();
        fs::write(ws.join("b.rs"), "SLOW_PENDING\n").unwrap();

        let script = r#"
import sys, json, time, threading
lock = threading.Lock()
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    with lock:
        sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
        sys.stdout.buffer.flush()
def delayed_pub(delay, uri, diags):
    time.sleep(delay)
    # Intentionally omit `version` field to test versionless stale rejection!
    send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":diags}})
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/didOpen":
        uri = m["params"]["textDocument"]["uri"]
        text = m["params"]["textDocument"]["text"]
        if "V1_STALE" in text:
            threading.Thread(target=delayed_pub, args=(0.35, uri, [{"range":{"start":{"line":0,"character":0}},"severity":1,"message":"stale v1"}]), daemon=True).start()
        elif "SLOW_PENDING" in text:
            threading.Thread(target=delayed_pub, args=(1.2, uri, []), daemon=True).start()
        else:
            send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":0}},"severity":1,"message":"fast err"}]}})
    elif method == "textDocument/didChange":
        uri = m["params"]["textDocument"]["uri"]
        text = m["params"]["contentChanges"][0]["text"]
        if "V2_FRESH" in text:
            threading.Thread(target=delayed_pub, args=(0.55, uri, [{"range":{"start":{"line":0,"character":0}},"severity":2,"message":"fresh v2"}]), daemon=True).start()
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("stale_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("stale_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["a.rs"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);

        // 1. Trigger didOpen for a.rs (v1 delayed 350ms -> lsp_diagnostics returns pending at 250ms).
        let _ = mgr
            .execute_tool("lsp_diagnostics", &json!({ "path": "a.rs" }))
            .await
            .unwrap();
        // Immediately edit a.rs to V2_FRESH BEFORE v1 publishes (at ~250ms < 350ms).
        fs::write(ws.join("a.rs"), "V2_FRESH\n").unwrap();
        let v2 = mgr
            .execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "a.rs", "timeoutMs": 2500, "stableMs": 80 }),
            )
            .await
            .unwrap();
        assert!(
            v2.contains("[warning] fresh v2") && !v2.contains("stale v1"),
            "expected stale versionless v1 to be rejected, got: {v2}"
        );

        // 2. Now workspace diagnostics has fresh diagnostic on a.rs AND pending slow b.rs -> must disclose pending b.rs!
        let partial = mgr
            .execute_tool("lsp_diagnostics", &json!({}))
            .await
            .unwrap();
        assert!(
            partial.contains("a.rs:1:0 [warning] fresh v2"),
            "got: {partial}"
        );
        assert!(
            partial.contains("Diagnostics pending for b.rs"),
            "expected partial diagnostics to disclose pending b.rs, got: {partial}"
        );

        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn workspace_symbols_surfaces_errors_and_lsp_requests_cancel_immediately() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-err-cancel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();

        let log_file = ws.join("cancel.log");
        let script = r#"
import sys, json, time
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
log_path = sys.argv[1]
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "workspace/symbol":
        send_msg({"jsonrpc":"2.0","id":mid,"error":{"code":-32603,"message":"symbol index unavailable"}})
    elif method == "$/cancelRequest":
        open(log_path, "a").write(f"cancelled:{m['params']['id']}\n")
    elif method == "textDocument/hover":
        # Deliberately never respond to hover so cancellation must interrupt it.
        pass
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("err_cancel_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("err_cancel_lsp.py").to_string_lossy(), log_file.to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["main.rs"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);

        // 1. Workspace symbol server error must be surfaced as Err, not "No symbols found.\n".
        let ws_err = mgr
            .execute_tool("lsp_workspace_symbols", &json!({ "query": "main" }))
            .await
            .unwrap_err();
        assert!(
            ws_err.to_string().contains("symbol index unavailable"),
            "expected workspace/symbol error to surface, got: {ws_err}"
        );

        // 2. Hanging hover request must cancel immediately when CancelHandle fires and send $/cancelRequest.
        let cancel = crate::cancel::CancelHandle::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            trigger.cancel();
        });
        let t0 = tokio::time::Instant::now();
        let hover_err = mgr
            .execute_tool_with_cancel(
                "lsp_hover",
                &json!({ "path": "main.rs", "line": 1, "character": 0 }),
                Some(&cancel),
            )
            .await
            .unwrap_err();
        let elapsed = t0.elapsed();
        assert!(hover_err.is_cancelled(), "expected Cancelled, got: {hover_err}");
        assert!(
            hover_err.to_string().contains("cancelled"),
            "got: {hover_err}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "LSP cancellation should be immediate, took {elapsed:?}"
        );

        let mut cancel_log = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            cancel_log = fs::read_to_string(&log_file).unwrap_or_default();
            if cancel_log.contains("cancelled:") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            cancel_log.contains("cancelled:"),
            "expected $/cancelRequest notification to be sent, log: {cancel_log}"
        );

        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn workspace_discovery_has_no_file_count_or_depth_cap() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-uncapped-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        for i in 0..520 {
            fs::write(ws.join(format!("src/f{i:03}.rs")), "fn f() {}\n").unwrap();
        }
        let mut deep = ws.clone();
        for lvl in 0..18 {
            deep = deep.join(format!("d{lvl}"));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("deep.rs"), "fn deep() {}\n").unwrap();

        let mgr = LspManager::new(&ws);
        // Default configurable cap (500) truncates oversized repos and reports truncated_files.
        std::env::remove_var("CHAMP_LSP_MAX_DISCOVER_FILES");
        let capped = mgr.discover_workspace_targets();
        assert_eq!(
            capped.truncated_files, 21,
            "default cap (500) must report 21 truncated files"
        );
        let capped_total: usize = capped.targets.iter().map(|t| t.files.len()).sum();
        assert_eq!(capped_total, 500);

        // Setting CHAMP_LSP_MAX_DISCOVER_FILES=0 disables the file cap while preserving uncapped depth.
        std::env::set_var("CHAMP_LSP_MAX_DISCOVER_FILES", "0");
        let disc = mgr.discover_workspace_targets();
        std::env::remove_var("CHAMP_LSP_MAX_DISCOVER_FILES");
        assert_eq!(
            disc.truncated_files, 0,
            "uncapped discovery must not truncate"
        );
        let total_files: usize = disc.targets.iter().map(|t| t.files.len()).sum();
        assert_eq!(
            total_files, 521,
            "expected all 520 + 1 deep file discovered"
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn pull_diagnostics_and_late_versionless_stale_rejection() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-pull-stale-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(ws.join("pull.rs"), "PULL_V1\n").unwrap();
        fs::write(ws.join("late.ts"), "V1\n").unwrap();

        let pull_script = r#"
import sys, json
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
latest = {}
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{"diagnosticProvider":{"interFileDependencies":False,"workspaceDiagnostics":False}}}})
    elif method == "textDocument/didOpen":
        latest[m["params"]["textDocument"]["uri"]] = m["params"]["textDocument"]["text"]
    elif method == "textDocument/didChange":
        latest[m["params"]["textDocument"]["uri"]] = m["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/diagnostic":
        uri = m["params"]["textDocument"]["uri"]
        txt = latest.get(uri, "")
        items = [{"range":{"start":{"line":0,"character":0}},"severity":1,"message":"pull:" + txt.strip()}]
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"kind":"full","items":items}})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        let late_script = r#"
import sys, json, time, threading
lock = threading.Lock()
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    with lock:
        sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
        sys.stdout.buffer.flush()
def delayed_pub(delay, uri, msg):
    time.sleep(delay)
    send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":0}},"severity":1,"message":msg}]}})
v2_sent = threading.Event()
def after_v2_pub(uri, msg):
    v2_sent.wait(timeout=2.0)
    time.sleep(0.01)
    send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":0}},"severity":1,"message":msg}]}})
def send_v2_pub(uri, msg):
    time.sleep(0.02)
    send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":0}},"severity":1,"message":msg}]}})
    v2_sent.set()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/didOpen":
        uri = m["params"]["textDocument"]["uri"]
        send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":0}},"severity":1,"message":"v1-immediate"}]}})
        threading.Thread(target=after_v2_pub, args=(uri, "v1-late-stale"), daemon=True).start()
    elif method == "textDocument/didChange":
        uri = m["params"]["textDocument"]["uri"]
        threading.Thread(target=send_v2_pub, args=(uri, "v2-fresh-real"), daemon=True).start()
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("pull_lsp.py"), pull_script).unwrap();
        fs::write(ws.join("late_lsp.py"), late_script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("pull_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["pull.rs"]
                    },
                    "ts": {
                        "command": "python3",
                        "args": [ws.join("late_lsp.py").to_string_lossy()],
                        "fileExtensions": [".ts"],
                        "rootPatterns": ["late.ts"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);

        // 1. Pull diagnostics returns exact version content without relying on push notifications.
        let p1 = mgr
            .execute_tool("lsp_diagnostics", &json!({ "path": "pull.rs" }))
            .await
            .unwrap();
        assert!(p1.contains("pull:PULL_V1"), "got: {p1}");
        fs::write(ws.join("pull.rs"), "PULL_V2\n").unwrap();
        let p2 = mgr
            .execute_tool("lsp_diagnostics", &json!({ "path": "pull.rs" }))
            .await
            .unwrap();
        assert!(p2.contains("pull:PULL_V2"), "got: {p2}");

        // 2. Late versionless v1 publish after v1 already published is superseded by v2 during settle window.
        let l1 = mgr
            .execute_tool("lsp_diagnostics", &json!({ "path": "late.ts" }))
            .await
            .unwrap();
        assert!(l1.contains("v1-immediate"), "got: {l1}");
        fs::write(ws.join("late.ts"), "V2\n").unwrap();
        let l2 = mgr
            .execute_tool("lsp_diagnostics", &json!({ "path": "late.ts" }))
            .await
            .unwrap();
        assert!(
            l2.contains("v2-fresh-real") && !l2.contains("v1-late-stale"),
            "late versionless v1 must be superseded by v2, got: {l2}"
        );

        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn read_lsp_message_parses_valid_header_and_payload() {
        let payload = br#"{"jsonrpc":"2.0","id":1,"result":{}}"#;
        let mut wire = Vec::new();
        wire.extend_from_slice(format!("Content-Length: {}\r\n\r\n", payload.len()).as_bytes());
        wire.extend_from_slice(payload);
        let mut reader = BufReader::new(&wire[..]);
        let msg = read_lsp_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(msg["id"], 1);
    }

    #[tokio::test]
    async fn read_lsp_message_rejects_overlong_header_line() {
        let wire = format!(
            "Content-Length: {}\r\n\r\n",
            "9".repeat(MAX_LSP_HEADER_BYTES + 1)
        );
        let mut reader = BufReader::new(wire.as_bytes());
        let err = read_lsp_message(&mut reader).await.unwrap_err();
        assert!(err.contains("header"), "got: {err}");
    }

    #[tokio::test]
    async fn read_lsp_message_rejects_no_newline_header_stream() {
        let wire = vec![b'X'; MAX_LSP_HEADER_BYTES + 64];
        let mut reader = BufReader::new(&wire[..]);
        let err = read_lsp_message(&mut reader).await.unwrap_err();
        assert!(err.contains("header"), "got: {err}");
    }

    #[tokio::test]
    async fn read_lsp_message_rejects_duplicate_content_length() {
        let wire = "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}";
        let mut reader = BufReader::new(wire.as_bytes());
        let err = read_lsp_message(&mut reader).await.unwrap_err();
        assert!(err.contains("duplicate"), "got: {err}");
    }

    #[test]
    fn canonical_lsp_config_precedence_and_diagnostics() {
        let base = std::env::temp_dir().join(format!("champ-lsp-canon-{}", std::process::id()));
        let home = base.join("home");
        let ws = base.join("ws");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(home.join(".champ")).unwrap();
        fs::create_dir_all(ws.join(".champ")).unwrap();

        // Layer 2: user config sets autoDiagnostics=false, overrides rust args & init options.
        fs::write(
            home.join(".champ/lsp.json"),
            r#"{
                "enabled": true,
                "autoDiagnostics": false,
                "servers": {
                    "rust": {
                        "command": "user-ra",
                        "args": ["--user"],
                        "initializationOptions": { "checkOnSave": false }
                    }
                }
            }"#,
        )
        .unwrap();

        // Layer 3: untrusted project config must be ignored with an actionable diagnostic.
        fs::write(
            ws.join(".champ/lsp.json"),
            r#"{
                "servers": {
                    "rust": { "command": "project-ra" },
                    "broken": { "command": "   " }
                }
            }"#,
        )
        .unwrap();
        let untrusted = resolve_lsp_config_with_layers(&ws, Some(&home), None);
        assert!(untrusted.enabled);
        assert!(!untrusted.auto_diagnostics);
        assert_eq!(
            untrusted
                .servers
                .iter()
                .find(|s| s.id == "rust")
                .unwrap()
                .command,
            "user-ra"
        );
        assert!(
            untrusted
                .diagnostics
                .iter()
                .any(|d| d.contains("untrusted")),
            "expected untrusted diagnostic, got: {:?}",
            untrusted.diagnostics
        );

        // Trust workspace via env var (avoids mutating real HOME trust store in tests).
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let trusted = resolve_lsp_config_with_layers(
            &ws,
            Some(&home),
            Some(&json!({
                "enabled": false,
                "servers": {
                    "rust": {
                        "args": ["--override"],
                        "initializationOptions": { "cargo": { "allFeatures": true } }
                    }
                }
            })),
        );
        assert!(!trusted.enabled);
        assert!(!trusted.auto_diagnostics);
        let rust = trusted.servers.iter().find(|s| s.id == "rust").unwrap();
        assert_eq!(rust.command, "project-ra");
        assert_eq!(rust.args, vec!["--override"]);
        assert_eq!(
            rust.initialization_options,
            Some(json!({ "cargo": { "allFeatures": true } }))
        );
        assert!(
            trusted.diagnostics.iter().any(|d| d.contains("broken")),
            "expected empty command diagnostic, got: {:?}",
            trusted.diagnostics
        );

        // Malformed project config emits an actionable diagnostic instead of silent fallback.
        fs::write(ws.join(".champ/lsp.json"), "{not-json").unwrap();
        let malformed = resolve_lsp_config_with_layers(&ws, Some(&home), None);
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert!(
            malformed
                .diagnostics
                .iter()
                .any(|d| d.contains("invalid JSON")),
            "expected invalid JSON diagnostic, got: {:?}",
            malformed.diagnostics
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn lsp_uri_round_trip_handles_spaces_and_non_ascii() {
        let p = Path::new("/tmp/my workspace/src/café file.rs");
        let uri = path_to_uri(p);
        assert!(uri.starts_with("file:///"), "got: {uri}");
        assert!(uri.contains("%20"), "space must be percent-encoded: {uri}");
        assert!(
            !uri.contains('é'),
            "non-ASCII bytes must be percent-encoded: {uri}"
        );
        assert_eq!(uri_to_path_str(&uri), "/tmp/my workspace/src/café file.rs");
    }

    #[test]
    fn custom_config_merges_with_defaults_and_supports_disable() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base = std::env::temp_dir().join(format!("champ-lsp-merge-{}", std::process::id()));
        let ws = base.join("ws");
        let home = base.join("home");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            r#"{
                "servers": {
                    "zig": {
                        "command": "zls",
                        "args": [],
                        "fileExtensions": [".zig"],
                        "rootPatterns": ["build.zig"]
                    },
                    "go": { "enabled": false }
                }
            }"#,
        )
        .unwrap();
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let cfg = resolve_lsp_config_with_layers(&ws, Some(&home), None);
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        let ids: Vec<&str> = cfg.servers.iter().map(|s| s.id.as_str()).collect();
        assert!(ids.contains(&"zig"), "custom server missing: {ids:?}");
        assert!(ids.contains(&"rust"), "built-in rust wiped: {ids:?}");
        assert!(ids.contains(&"typescript"), "built-in ts wiped: {ids:?}");
        assert!(ids.contains(&"python"), "built-in python wiped: {ids:?}");
        assert!(
            !ids.contains(&"go"),
            "disabled server still present: {ids:?}"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn lsp_code_actions_includes_cached_diagnostics_and_post_edit_diagnostics_works() {
        let ws = std::env::temp_dir().join(format!("champ-lsp-postedit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(
            ws.join("broken.rs"),
            "fn main() { let x: i32 = \"bad\"; }\n",
        )
        .unwrap();

        let script = r#"
import sys, json
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{"textDocumentSync":1,"codeActionProvider":True}}})
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        td = m["params"]["textDocument"]
        uri = td["uri"]
        ver = td.get("version", 1)
        send_msg({
            "jsonrpc":"2.0",
            "method":"textDocument/publishDiagnostics",
            "params":{
                "uri": uri,
                "version": ver,
                "diagnostics":[{
                    "range":{"start":{"line":0,"character":25},"end":{"line":0,"character":30}},
                    "severity":1,
                    "message":"mismatched types: expected i32"
                }]
            }
        })
    elif method == "textDocument/codeAction":
        diags = m["params"]["context"]["diagnostics"]
        title = f"fix:{len(diags)}:{diags[0]['message']}" if diags else "fix:0"
        send_msg({"jsonrpc":"2.0","id":mid,"result":[{"title":title,"kind":"quickfix"}]})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
        fs::write(ws.join("mock_lsp.py"), script).unwrap();
        fs::write(
            ws.join(".champ/lsp.json"),
            json!({
                "autoDiagnostics": true,
                "servers": {
                    "rust": {
                        "command": "python3",
                        "args": [ws.join("mock_lsp.py").to_string_lossy()],
                        "fileExtensions": [".rs"],
                        "rootPatterns": ["broken.rs"]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let mgr = trusted_lsp_manager(&ws);
        let post = mgr
            .post_edit_diagnostics(&["broken.rs".to_string()], None)
            .await
            .expect("post_edit_diagnostics should return error block");
        assert!(
            post.contains("<lsp_diagnostics path=\"broken.rs\">"),
            "got: {post}"
        );
        assert!(
            post.contains("mismatched types: expected i32"),
            "got: {post}"
        );

        let actions = mgr
            .execute_tool(
                "lsp_code_actions",
                &json!({ "path": "broken.rs", "line": 1, "character": 25 }),
            )
            .await
            .unwrap();
        assert!(
            actions.contains("fix:1:mismatched types: expected i32"),
            "expected cached diagnostic in codeAction context, got: {actions}"
        );

        let _ = mgr.close_document("broken.rs").await;
        mgr.shutdown().await;
        let _ = fs::remove_dir_all(&ws);
    }
}
