//! Native headless LSP client pool & manager for the Rust agent and CLI.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Mutex;

const LSP_TIMEOUT_SECS: u64 = 15;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LspServerDef {
    pub id: String,
    pub command: String,
    pub args: Vec<String>,
    pub root_patterns: Vec<String>,
    pub file_extensions: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LspServerStatus {
    pub id: String,
    pub command: String,
    pub running: bool,
    pub root: Option<String>,
    pub diagnostics_files: usize,
    pub error: Option<String>,
}

pub fn default_lsp_servers() -> Vec<LspServerDef> {
    vec![
        LspServerDef {
            id: "rust".into(),
            command: "rust-analyzer".into(),
            args: vec![],
            root_patterns: vec!["Cargo.toml".into()],
            file_extensions: vec![".rs".into()],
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
        },
        LspServerDef {
            id: "python".into(),
            command: "pyright-langserver".into(),
            args: vec!["--stdio".into()],
            root_patterns: vec!["pyproject.toml".into(), "setup.py".into(), "requirements.txt".into()],
            file_extensions: vec![".py".into(), ".pyi".into()],
        },
        LspServerDef {
            id: "go".into(),
            command: "gopls".into(),
            args: vec![],
            root_patterns: vec!["go.mod".into()],
            file_extensions: vec![".go".into()],
        },
    ]
}

pub fn load_lsp_config(workspace: &Path) -> Vec<LspServerDef> {
    if !crate::security::is_workspace_trusted(workspace) {
        return default_lsp_servers();
    }
    let candidates = [
        workspace.join(".champ/lsp.yaml"),
        workspace.join(".champ/lsp.yml"),
        workspace.join(".champ/lsp.json"),
    ];
    for path in candidates {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let doc: Value = if path.extension().and_then(|s| s.to_str()) == Some("json") {
            match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(_) => continue,
            }
        } else {
            match serde_yaml::from_str::<serde_yaml::Value>(&raw)
                .ok()
                .and_then(|y| serde_json::to_value(y).ok())
            {
                Some(v) => v,
                None => continue,
            }
        };
        if let Some(servers_obj) = doc.get("servers").and_then(|v| v.as_object()) {
            let defaults = default_lsp_servers();
            let mut parsed = Vec::new();
            for (id, val) in servers_obj {
                let Some(cmd) = val.get("command").and_then(|v| v.as_str()) else {
                    continue;
                };
                if cmd.trim().is_empty() {
                    continue;
                }
                let def = defaults.iter().find(|d| d.id == *id);
                let args = val
                    .get("args")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let root_patterns = val
                    .get("rootPatterns")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_else(|| {
                        def.map(|d| d.root_patterns.clone())
                            .unwrap_or_else(|| vec!["package.json".into()])
                    });
                let file_extensions = val
                    .get("fileExtensions")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_else(|| def.map(|d| d.file_extensions.clone()).unwrap_or_default());
                parsed.push(LspServerDef {
                    id: id.clone(),
                    command: cmd.trim().to_string(),
                    args,
                    root_patterns,
                    file_extensions,
                });
            }
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    default_lsp_servers()
}

pub fn pick_server_for_path<'a>(
    servers: &'a [LspServerDef],
    rel_path: &str,
) -> Option<&'a LspServerDef> {
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()))?;
    servers
        .iter()
        .find(|s| s.file_extensions.iter().any(|e| e.eq_ignore_ascii_case(&ext)))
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

