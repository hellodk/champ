//! Native MCP (Model Context Protocol) client supporting stdio, Streamable HTTP, and SSE transports.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::config_cmd::champ_home;

const MCP_TIMEOUT_SECS: u64 = 30;

const SAFE_MCP_ENV_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "COLORTERM",
    "TMPDIR",
    "TEMP",
    "TMP",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "SYSTEMROOT",
    "COMSPEC",
    "PATHEXT",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport {
    Stdio,
    Http,
    Sse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    pub transport: McpTransport,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub url: Option<String>,
    pub bearer_token: Option<String>,
    pub headers: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolSpec {
    pub server: String,
    pub name: String,
    pub qualified_name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(default)]
    pub read_only_hint: Option<bool>,
    #[serde(default)]
    pub destructive_hint: Option<bool>,
}

impl McpToolSpec {
    /// Fail closed: only tools explicitly annotated read-only (and non-destructive) qualify.
    pub fn is_safe_read_only(&self) -> bool {
        self.read_only_hint == Some(true) && self.destructive_hint != Some(true)
    }
}

pub type McpToolRegistration = McpToolSpec;
pub type McpHub = McpManager;

pub fn build_safe_mcp_env(extra: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env = HashMap::new();
    for key in SAFE_MCP_ENV_KEYS {
        if let Ok(val) = std::env::var(key) {
            env.insert((*key).into(), val);
        }
    }
    for (k, v) in extra {
        env.insert(k.clone(), v.clone());
    }
    env
}

pub fn validate_sse_gateway_url(url: &str) -> Result<(), String> {
    if std::env::var("CHAMP_ALLOW_PRIVATE_MCP").ok().as_deref() == Some("1") {
        return Ok(());
    }
    let parsed = reqwest::Url::parse(url.trim())
        .map_err(|_| format!("MCP SSE/HTTP URL is invalid: {url}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("MCP SSE/HTTP URL must use http or https".to_string());
    }
    let raw_host = parsed.host_str().unwrap_or("");
    let host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty()
        || matches!(host.as_str(), "localhost" | "localhost.localdomain")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".localhost")
    {
        return Err(format!("refused private MCP SSE/HTTP URL: {url}"));
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if is_disallowed_ip(&ip) {
            return Err(format!("refused private MCP SSE/HTTP IP: {url}"));
        }
        return Ok(());
    }
    // Check DNS resolution when resolvable to prevent DNS-based loopback/metadata SSRF.
    let port = parsed.port_or_known_default().unwrap_or(80);
    if let Ok(addrs) = std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), port)) {
        for addr in addrs {
            if is_disallowed_ip(&addr.ip()) {
                return Err(format!("refused DNS resolving to private MCP IP: {url}"));
            }
        }
    }
    Ok(())
}

fn is_disallowed_ip(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (64..=127).contains(&o[1]))
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(&std::net::IpAddr::V4(mapped));
            }
            let segs = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (segs[0] & 0xfe00) == 0xfc00
                || (segs[0] & 0xffc0) == 0xfe80
        }
    }
}

fn same_origin(a: &str, b: &str) -> bool {
    let (Ok(ua), Ok(ub)) = (reqwest::Url::parse(a), reqwest::Url::parse(b)) else {
        return false;
    };
    ua.scheme() == ub.scheme()
        && ua.host_str().map(|h| h.to_ascii_lowercase())
            == ub.host_str().map(|h| h.to_ascii_lowercase())
        && ua.port_or_known_default() == ub.port_or_known_default()
}

#[derive(Debug, Clone, Serialize)]
pub struct McpServerStatus {
    pub name: String,
    pub transport: String,
    pub connected: bool,
    pub tool_count: usize,
    pub resource_count: usize,
    pub prompt_count: usize,
    pub error: Option<String>,
}

fn resolve_env_value(raw: &str, allow_env: bool) -> String {
    if !allow_env {
        return raw.to_string();
    }
    if let Some(var) = raw.strip_prefix("env:") {
        std::env::var(var.trim()).unwrap_or_default()
    } else if let Some(inner) = raw.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
        std::env::var(inner.trim()).unwrap_or_default()
    } else {
        raw.to_string()
    }
}

fn parse_server_entry(name: &str, v: &Value, allow_env: bool) -> Option<McpServerConfig> {
    if v.get("disabled").and_then(|b| b.as_bool()) == Some(true) {
        return None;
    }
    let command = v
        .get("command")
        .and_then(|s| s.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let url = v
        .get("url")
        .or_else(|| v.get("baseUrl"))
        .and_then(|s| s.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let transport = match v
        .get("transport")
        .or_else(|| v.get("type"))
        .and_then(|s| s.as_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("sse") => McpTransport::Sse,
        Some("http") | Some("streamable-http") => McpTransport::Http,
        Some("stdio") => McpTransport::Stdio,
        _ if url.is_some() => {
            if url.as_deref().is_some_and(|u| u.ends_with("/sse")) {
                McpTransport::Sse
            } else {
                McpTransport::Http
            }
        }
        _ if command.is_some() => McpTransport::Stdio,
        _ => return None,
    };

    let args = v
        .get("args")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(|s| resolve_env_value(s, allow_env)))
                .collect()
        })
        .unwrap_or_default();

    let mut env = HashMap::new();
    if let Some(obj) = v.get("env").and_then(|e| e.as_object()) {
        for (k, val) in obj {
            if let Some(s) = val.as_str() {
                env.insert(k.clone(), resolve_env_value(s, allow_env));
            }
        }
    }

    let mut headers = HashMap::new();
    if let Some(obj) = v.get("headers").and_then(|e| e.as_object()) {
        for (k, val) in obj {
            if let Some(s) = val.as_str() {
                headers.insert(k.clone(), resolve_env_value(s, allow_env));
            }
        }
    }

    let bearer_token = v
        .get("auth")
        .and_then(|a| a.get("token"))
        .and_then(|t| t.as_str())
        .map(|s| resolve_env_value(s, allow_env))
        .or_else(|| {
            v.get("bearerToken")
                .and_then(|t| t.as_str())
                .map(|s| resolve_env_value(s, allow_env))
        });

    Some(McpServerConfig {
        name: name.to_string(),
        transport,
        command,
        args,
        env,
        url,
        bearer_token,
        headers,
    })
}

fn parse_mcp_doc(doc: &Value, out: &mut HashMap<String, McpServerConfig>, allow_env: bool) {
    if let Some(obj) = doc.get("mcpServers").and_then(|v| v.as_object()) {
        for (name, val) in obj {
            if let Some(cfg) = parse_server_entry(name, val, allow_env) {
                out.insert(name.clone(), cfg);
            }
        }
    }
    if let Some(obj) = doc.get("servers").and_then(|v| v.as_object()) {
        for (name, val) in obj {
            if let Some(cfg) = parse_server_entry(name, val, allow_env) {
                out.insert(name.clone(), cfg);
            }
        }
    } else if let Some(arr) = doc.get("servers").and_then(|v| v.as_array()) {
        for val in arr {
            if let Some(name) = val.get("name").and_then(|n| n.as_str()) {
                if let Some(cfg) = parse_server_entry(name, val, allow_env) {
                    out.insert(name.to_string(), cfg);
                }
            }
        }
    }
}

/// Load MCP server configs from `~/.champ/config.yaml`, `~/.champ/mcp.json`, and (when trusted) `<ws>/champ.json` + `<ws>/.champ/mcp.json`.
pub fn load_mcp_configs(workspace: &Path) -> Vec<McpServerConfig> {
    let mut merged = HashMap::new();
    if let Ok(yaml_raw) = fs::read_to_string(crate::config_cmd::config_path()) {
        if let Ok(yaml_doc) = serde_yaml::from_str::<Value>(&yaml_raw) {
            if let Some(mcp_sec) = yaml_doc.get("mcp") {
                parse_mcp_doc(mcp_sec, &mut merged, true);
            }
        }
    }
    if let Ok(raw) = fs::read_to_string(champ_home().join(".champ").join("mcp.json")) {
        if let Ok(doc) = serde_json::from_str::<Value>(&raw) {
            parse_mcp_doc(&doc, &mut merged, true);
        }
    }
    if crate::security::is_workspace_trusted(workspace) {
        for path in [
            workspace.join("champ.json"),
            workspace.join(".champ").join("mcp.json"),
        ] {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(doc) = serde_json::from_str::<Value>(&raw) {
                    // Never allow workspace files to expand arbitrary process secrets.
                    parse_mcp_doc(&doc, &mut merged, false);
                }
            }
        }
    }
    let mut list: Vec<McpServerConfig> = merged.into_values().collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