pub fn find_project_root(workspace: &Path, file_path: &Path, patterns: &[String]) -> PathBuf {
    let ws = workspace.canonicalize().unwrap_or_else(|_| workspace.to_path_buf());
    let mut cur = file_path.parent().unwrap_or(&ws).to_path_buf();
    while cur.starts_with(&ws) {
        if patterns.iter().any(|pat| cur.join(pat).exists()) {
            return cur;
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

fn path_to_uri(path: &Path) -> String {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let raw = canon.to_string_lossy().replace('\\', "/");
    if raw.starts_with('/') {
        format!("file://{raw}")
    } else {
        format!("file:///{raw}")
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

fn uri_to_rel(workspace: &Path, uri: &str) -> String {
    let decoded = percent_decode_uri_path(uri);
    let mut stripped = decoded.strip_prefix("file://").unwrap_or(&decoded);
    // Windows file URIs look like file:///C:/path/to/file -> strip leading slash before C:
    let bytes = stripped.as_bytes();
    if bytes.len() >= 4 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        stripped = &stripped[1..];
    }
    let p = Path::new(stripped);
    let ws = workspace.canonicalize().unwrap_or_else(|_| workspace.to_path_buf());
    p.strip_prefix(&ws)
        .unwrap_or(p)
        .to_string_lossy()
        .into_owned()
}

struct LspSession {
    _def: LspServerDef,
    root: PathBuf,
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>>,
    diagnostics: Arc<Mutex<HashMap<String, Vec<Value>>>>,
    opened_versions: Mutex<HashMap<String, i64>>,
    alive: Arc<AtomicBool>,
    _reader_task: tokio::task::JoinHandle<()>,
}

impl LspSession {
    async fn is_alive(&self) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        self.child
            .lock()
            .await
            .try_wait()
            .ok()
            .flatten()
            .is_none()
    }

    async fn start(def: LspServerDef, root: PathBuf) -> Result<Arc<Self>, String> {
        let mut cmd = Command::new(&def.command);
        cmd.args(&def.args)
            .current_dir(&root)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::security::strip_sensitive_env_tokio(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to start LSP {}: {e}", def.command))?;
        let stdin_raw = child.stdin.take().ok_or("missing LSP stdin")?;
        let stdout = child.stdout.take().ok_or("missing LSP stdout")?;
        let stdin = Arc::new(Mutex::new(stdin_raw));

        let pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let diagnostics: Arc<Mutex<HashMap<String, Vec<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let pending_bg = Arc::clone(&pending);
        let diag_bg = Arc::clone(&diagnostics);
        let stdin_bg = Arc::clone(&stdin);
        let alive_bg = Arc::clone(&alive);
        let reader_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(msg)) = read_lsp_message(&mut reader).await {
                let has_method = msg.get("method").and_then(|v| v.as_str()).is_some();
                if !has_method {
                    if let Some(id) = msg.get("id").and_then(|v| v.as_u64()) {
                        if let Some(tx) = pending_bg.lock().await.remove(&id) {
                            let _ = tx.send(msg);
                        }
                    }
                } else if msg.get("id").is_some() {
                    // Server-initiated request (e.g. client/registerCapability or workspace/configuration).
                    let reply = json!({ "jsonrpc": "2.0", "id": msg["id"], "result": Value::Null });
                    if let Ok(bytes) = serde_json::to_vec(&reply) {
                        let header = format!("Content-Length: {}\r\n\r\n", bytes.len());
                        let mut s = stdin_bg.lock().await;
                        let _ = s.write_all(header.as_bytes()).await;
                        let _ = s.write_all(&bytes).await;
                        let _ = s.flush().await;
                    }
                } else if msg.get("method").and_then(|v| v.as_str())
                    == Some("textDocument/publishDiagnostics")
                {
                    if let Some(params) = msg.get("params") {
                        if let Some(uri) = params.get("uri").and_then(|v| v.as_str()) {
                            let diags = params
                                .get("diagnostics")
                                .and_then(|v| v.as_array())
                                .cloned()
                                .unwrap_or_default();
                            diag_bg.lock().await.insert(uri.to_string(), diags);
                        }
                    }
                }
            }
            alive_bg.store(false, Ordering::SeqCst);
            pending_bg.lock().await.clear();
        });

        let sess = Arc::new(Self {
            _def: def,
            root: root.clone(),
            child: Mutex::new(child),
            stdin,
            next_id: AtomicU64::new(1),
            pending,
            diagnostics,
            opened_versions: Mutex::new(HashMap::new()),
            alive,
            _reader_task: reader_task,
        });

        let root_uri = path_to_uri(&root);
        if let Err(e) = sess
            .request(
                "initialize",
                json!({
                    "processId": std::process::id(),
                    "rootUri": root_uri,
                    "capabilities": {
                        "textDocument": {
                            "publishDiagnostics": {},
                            "hover": { "contentFormat": ["markdown", "plaintext"] },
                            "definition": {},
                            "references": {},
                            "documentSymbol": {}
                        },
                        "workspace": { "symbol": {} }
                    }
                }),
            )
            .await
        {
            sess._reader_task.abort();
            let mut ch = sess.child.lock().await;
            let _ = ch.kill().await;
            let _ = ch.wait().await;
            return Err(e);
        }
        sess.notify("initialized", json!({})).await?;
        Ok(sess)
    }

    async fn write_frame(&self, body: &Value) -> Result<(), String> {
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
        let msg = match tokio::time::timeout(Duration::from_secs(LSP_TIMEOUT_SECS), rx).await {
            Ok(Ok(m)) => m,
            Ok(Err(_)) => {
                self.pending.lock().await.remove(&id);
                return Err(format!("LSP closed before {method} completed"));
            }
            Err(_) => {
                self.pending.lock().await.remove(&id);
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

    async fn sync_document(&self, path: &Path, rel: &str) -> Result<String, String> {
        let uri = path_to_uri(path);
        let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let mut versions = self.opened_versions.lock().await;
        if let Some(v) = versions.get_mut(&uri) {
            *v += 1;
            let ver = *v;
            self.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": ver },
                    "contentChanges": [{ "text": text }]
                }),
            )
            .await?;
        } else {
            versions.insert(uri.clone(), 1);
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
            .await?;
        }
        Ok(uri)
    }
}

async fn read_lsp_message(
    reader: &mut BufReader<tokio::process::ChildStdout>,
) -> Result<Option<Value>, String> {
    let mut content_len: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse::<usize>().ok();
            }
        }
    }
    const MAX_LSP_FRAME: usize = 16 * 1024 * 1024;
    let Some(len) = content_len else {
        return Ok(None);
    };
    if len > MAX_LSP_FRAME {
        return Err(format!("LSP frame exceeds maximum allowed size ({len} bytes)"));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
    let val = serde_json::from_slice::<Value>(&buf).map_err(|e| e.to_string())?;
    Ok(Some(val))
}