struct StdioConn {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

struct HttpConn {
    client: Client,
    url: String,
    session_id: Option<String>,
    bearer: Option<String>,
    headers: HashMap<String, String>,
}

struct SseConn {
    client: Client,
    sse_url: String,
    post_url: Mutex<Option<String>>,
    bearer: Option<String>,
    headers: HashMap<String, String>,
    pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>>,
    _reader_task: tokio::task::JoinHandle<()>,
}

impl Drop for SseConn {
    fn drop(&mut self) {
        self._reader_task.abort();
    }
}

enum ConnInner {
    Stdio(Mutex<StdioConn>),
    Http(Mutex<HttpConn>),
    Sse(SseConn),
}

struct ConnectedServer {
    _config: McpServerConfig,
    inner: ConnInner,
    next_id: AtomicU64,
    tools: Vec<McpToolSpec>,
    resource_count: usize,
    prompt_count: usize,
}

impl ConnectedServer {
    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        match &self.inner {
            ConnInner::Stdio(lock) => {
                let mut conn = lock.lock().await;
                let line = format!("{req}\n");
                conn.stdin
                    .write_all(line.as_bytes())
                    .await
                    .map_err(|e| format!("mcp stdio write: {e}"))?;
                conn.stdin
                    .flush()
                    .await
                    .map_err(|e| format!("mcp stdio flush: {e}"))?;

                let deadline = Duration::from_secs(MCP_TIMEOUT_SECS);
                tokio::time::timeout(deadline, async {
                    let mut buf = String::new();
                    loop {
                        buf.clear();
                        let n = conn
                            .stdout
                            .read_line(&mut buf)
                            .await
                            .map_err(|e| format!("mcp stdio read: {e}"))?;
                        if n == 0 {
                            return Err("mcp server closed stdout".to_string());
                        }
                        let trimmed = buf.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        if msg.get("id").and_then(|v| v.as_u64()) == Some(id) {
                            return extract_rpc_result(msg);
                        }
                    }
                })
                .await
                .map_err(|_| format!("mcp stdio request {method} timed out"))?
            }
            ConnInner::Http(lock) => {
                let mut conn = lock.lock().await;
                let mut builder = conn
                    .client
                    .post(&conn.url)
                    .header("Accept", "application/json, text/event-stream")
                    .json(&req);
                if let Some(sid) = &conn.session_id {
                    builder = builder.header("Mcp-Session-Id", sid);
                }
                if let Some(tok) = &conn.bearer {
                    builder = builder.bearer_auth(tok);
                }
                for (k, v) in &conn.headers {
                    builder = builder.header(k, v);
                }
                let resp = builder.send().await.map_err(|e| e.to_string())?;
                if let Some(sid) = resp
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|v| v.to_str().ok())
                {
                    conn.session_id = Some(sid.to_string());
                }
                if !resp.status().is_success() {
                    let status = resp.status();
                    let text = resp.text().await.unwrap_or_default();
                    return Err(format!("MCP HTTP {status}: {text}"));
                }
                let ct = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ct.contains("text/event-stream") {
                    let body = resp.text().await.map_err(|e| e.to_string())?;
                    for line in body.lines() {
                        if let Some(data) = line.strip_prefix("data:") {
                            if let Ok(msg) = serde_json::from_str::<Value>(data.trim()) {
                                if msg.get("id").and_then(|v| v.as_u64()) == Some(id) {
                                    return extract_rpc_result(msg);
                                }
                            }
                        }
                    }
                    Err("MCP HTTP SSE response contained no matching id".into())
                } else {
                    let msg: Value = resp.json().await.map_err(|e| e.to_string())?;
                    extract_rpc_result(msg)
                }
            }
            ConnInner::Sse(sse) => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                {
                    let mut p = sse.pending.lock().await;
                    p.insert(id, tx);
                }
                let post_url = {
                    let guard = sse.post_url.lock().await;
                    guard.clone().unwrap_or_else(|| sse.sse_url.clone())
                };
                let mut builder = sse.client.post(&post_url).json(&req);
                if let Some(tok) = &sse.bearer {
                    builder = builder.bearer_auth(tok);
                }
                for (k, v) in &sse.headers {
                    builder = builder.header(k, v);
                }
                let resp = match builder.send().await {
                    Ok(r) => r,
                    Err(e) => {
                        sse.pending.lock().await.remove(&id);
                        return Err(e.to_string());
                    }
                };
                if !resp.status().is_success() {
                    sse.pending.lock().await.remove(&id);
                    return Err(format!("MCP SSE POST HTTP {}", resp.status()));
                }
                // Some SSE servers return direct JSON on POST instead of pushing over the SSE stream.
                let ct = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ct.contains("application/json") {
                    if let Ok(msg) = resp.json::<Value>().await {
                        if msg.get("id").and_then(|v| v.as_u64()) == Some(id) {
                            sse.pending.lock().await.remove(&id);
                            return extract_rpc_result(msg);
                        }
                    }
                }
                let msg = match tokio::time::timeout(Duration::from_secs(MCP_TIMEOUT_SECS), rx).await {
                    Ok(Ok(m)) => m,
                    Ok(Err(_)) => return Err("mcp sse stream closed".to_string()),
                    Err(_) => {
                        sse.pending.lock().await.remove(&id);
                        return Err(format!("mcp sse request {method} timed out"));
                    }
                };
                extract_rpc_result(msg)
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) {
        let note = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        });
        match &self.inner {
            ConnInner::Stdio(lock) => {
                let mut conn = lock.lock().await;
                let line = format!("{note}\n");
                let _ = conn.stdin.write_all(line.as_bytes()).await;
                let _ = conn.stdin.flush().await;
            }
            ConnInner::Http(lock) => {
                let conn = lock.lock().await;
                let mut b = conn.client.post(&conn.url).json(&note);
                if let Some(sid) = &conn.session_id {
                    b = b.header("Mcp-Session-Id", sid);
                }
                if let Some(tok) = &conn.bearer {
                    b = b.bearer_auth(tok);
                }
                for (k, v) in &conn.headers {
                    b = b.header(k, v);
                }
                let _ = b.send().await;
            }
            ConnInner::Sse(sse) => {
                let post_url = sse
                    .post_url
                    .lock()
                    .await
                    .clone()
                    .unwrap_or_else(|| sse.sse_url.clone());
                let mut b = sse.client.post(&post_url).json(&note);
                if let Some(tok) = &sse.bearer {
                    b = b.bearer_auth(tok);
                }
                for (k, v) in &sse.headers {
                    b = b.header(k, v);
                }
                let _ = b.send().await;
            }
        }
    }
}

fn extract_rpc_result(msg: Value) -> Result<Value, String> {
    if let Some(err) = msg.get("error") {
        let code = err.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
        let text = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown MCP error");
        return Err(format!("MCP error ({code}): {text}"));
    }
    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
}

fn sanitize_tool_segment(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
struct McpToolIndexEntry {
    server: String,
    raw_name: String,
    read_only: bool,
}

pub struct McpManager {
    servers: HashMap<String, Arc<ConnectedServer>>,
    errors: HashMap<String, String>,
    tool_index: HashMap<String, McpToolIndexEntry>,
    configs: Vec<McpServerConfig>,
}

impl McpManager {
    pub async fn connect_workspace_async(workspace: &Path) -> Self {
        let configs = load_mcp_configs(workspace);
        Self::connect_configs(configs).await
    }

    pub fn connect_workspace(workspace: &Path) -> Self {
        let ws = workspace.to_path_buf();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            tokio::task::block_in_place(|| handle.block_on(Self::connect_workspace_async(&ws)))
        } else {
            let rt = tokio::runtime::Runtime::new().expect("tokio");
            rt.block_on(Self::connect_workspace_async(&ws))
        }
    }

    pub async fn connect_configs(configs: Vec<McpServerConfig>) -> Self {
        let mut servers = HashMap::new();
        let mut errors = HashMap::new();
        let mut tool_index = HashMap::new();

        for cfg in &configs {
            match connect_one(cfg).await {
                Ok(conn) => {
                    for t in &conn.tools {
                        if tool_index.contains_key(&t.qualified_name) {
                            eprintln!(
                                "champ: ignoring duplicate MCP tool registration '{}'",
                                t.qualified_name
                            );
                            continue;
                        }
                        tool_index.insert(
                            t.qualified_name.clone(),
                            McpToolIndexEntry {
                                server: cfg.name.clone(),
                                raw_name: t.name.clone(),
                                read_only: t.is_safe_read_only(),
                            },
                        );
                    }
                    servers.insert(cfg.name.clone(), Arc::new(conn));
                }
                Err(e) => {
                    errors.insert(cfg.name.clone(), e);
                }
            }
        }

        Self {
            servers,
            errors,
            tool_index,
            configs,
        }
    }

    pub fn tool_specs(&self) -> Vec<Value> {
        self.tool_specs_for_mode(false)
    }

    pub fn tool_specs_for_mode(&self, read_only: bool) -> Vec<Value> {
        let mut out = Vec::new();
        for conn in self.servers.values() {
            for t in &conn.tools {
                if read_only && !t.is_safe_read_only() {
                    continue;
                }
                out.push(json!({
                    "type": "function",
                    "function": {
                        "name": t.qualified_name,
                        "description": format!("[MCP:{}] {}", t.server, t.description),
                        "parameters": t.input_schema
                    }
                }));
            }
        }
        out.sort_by(|a, b| {
            let na = a["function"]["name"].as_str().unwrap_or("");
            let nb = b["function"]["name"].as_str().unwrap_or("");
            na.cmp(nb)
        });
        out
    }

    pub fn has_tool(&self, qualified_name: &str) -> bool {
        self.tool_index.contains_key(qualified_name)
    }

    pub fn is_read_only_tool(&self, qualified_name: &str) -> bool {
        self.tool_index
            .get(qualified_name)
            .is_some_and(|e| e.read_only)
    }

    pub fn statuses(&self) -> Vec<McpServerStatus> {
        let mut out = Vec::new();
        for cfg in &self.configs {
            if let Some(conn) = self.servers.get(&cfg.name) {
                out.push(McpServerStatus {
                    name: cfg.name.clone(),
                    transport: format!("{:?}", cfg.transport).to_ascii_lowercase(),
                    connected: true,
                    tool_count: conn.tools.len(),
                    resource_count: conn.resource_count,
                    prompt_count: conn.prompt_count,
                    error: None,
                });
            } else {
                out.push(McpServerStatus {
                    name: cfg.name.clone(),
                    transport: format!("{:?}", cfg.transport).to_ascii_lowercase(),
                    connected: false,
                    tool_count: 0,
                    resource_count: 0,
                    prompt_count: 0,
                    error: self.errors.get(&cfg.name).cloned(),
                });
            }
        }
        out
    }

    pub fn list_tools(&self) -> Vec<McpToolSpec> {
        let mut out = Vec::new();
        for conn in self.servers.values() {
            out.extend(conn.tools.iter().cloned());
        }
        out.sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
        out
    }

    pub async fn call_tool(&self, qualified_name: &str, args: &Value) -> Result<String, String> {
        let entry = self
            .tool_index
            .get(qualified_name)
            .ok_or_else(|| format!("unknown MCP tool: {qualified_name}"))?;
        let conn = self
            .servers
            .get(&entry.server)
            .ok_or_else(|| format!("MCP server {} not connected", entry.server))?;
        let res = conn
            .request(
                "tools/call",
                json!({
                    "name": entry.raw_name,
                    "arguments": args
                }),
            )
            .await?;
        let is_err = res
            .get("isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut lines = Vec::new();
        if let Some(content) = res.get("content").and_then(|v| v.as_array()) {
            for block in content {
                match block.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                    "text" => {
                        if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                            lines.push(t.to_string());
                        }
                    }
                    "resource" => {
                        let uri = block.get("uri").and_then(|v| v.as_str()).unwrap_or("");
                        lines.push(format!("[resource: {uri}]"));
                    }
                    other => lines.push(format!("[{other}]")),
                }
            }
        }
        let text = if lines.is_empty() {
            res.to_string()
        } else {
            lines.join("\n")
        };
        if is_err {
            Err(text)
        } else {
            Ok(text)
        }
    }

    pub async fn shutdown(&mut self) {
        for (_, conn) in self.servers.drain() {
            match &conn.inner {
                ConnInner::Stdio(lock) => {
                    let mut c = lock.lock().await;
                    let _ = c.child.kill().await;
                    let _ = c.child.wait().await;
                }
                ConnInner::Sse(sse) => {
                    sse._reader_task.abort();
                }
                ConnInner::Http(_) => {}
            }
        }
    }
}