pub struct LspManager {
    workspace: PathBuf,
    defs: Vec<LspServerDef>,
    sessions: Mutex<HashMap<(String, PathBuf), Arc<LspSession>>>,
    errors: Mutex<HashMap<String, String>>,
}

impl LspManager {
    pub fn new(workspace: &Path) -> Self {
        Self {
            workspace: workspace.to_path_buf(),
            defs: load_lsp_config(workspace),
            sessions: Mutex::new(HashMap::new()),
            errors: Mutex::new(HashMap::new()),
        }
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
        )
    }

    async fn session_for_file(&self, rel: &str) -> Result<(Arc<LspSession>, PathBuf, String), String> {
        let abs = crate::agent::tools::resolve_in_workspace(&self.workspace, rel)?;
        let def = pick_server_for_path(&self.defs, rel)
            .cloned()
            .ok_or_else(|| format!("no LSP server configured for {rel}"))?;
        let root = find_project_root(&self.workspace, &abs, &def.root_patterns);
        let key = (def.id.clone(), root.clone());
        let mut guard = self.sessions.lock().await;
        if let Some(existing) = guard.get(&key).cloned() {
            if existing.is_alive().await {
                return Ok((existing, abs, def.id));
            }
            guard.remove(&key);
            existing.alive.store(false, Ordering::SeqCst);
            existing._reader_task.abort();
            let mut ch = existing.child.lock().await;
            let _ = ch.kill().await;
            let _ = ch.wait().await;
        }
        match LspSession::start(def.clone(), root).await {
            Ok(sess) => {
                guard.insert(key, Arc::clone(&sess));
                Ok((sess, abs, def.id))
            }
            Err(e) => {
                self.errors.lock().await.insert(def.id, e.clone());
                Err(e)
            }
        }
    }

    pub async fn execute_tool(&self, name: &str, args: &Value) -> Result<String, String> {
        match name {
            "lsp_diagnostics" => {
                let path_opt = args.get("path").and_then(|v| v.as_str());
                let sev_filter = args.get("severity").and_then(|v| v.as_str());
                if let Some(rel) = path_opt {
                    let (sess, abs, _) = self.session_for_file(rel).await?;
                    let uri = sess.sync_document(&abs, rel).await?;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    let map = sess.diagnostics.lock().await;
                    let list = map.get(&uri).cloned().unwrap_or_default();
                    return Ok(format_diagnostics(&self.workspace, &[(uri, list)], sev_filter));
                }
                let sessions = self.sessions.lock().await;
                let mut pairs = Vec::new();
                for sess in sessions.values() {
                    let map = sess.diagnostics.lock().await;
                    for (u, d) in map.iter() {
                        pairs.push((u.clone(), d.clone()));
                    }
                }
                Ok(format_diagnostics(&self.workspace, &pairs, sev_filter))
            }
            "wait_for_diagnostics" => {
                let rel = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or("missing arg path")?;
                let timeout_ms = args.get("timeoutMs").and_then(|v| v.as_u64()).unwrap_or(3_000).min(15_000);
                let stable_ms = args.get("stableMs").and_then(|v| v.as_u64()).unwrap_or(350);
                let (sess, abs, _) = self.session_for_file(rel).await?;
                let uri = sess.sync_document(&abs, rel).await?;
                let start = tokio::time::Instant::now();
                let mut last_snap = String::new();
                let mut last_change = tokio::time::Instant::now();
                loop {
                    let current = {
                        let map = sess.diagnostics.lock().await;
                        map.get(&uri).cloned().unwrap_or_default()
                    };
                    let serialized = serde_json::to_string(&current).unwrap_or_default();
                    if serialized != last_snap {
                        last_snap = serialized;
                        last_change = tokio::time::Instant::now();
                    } else if last_change.elapsed() >= Duration::from_millis(stable_ms) {
                        return Ok(format_diagnostics(&self.workspace, &[(uri, current)], None));
                    }
                    if start.elapsed() >= Duration::from_millis(timeout_ms) {
                        return Ok(format_diagnostics(&self.workspace, &[(uri, current)], None));
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            "lsp_definition" | "lsp_references" | "lsp_hover" => {
                let rel = args.get("path").and_then(|v| v.as_str()).ok_or("missing path")?;
                let line1 = args.get("line").and_then(|v| v.as_u64()).ok_or("missing line")?;
                let ch = args.get("character").and_then(|v| v.as_u64()).ok_or("missing character")?;
                let (sess, abs, _) = self.session_for_file(rel).await?;
                let uri = sess.sync_document(&abs, rel).await?;
                let pos = json!({ "line": line1.saturating_sub(1), "character": ch });
                match name {
                    "lsp_definition" => {
                        let res = sess
                            .request("textDocument/definition", json!({ "textDocument": { "uri": uri }, "position": pos }))
                            .await?;
                        Ok(format_locations(&self.workspace, &res))
                    }
                    "lsp_references" => {
                        let incl = args.get("includeDeclaration").and_then(|v| v.as_bool()).unwrap_or(true);
                        let res = sess
                            .request("textDocument/references", json!({
                                "textDocument": { "uri": uri },
                                "position": pos,
                                "context": { "includeDeclaration": incl }
                            }))
                            .await?;
                        Ok(format_locations(&self.workspace, &res))
                    }
                    _ => {
                        let res = sess
                            .request("textDocument/hover", json!({ "textDocument": { "uri": uri }, "position": pos }))
                            .await?;
                        Ok(format_hover(&res))
                    }
                }
            }
            "lsp_document_symbols" => {
                let rel = args.get("path").and_then(|v| v.as_str()).ok_or("missing path")?;
                let (sess, abs, _) = self.session_for_file(rel).await?;
                let uri = sess.sync_document(&abs, rel).await?;
                let res = sess
                    .request("textDocument/documentSymbol", json!({ "textDocument": { "uri": uri } }))
                    .await?;
                Ok(format_symbols(&res))
            }
            "lsp_workspace_symbols" => {
                let query = args.get("query").and_then(|v| v.as_str()).ok_or("missing query")?;
                if let Some(rel) = args.get("path").and_then(|v| v.as_str()) {
                    let (sess, _, _) = self.session_for_file(rel).await?;
                    let res = sess.request("workspace/symbol", json!({ "query": query })).await?;
                    return Ok(format_symbols(&res));
                }
                let sessions = self.sessions.lock().await;
                let Some(sess) = sessions.values().next().cloned() else {
                    return Ok("No active LSP session yet; call lsp_diagnostics on a file first.\n".into());
                };
                drop(sessions);
                let res = sess.request("workspace/symbol", json!({ "query": query })).await?;
                Ok(format_symbols(&res))
            }
            other => Err(format!("unknown LSP tool: {other}")),
        }
    }

    pub async fn statuses(&self) -> Vec<LspServerStatus> {
        let sessions = self.sessions.lock().await;
        let errors = self.errors.lock().await;
        let mut out = Vec::new();
        for def in &self.defs {
            let active = sessions.iter().find(|((id, _), _)| id == &def.id);
            if let Some((_, sess)) = active {
                let diag_count = sess.diagnostics.lock().await.len();
                out.push(LspServerStatus {
                    id: def.id.clone(),
                    command: def.command.clone(),
                    running: true,
                    root: Some(sess.root.display().to_string()),
                    diagnostics_files: diag_count,
                    error: None,
                });
            } else {
                out.push(LspServerDefStatus::from_def(def, errors.get(&def.id).cloned()));
            }
        }
        out
    }

    pub async fn shutdown(&self) {
        let mut guard = self.sessions.lock().await;
        for (_, sess) in guard.drain() {
            let _ = sess.request("shutdown", Value::Null).await;
            let _ = sess.notify("exit", Value::Null).await;
            sess._reader_task.abort();
            let mut child = sess.child.lock().await;
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

struct LspServerDefStatus;
impl LspServerDefStatus {
    fn from_def(def: &LspServerDef, error: Option<String>) -> LspServerStatus {
        LspServerStatus {
            id: def.id.clone(),
            command: def.command.clone(),
            running: false,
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

fn format_diagnostics(workspace: &Path, items: &[(String, Vec<Value>)], sev_filter: Option<&str>) -> String {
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
                x.as_str()
                    .map(|s| s.to_string())
                    .or_else(|| x.get("value").and_then(|v| v.as_str()).map(|s| s.to_string()))
            })
            .collect();
        if !parts.is_empty() {
            return parts.join("\n") + "\n";
        }
    }
    format!("{res}\n")
}

fn format_symbols(res: &Value) -> String {
    let Some(arr) = res.as_array() else {
        return "No symbols found.\n".into();
    };
    let mut lines = Vec::new();
    for item in arr.iter().take(80) {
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
        lines.push(format!("{name}\tkind={kind}\tline={line}"));
    }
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
            let lines: Vec<String> = mgr
                .defs
                .iter()
                .map(|d| {
                    format!(
                        "{}\tcmd={}\text=[{}]",
                        d.id,
                        d.command,
                        d.file_extensions.join(", ")
                    )
                })
                .collect();
            (0, lines.join("\n") + "\n", String::new())
        }
        "diagnostics" => {
            let rt = tokio::runtime::Runtime::new().expect("tokio");
            let args = match argv.get(2) {
                Some(p) => json!({ "path": p }),
                None => json!({}),
            };
            let res = rt.block_on(mgr.execute_tool("lsp_diagnostics", &args));
            rt.block_on(mgr.shutdown());
            match res {
                Ok(out) => (0, out, String::new()),
                Err(e) => (1, String::new(), format!("error: {e}\n")),
            }
        }
        "doctor" => {
            let rt = tokio::runtime::Runtime::new().expect("tokio");
            let mut lines = Vec::new();
            let mut code = 0i32;
            for def in &mgr.defs {
                let mut cmd = Command::new(&def.command);
                cmd.args(&def.args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    const CREATE_NO_WINDOW: u32 = 0x08000000;
                    cmd.creation_flags(CREATE_NO_WINDOW);
                }
                match cmd.spawn() {
                    Ok(mut child) => {
                        let _ = child.start_kill();
                        lines.push(format!("ok\t{}\tspawned", def.id));
                    }
                    Err(e) => {
                        code = 1;
                        lines.push(format!("FAIL\t{}\t{e}", def.id));
                    }
                }
            }
            rt.block_on(mgr.shutdown());
            (
                code,
                format!("LSP doctor (spawn probe)\n{}\n", lines.join("\n")),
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
        assert_eq!(pick_server_for_path(&defs, "src/main.rs").unwrap().id, "rust");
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
        let _guard = crate::security::TEST_ENV_LOCK.lock().unwrap();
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

        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let mgr = LspManager::new(&ws);
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");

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
}