pub async fn build_pinned_http_client(url: &str) -> Result<Client, String> {
    validate_sse_gateway_url(url)?;
    let mut builder = Client::builder()
        .timeout(Duration::from_secs(MCP_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none());
    let allow_private = std::env::var("CHAMP_ALLOW_PRIVATE_MCP").ok().as_deref() == Some("1");
    if !allow_private {
        let parsed = reqwest::Url::parse(url.trim())
            .map_err(|_| format!("MCP SSE/HTTP URL is invalid: {url}"))?;
        if let Some(raw_host) = parsed.host_str() {
            let host = raw_host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim_end_matches('.');
            if host.parse::<std::net::IpAddr>().is_err() {
                let port = parsed.port_or_known_default().unwrap_or(443);
                let addrs: Vec<std::net::SocketAddr> =
                    tokio::net::lookup_host((host, port))
                        .await
                        .map_err(|e| format!("MCP DNS lookup failed for {host}: {e}"))?
                        .collect();
                if addrs.is_empty() {
                    return Err(format!("MCP DNS lookup returned no addresses for {host}"));
                }
                for addr in &addrs {
                    if is_disallowed_ip(&addr.ip()) {
                        return Err(format!("refused DNS resolving to private MCP IP: {url}"));
                    }
                }
                builder = builder.resolve_to_addrs(host, &addrs);
            }
        }
    }
    builder.build().map_err(|e| e.to_string())
}

async fn connect_one(cfg: &McpServerConfig) -> Result<ConnectedServer, String> {
    let inner = match cfg.transport {
        McpTransport::Stdio => {
            let cmd_name = cfg
                .command
                .as_deref()
                .ok_or_else(|| format!("MCP server {}: missing command", cfg.name))?;
            let mut cmd = Command::new(cmd_name);
            cmd.args(&cfg.args)
                .env_clear()
                .kill_on_drop(true)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            for (k, v) in build_safe_mcp_env(&cfg.env) {
                cmd.env(k, v);
            }
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("failed to start {}: {e}", cfg.name))?;
            let stdin = child.stdin.take().ok_or("missing mcp stdin")?;
            let stdout = child.stdout.take().ok_or("missing mcp stdout")?;
            ConnInner::Stdio(Mutex::new(StdioConn {
                child,
                stdin,
                stdout: BufReader::new(stdout),
            }))
        }
        McpTransport::Http => {
            let url = cfg
                .url
                .clone()
                .ok_or_else(|| format!("MCP server {}: missing url", cfg.name))?;
            let client = build_pinned_http_client(&url).await?;
            ConnInner::Http(Mutex::new(HttpConn {
                client,
                url,
                session_id: None,
                bearer: cfg.bearer_token.clone(),
                headers: cfg.headers.clone(),
            }))
        }
        McpTransport::Sse => {
            let sse_url = cfg
                .url
                .clone()
                .ok_or_else(|| format!("MCP server {}: missing url", cfg.name))?;
            let client = build_pinned_http_client(&sse_url).await?;
            let mut req = client.get(&sse_url).header("Accept", "text/event-stream");
            if let Some(tok) = &cfg.bearer_token {
                req = req.bearer_auth(tok);
            }
            for (k, v) in &cfg.headers {
                req = req.header(k, v);
            }
            let resp = req.send().await.map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("MCP SSE HTTP {}", resp.status()));
            }
            let pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>> =
                Arc::new(Mutex::new(HashMap::new()));
            let post_url = Arc::new(Mutex::new(None::<String>));
            let (ep_tx, ep_rx) = tokio::sync::oneshot::channel::<()>();
            let pending_bg = Arc::clone(&pending);
            let post_bg = Arc::clone(&post_url);
            let base_sse = sse_url.clone();
            let reader_task = tokio::spawn(async move {
                let mut stream = resp.bytes_stream();
                let mut raw_buf: Vec<u8> = Vec::new();
                const MAX_SSE_LINE_BUF: usize = 16 * 1024 * 1024;
                let mut ev_type = String::new();
                let mut ep_tx_opt = Some(ep_tx);
                while let Some(Ok(chunk)) = stream.next().await {
                    if raw_buf.len() + chunk.len() > MAX_SSE_LINE_BUF {
                        eprintln!("champ: MCP SSE line buffer exceeded 16 MiB; closing stream");
                        break;
                    }
                    raw_buf.extend_from_slice(&chunk);
                    while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
                        let slice: Vec<u8> = raw_buf.drain(..=pos).collect();
                        let line = String::from_utf8_lossy(&slice)
                            .trim_end_matches(['\r', '\n'])
                            .to_string();
                        if line.is_empty() {
                            ev_type.clear();
                            continue;
                        }
                        if let Some(et) = line.strip_prefix("event:") {
                            ev_type = et.trim().to_string();
                        } else if let Some(data) = line.strip_prefix("data:") {
                            let d = data.trim();
                            if ev_type == "endpoint" {
                                let resolved = if d.starts_with("http://") || d.starts_with("https://") {
                                    d.to_string()
                                } else {
                                    resolve_relative_url(&base_sse, d)
                                };
                                if same_origin(&base_sse, &resolved)
                                    && validate_sse_gateway_url(&resolved).is_ok()
                                {
                                    *post_bg.lock().await = Some(resolved);
                                }
                                if let Some(tx) = ep_tx_opt.take() {
                                    let _ = tx.send(());
                                }
                            } else if let Ok(msg) = serde_json::from_str::<Value>(d) {
                                if let Some(id) = msg.get("id").and_then(|v| v.as_u64()) {
                                    if let Some(tx) = pending_bg.lock().await.remove(&id) {
                                        let _ = tx.send(msg);
                                    }
                                }
                            }
                        }
                    }
                }
                pending_bg.lock().await.clear();
            });
            let _ = tokio::time::timeout(Duration::from_secs(3), ep_rx).await;
            let resolved_post = post_url.lock().await.clone();
            ConnInner::Sse(SseConn {
                client,
                sse_url,
                post_url: Mutex::new(resolved_post),
                bearer: cfg.bearer_token.clone(),
                headers: cfg.headers.clone(),
                pending,
                _reader_task: reader_task,
            })
        }
    };

    let mut conn = ConnectedServer {
        _config: cfg.clone(),
        inner,
        next_id: AtomicU64::new(1),
        tools: Vec::new(),
        resource_count: 0,
        prompt_count: 0,
    };

    let _init = conn
        .request(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "champ", "version": crate::version_string() }
            }),
        )
        .await?;
    conn.notify("notifications/initialized", json!({})).await;

    let tools_res = conn.request("tools/list", json!({})).await?;
    if let Some(arr) = tools_res.get("tools").and_then(|v| v.as_array()) {
        for t in arr {
            let Some(name) = t.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let desc = t
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let input_schema = t
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            let annotations = t.get("annotations");
            let read_only_hint = annotations
                .and_then(|a| a.get("readOnlyHint"))
                .and_then(|v| v.as_bool());
            let destructive_hint = annotations
                .and_then(|a| a.get("destructiveHint"))
                .and_then(|v| v.as_bool());
            let qualified = format!(
                "mcp_{}__{}",
                sanitize_tool_segment(&cfg.name),
                sanitize_tool_segment(name)
            );
            conn.tools.push(McpToolSpec {
                server: cfg.name.clone(),
                name: name.to_string(),
                qualified_name: qualified,
                description: desc,
                input_schema,
                read_only_hint,
                destructive_hint,
            });
        }
    }
    if let Ok(res) = conn.request("resources/list", json!({})).await {
        conn.resource_count = res
            .get("resources")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
    }
    if let Ok(res) = conn.request("prompts/list", json!({})).await {
        conn.prompt_count = res
            .get("prompts")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
    }

    Ok(conn)
}

fn resolve_relative_url(base: &str, rel: &str) -> String {
    if let Ok(b) = reqwest::Url::parse(base) {
        if let Ok(joined) = b.join(rel) {
            return joined.to_string();
        }
    }
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        rel.trim_start_matches('/')
    )
}

pub fn run_mcp_cli(workspace: &Path, argv: &[String]) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("status");
    match sub {
        "serve" => {
            let read_only = argv.iter().any(|a| a == "--read-only");
            let code = crate::mcp_server::run_mcp_server_sync(workspace, read_only);
            (code, String::new(), String::new())
        }
        "list" | "status" => {
            let rt = tokio::runtime::Runtime::new().expect("tokio");
            let mut mgr = rt.block_on(McpManager::connect_workspace_async(workspace));
            let statuses = mgr.statuses();
            rt.block_on(mgr.shutdown());
            if statuses.is_empty() {
                return (
                    0,
                    "No MCP servers configured (.champ/mcp.json).\n".into(),
                    String::new(),
                );
            }
            let lines: Vec<String> = statuses
                .iter()
                .map(|s| {
                    if s.connected {
                        format!(
                            "{} [{}] connected — {} tools, {} resources, {} prompts",
                            s.name, s.transport, s.tool_count, s.resource_count, s.prompt_count
                        )
                    } else {
                        format!(
                            "{} [{}] disconnected — {}",
                            s.name,
                            s.transport,
                            s.error.as_deref().unwrap_or("error")
                        )
                    }
                })
                .collect();
            (0, lines.join("\n") + "\n", String::new())
        }
        "tools" => {
            let rt = tokio::runtime::Runtime::new().expect("tokio");
            let mut mgr = rt.block_on(McpManager::connect_workspace_async(workspace));
            let tools = mgr.list_tools();
            rt.block_on(mgr.shutdown());
            if tools.is_empty() {
                return (0, "No MCP tools discovered.\n".into(), String::new());
            }
            let lines: Vec<String> = tools
                .iter()
                .map(|t| format!("{}\t{}", t.qualified_name, t.description))
                .collect();
            (0, lines.join("\n") + "\n", String::new())
        }
        "call" => {
            let Some(tool_name) = argv.get(2) else {
                return (2, String::new(), "usage: champ mcp call <qualified_tool> [json_args]\n".into());
            };
            let args: Value = argv
                .get(3)
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            let rt = tokio::runtime::Runtime::new().expect("tokio");
            let mut mgr = rt.block_on(McpManager::connect_workspace_async(workspace));
            let call_res = rt.block_on(mgr.call_tool(tool_name, &args));
            rt.block_on(mgr.shutdown());
            match call_res {
                Ok(out) => (0, format!("{out}\n"), String::new()),
                Err(e) => (1, String::new(), format!("error: {e}\n")),
            }
        }
        other => (
            2,
            String::new(),
            format!("unknown mcp subcommand: {other} (expected status|list|tools|call|serve)\n"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EnvRestore(Vec<(&'static str, Option<String>)>);
    impl EnvRestore {
        fn capture(keys: &[&'static str]) -> Self {
            Self(keys.iter().map(|&k| (k, std::env::var(k).ok())).collect())
        }
    }
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            for (k, v) in &self.0 {
                if let Some(val) = v {
                    std::env::set_var(k, val);
                } else {
                    std::env::remove_var(k);
                }
            }
        }
    }

    #[test]
    fn loads_mcp_json_configs_across_transports() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = EnvRestore::capture(&["CHAMP_TRUST_WORKSPACE"]);
        let ws = std::env::temp_dir().join(format!("champ-mcp-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(
            ws.join(".champ/mcp.json"),
            r#"{
              "mcpServers": {
                "local": { "command": "echo", "args": ["hi"] },
                "remote_http": { "transport": "http", "url": "http://127.0.0.1:9000/mcp" },
                "remote_sse": { "transport": "sse", "url": "http://127.0.0.1:9001/sse" }
              }
            }"#,
        )
        .unwrap();
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert!(load_mcp_configs(&ws).is_empty());

        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let cfgs = load_mcp_configs(&ws);
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert_eq!(cfgs.len(), 3);
        assert_eq!(cfgs[0].transport, McpTransport::Stdio);
        assert_eq!(cfgs[1].transport, McpTransport::Http);
        assert_eq!(cfgs[2].transport, McpTransport::Sse);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn safe_env_strips_parent_secrets() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = EnvRestore::capture(&["PATH", "ANTHROPIC_API_KEY"]);
        std::env::set_var("PATH", "/usr/bin");
        std::env::set_var("ANTHROPIC_API_KEY", "secret");
        let env = build_safe_mcp_env(&HashMap::from([(
            "SERVER_TOKEN".into(),
            "explicit".into(),
        )]));
        assert_eq!(env.get("PATH"), Some(&"/usr/bin".to_string()));
        assert_eq!(env.get("SERVER_TOKEN"), Some(&"explicit".to_string()));
        assert!(!env.contains_key("ANTHROPIC_API_KEY"));
    }

    #[test]
    fn blocks_private_sse_by_default() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = EnvRestore::capture(&["CHAMP_ALLOW_PRIVATE_MCP"]);
        assert!(validate_sse_gateway_url("http://127.0.0.1:3000").is_err());
        assert!(validate_sse_gateway_url("http://[::ffff:127.0.0.1]:3000").is_err());
        assert!(validate_sse_gateway_url("http://[fe80::1]/").is_err());
        assert!(validate_sse_gateway_url("http://100.64.0.1/").is_err());
        assert!(validate_sse_gateway_url("http://169.254.169.254/latest").is_err());
        std::env::set_var("CHAMP_ALLOW_PRIVATE_MCP", "1");
        assert!(validate_sse_gateway_url("http://127.0.0.1:3000").is_ok());
        std::env::remove_var("CHAMP_ALLOW_PRIVATE_MCP");
    }

    #[test]
    fn mcp_tool_names_and_read_only_capability_classification() {
        let ro = McpToolRegistration {
            server: "demo".into(),
            name: "ping".into(),
            qualified_name: "mcp_demo__ping".into(),
            description: "ping".into(),
            input_schema: json!({}),
            read_only_hint: Some(true),
            destructive_hint: None,
        };
        assert!(ro.qualified_name.starts_with("mcp_"));
        assert!(ro.is_safe_read_only());

        let unannotated = McpToolRegistration {
            read_only_hint: None,
            ..ro.clone()
        };
        assert!(!unannotated.is_safe_read_only());

        let destructive_ro = McpToolRegistration {
            destructive_hint: Some(true),
            ..ro
        };
        assert!(!destructive_ro.is_safe_read_only());
    }

    #[tokio::test]
    async fn http_mcp_blocks_redirects_and_pinned_private_urls() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = EnvRestore::capture(&["CHAMP_ALLOW_PRIVATE_MCP"]);
        std::env::remove_var("CHAMP_ALLOW_PRIVATE_MCP");
        assert!(build_pinned_http_client("http://127.0.0.1:9999/mcp").await.is_err());

        // Start local HTTP server that responds with 302 redirect to localhost metadata/loopback.
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper::{Response, StatusCode};
        use hyper_util::rt::TokioIo;
        use http_body_util::Full;
        use bytes::Bytes;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let io = TokioIo::new(stream);
                tokio::spawn(async move {
                    let svc = service_fn(|_req| async {
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::FOUND)
                                .header("Location", "http://169.254.169.254/latest")
                                .body(Full::new(Bytes::new()))
                                .unwrap(),
                        )
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        std::env::set_var("CHAMP_ALLOW_PRIVATE_MCP", "1");
        let cfg = McpServerConfig {
            name: "redir".into(),
            transport: McpTransport::Http,
            command: None,
            args: vec![],
            env: HashMap::new(),
            url: Some(format!("http://{addr}/mcp")),
            bearer_token: None,
            headers: HashMap::new(),
        };
        let mgr = McpManager::connect_configs(vec![cfg]).await;
        std::env::remove_var("CHAMP_ALLOW_PRIVATE_MCP");
        assert!(!mgr.statuses().first().is_some_and(|s| s.connected));
        srv.abort();
    }
}
