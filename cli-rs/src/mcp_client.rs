//! Native MCP (Model Context Protocol) client supporting stdio, Streamable HTTP, and SSE transports.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::config_cmd::champ_home;

const MCP_TIMEOUT_SECS: u64 = 30;
const MAX_MCP_STDIO_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_MCP_TOOLS_PER_SERVER: usize = 256;
const MAX_MCP_TOOL_NAME_LEN: usize = 128;
const MAX_MCP_TOOL_DESC_CHARS: usize = 2_048;
const MAX_MCP_TOOL_SCHEMA_BYTES: usize = 32 * 1024;
const MAX_MCP_TOOL_SCHEMA_DEPTH: usize = 16;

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
    #[serde(default)]
    pub allow_channel_events: bool,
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

/// Maximum HTTP MCP response body size (4 MiB) to prevent memory exhaustion.
const MAX_MCP_HTTP_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum HTTP MCP error response body size (64 KiB).
const MAX_MCP_HTTP_ERROR_BYTES: usize = 64 * 1024;

/// Stream-read an HTTP response body with a strict byte ceiling, rejecting oversized payloads
/// before buffering or JSON/SSE parsing.
async fn read_http_response_limited(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(format!(
                "MCP HTTP response too large ({len} bytes exceeds {max_bytes}-byte limit)"
            ));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("MCP HTTP response exceeded {max_bytes}-byte limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

impl McpToolSpec {
    /// Advisory hint only: reflects server-advertised `readOnlyHint` and `destructiveHint`.
    /// Callers MUST NOT use this for authorization or approval bypass.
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

fn validate_sse_url_syntax(url: &str) -> Result<Option<(String, u16)>, String> {
    if std::env::var("CHAMP_ALLOW_PRIVATE_MCP").ok().as_deref() == Some("1") {
        return Ok(None);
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
        return Ok(None);
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    Ok(Some((host, port)))
}

pub async fn validate_sse_gateway_url_async(
    url: &str,
) -> Result<Option<(String, Vec<std::net::SocketAddr>)>, String> {
    let Some((host, port)) = validate_sse_url_syntax(url)? else {
        return Ok(None);
    };
    let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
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
    Ok(Some((host, addrs)))
}

pub fn validate_sse_gateway_url(url: &str) -> Result<(), String> {
    let Some((host, port)) = validate_sse_url_syntax(url)? else {
        return Ok(());
    };
    // Perform async DNS check via Tokio lookup_host without blocking ToSocketAddrs.
    let res = match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| {
                handle.block_on(async move {
                    tokio::net::lookup_host((host.as_str(), port))
                        .await
                        .map(|iter| iter.collect::<Vec<_>>())
                })
            })
        }
        Ok(_) => std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(std::io::Error::other)?;
            rt.block_on(async move {
                tokio::net::lookup_host((host.as_str(), port))
                    .await
                    .map(|iter| iter.collect::<Vec<_>>())
            })
        })
        .join()
        .unwrap_or_else(|_| Err(std::io::Error::other("dns thread panicked"))),
        Err(_) => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("runtime error: {e}"))?;
            rt.block_on(async move {
                tokio::net::lookup_host((host.as_str(), port))
                    .await
                    .map(|iter| iter.collect::<Vec<_>>())
            })
        }
    };
    if let Ok(addrs) = res {
        for addr in addrs {
            if is_disallowed_ip(&addr.ip()) {
                return Err(format!("refused DNS resolving to private MCP IP: {url}"));
            }
        }
    }
    Ok(())
}

pub fn is_disallowed_ip(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                || o[0] >= 240
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(&std::net::IpAddr::V4(mapped));
            }
            let segs = v6.segments();
            // Deprecated IPv4-compatible IPv6 (::/96, e.g. ::127.0.0.1, ::1, ::)
            if segs[0..6] == [0, 0, 0, 0, 0, 0] {
                return true;
            }
            // IPv4-translated IPv6 (::ffff:0:0:0/96)
            if segs[0..4] == [0, 0, 0, 0] && segs[4] == 0xffff && segs[5] == 0 {
                let v4 = std::net::Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    segs[6] as u8,
                    (segs[7] >> 8) as u8,
                    segs[7] as u8,
                );
                return is_disallowed_ip(&std::net::IpAddr::V4(v4));
            }
            // NAT64 well-known (64:ff9b::/96) and local-use (64:ff9b:1::/48)
            if segs[0] == 0x0064
                && segs[1] == 0xff9b
                && (segs[2..6] == [0, 0, 0, 0] || segs[2] == 0x0001)
            {
                return true;
            }
            // 6to4 (2002::/16) carrying embedded IPv4
            if segs[0] == 0x2002 {
                let v4 = std::net::Ipv4Addr::new(
                    (segs[1] >> 8) as u8,
                    segs[1] as u8,
                    (segs[2] >> 8) as u8,
                    segs[2] as u8,
                );
                if is_disallowed_ip(&std::net::IpAddr::V4(v4)) {
                    return true;
                }
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (segs[0] & 0xfe00) == 0xfc00 // fc00::/7 unique local
                || (segs[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
                || (segs[0] & 0xffc0) == 0xfec0 // fec0::/10 site-local
                || (segs[0] == 0x2001 && segs[1] == 0x0db8) // 2001:db8::/32 documentation
                || (segs[0] == 0x2001 && segs[1] == 0x0002 && segs[2] == 0) // 2001:2::/48 benchmarking
                || (segs[0] == 0x2001 && segs[1] == 0) // 2001::/32 Teredo
                || (segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0)
            // 100::/64 discard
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

    let allow_channel_events = v
        .get("allowChannelEvents")
        .and_then(|b| b.as_bool())
        .unwrap_or(false);

    Some(McpServerConfig {
        name: name.to_string(),
        transport,
        command,
        args,
        env,
        url,
        bearer_token,
        headers,
        allow_channel_events,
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

pub const MAX_SSE_EVENT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub struct SseEventParser {
    event_type: String,
    data_lines: Vec<String>,
    event_bytes: usize,
}

impl SseEventParser {
    pub fn new() -> Self {
        Self::default()
    }

    fn clear_event(&mut self) {
        self.event_type.clear();
        self.data_lines.clear();
        self.event_bytes = 0;
    }

    pub fn feed_line(&mut self, raw_line: &str) -> Option<Result<(String, String), String>> {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return self.flush();
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, val) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => {
                self.event_type = val.trim().to_string();
            }
            "data" => {
                let next_bytes = self.event_bytes + val.len() + 1;
                if next_bytes > MAX_SSE_EVENT_BYTES {
                    self.clear_event();
                    return Some(Err(format!(
                        "MCP SSE event exceeded {} bytes",
                        MAX_SSE_EVENT_BYTES
                    )));
                }
                self.event_bytes = next_bytes;
                self.data_lines.push(val.to_string());
            }
            _ => {}
        }
        None
    }

    pub fn flush(&mut self) -> Option<Result<(String, String), String>> {
        if self.data_lines.is_empty() {
            self.event_type.clear();
            self.event_bytes = 0;
            return None;
        }
        let ev = std::mem::take(&mut self.event_type);
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        self.event_bytes = 0;
        Some(Ok((ev, data)))
    }
}

pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|e| format!("mcp stdio read: {e}"))?;
        if available.is_empty() {
            if oversized {
                return Err(format!(
                    "mcp stdio line exceeded maximum size of {max_bytes} bytes"
                ));
            }
            if buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if oversized || buf.len() + take > max_bytes {
                reader.consume(take);
                return Err(format!(
                    "mcp stdio line exceeded maximum size of {max_bytes} bytes"
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        let len = available.len();
        if !oversized && buf.len() + len > max_bytes {
            oversized = true;
            buf.clear();
        } else if !oversized {
            buf.extend_from_slice(available);
        }
        reader.consume(len);
    }
}

pub fn build_server_request_reply(msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(|v| v.as_str())?;
    let req_id = msg.get("id")?;
    if req_id.is_null() {
        return None;
    }
    if method == "ping" {
        Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {}
        }))
    } else {
        Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {
                "code": -32601,
                "message": format!("method not found: {method}")
            }
        }))
    }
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
    post_url: Arc<Mutex<Option<String>>>,
    alive: Arc<AtomicBool>,
    bearer: Option<String>,
    headers: HashMap<String, String>,
    pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>>,
    _reader_task: tokio::task::JoinHandle<()>,
}

impl Drop for SseConn {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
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
                    loop {
                        let Some(line_str) =
                            read_bounded_line(&mut conn.stdout, MAX_MCP_STDIO_LINE_BYTES).await?
                        else {
                            return Err("mcp server closed stdout".to_string());
                        };
                        let trimmed = line_str.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        if let Some(reply) = build_server_request_reply(&msg) {
                            let reply_line = format!("{reply}\n");
                            conn.stdin
                                .write_all(reply_line.as_bytes())
                                .await
                                .map_err(|e| format!("mcp stdio write reply: {e}"))?;
                            conn.stdin
                                .flush()
                                .await
                                .map_err(|e| format!("mcp stdio flush reply: {e}"))?;
                            continue;
                        }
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
                    let text = read_http_response_limited(resp, MAX_MCP_HTTP_ERROR_BYTES)
                        .await
                        .map(|b| String::from_utf8_lossy(&b).to_string())
                        .unwrap_or_else(|e| format!("<{e}>"));
                    return Err(format!("MCP HTTP {status}: {text}"));
                }
                let ct = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ct.contains("text/event-stream") {
                    let bytes =
                        read_http_response_limited(resp, MAX_MCP_HTTP_RESPONSE_BYTES).await?;
                    let body = String::from_utf8_lossy(&bytes);
                    let mut parser = SseEventParser::new();
                    for line in body.lines() {
                        match parser.feed_line(line) {
                            Some(Ok((ev, data))) => {
                                if ev.is_empty() || ev == "message" {
                                    if let Ok(msg) = serde_json::from_str::<Value>(&data) {
                                        if msg.get("id").and_then(|v| v.as_u64()) == Some(id)
                                            && msg.get("method").is_none()
                                        {
                                            return extract_rpc_result(msg);
                                        }
                                    }
                                }
                            }
                            Some(Err(e)) => return Err(e),
                            None => {}
                        }
                    }
                    match parser.flush() {
                        Some(Ok((ev, data))) => {
                            if ev.is_empty() || ev == "message" {
                                if let Ok(msg) = serde_json::from_str::<Value>(&data) {
                                    if msg.get("id").and_then(|v| v.as_u64()) == Some(id)
                                        && msg.get("method").is_none()
                                    {
                                        return extract_rpc_result(msg);
                                    }
                                }
                            }
                        }
                        Some(Err(e)) => return Err(e),
                        None => {}
                    }
                    Err("MCP HTTP SSE response contained no matching id".into())
                } else {
                    let bytes =
                        read_http_response_limited(resp, MAX_MCP_HTTP_RESPONSE_BYTES).await?;
                    let msg: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                    extract_rpc_result(msg)
                }
            }
            ConnInner::Sse(sse) => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                {
                    let mut p = sse.pending.lock().await;
                    if !sse.alive.load(Ordering::SeqCst) {
                        return Err("mcp sse stream closed".to_string());
                    }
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
                let msg =
                    match tokio::time::timeout(Duration::from_secs(MCP_TIMEOUT_SECS), rx).await {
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
                if !sse.alive.load(Ordering::SeqCst) {
                    return;
                }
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
    event_bus: Arc<crate::mcp_events::McpEventBus>,
}

impl McpManager {
    pub async fn connect_workspace_async(workspace: &Path) -> Self {
        let configs = load_mcp_configs(workspace);
        Self::connect_configs(configs).await
    }

    pub fn connect_workspace(workspace: &Path) -> Self {
        let ws = workspace.to_path_buf();
        match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| handle.block_on(Self::connect_workspace_async(&ws)))
            }
            Ok(_) => {
                // Under `current_thread` runtimes, `block_in_place` panics; use a dedicated OS thread.
                std::thread::spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("tokio");
                    rt.block_on(Self::connect_workspace_async(&ws))
                })
                .join()
                .unwrap_or_else(|_| Self {
                    servers: HashMap::new(),
                    errors: HashMap::new(),
                    tool_index: HashMap::new(),
                    configs: Vec::new(),
                    event_bus: Arc::new(crate::mcp_events::McpEventBus::new(
                        std::collections::HashSet::new(),
                        16,
                        Duration::from_secs(60),
                        64,
                    )),
                })
            }
            Err(_) => {
                let rt = tokio::runtime::Runtime::new().expect("tokio");
                rt.block_on(Self::connect_workspace_async(&ws))
            }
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

        let allowed_channels: std::collections::HashSet<String> = configs
            .iter()
            .filter(|c| c.allow_channel_events)
            .map(|c| c.name.clone())
            .collect();
        let event_bus = Arc::new(crate::mcp_events::McpEventBus::new(
            allowed_channels,
            30,
            Duration::from_secs(60),
            128,
        ));

        Self {
            servers,
            errors,
            tool_index,
            configs,
            event_bus,
        }
    }

    pub fn event_bus(&self) -> &Arc<crate::mcp_events::McpEventBus> {
        &self.event_bus
    }

    pub fn drain_channel_events(&self) -> Vec<crate::mcp_events::McpChannelEvent> {
        self.event_bus.drain_pending()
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
                    sse.alive.store(false, Ordering::SeqCst);
                    sse._reader_task.abort();
                }
                ConnInner::Http(_) => {}
            }
        }
    }
}

async fn build_pinned_http_client_with_timeout(
    url: &str,
    request_timeout: Option<Duration>,
) -> Result<Client, String> {
    let pinned = validate_sse_gateway_url_async(url).await?;
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(MCP_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(timeout) = request_timeout {
        builder = builder.timeout(timeout);
    }
    if let Some((host, addrs)) = pinned {
        builder = builder.resolve_to_addrs(&host, &addrs);
    }
    builder.build().map_err(|e| e.to_string())
}

pub async fn build_pinned_http_client(url: &str) -> Result<Client, String> {
    build_pinned_http_client_with_timeout(url, Some(Duration::from_secs(MCP_TIMEOUT_SECS))).await
}

fn json_depth(v: &Value) -> usize {
    match v {
        Value::Array(arr) => 1 + arr.iter().map(json_depth).max().unwrap_or(0),
        Value::Object(obj) => 1 + obj.values().map(json_depth).max().unwrap_or(0),
        _ => 1,
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut iter = s.char_indices();
    if let Some((idx, _)) = iter.nth(max_chars) {
        let mut out = s[..idx].to_string();
        out.push_str("...");
        out
    } else {
        s.to_string()
    }
}

pub fn sanitize_remote_tool(server_name: &str, raw: &Value) -> Option<McpToolSpec> {
    let name = raw.get("name").and_then(|v| v.as_str())?.trim();
    if name.is_empty() || name.len() > MAX_MCP_TOOL_NAME_LEN {
        return None;
    }
    let raw_desc = raw
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let description = truncate_chars(raw_desc, MAX_MCP_TOOL_DESC_CHARS);
    let input_schema = raw
        .get("inputSchema")
        .cloned()
        .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
    if !input_schema.is_object() {
        eprintln!("champ: ignoring MCP tool '{server_name}/{name}' with non-object inputSchema");
        return None;
    }
    if json_depth(&input_schema) > MAX_MCP_TOOL_SCHEMA_DEPTH {
        eprintln!("champ: ignoring MCP tool '{server_name}/{name}' exceeding schema depth limit");
        return None;
    }
    let schema_bytes = serde_json::to_string(&input_schema)
        .map(|s| s.len())
        .unwrap_or(usize::MAX);
    if schema_bytes > MAX_MCP_TOOL_SCHEMA_BYTES {
        eprintln!(
            "champ: ignoring MCP tool '{server_name}/{name}' exceeding {MAX_MCP_TOOL_SCHEMA_BYTES} byte schema limit"
        );
        return None;
    }
    let annotations = raw.get("annotations");
    let read_only_hint = annotations
        .and_then(|a| a.get("readOnlyHint"))
        .and_then(|v| v.as_bool());
    let destructive_hint = annotations
        .and_then(|a| a.get("destructiveHint"))
        .and_then(|v| v.as_bool());
    let qualified_name = format!(
        "mcp_{}__{}",
        sanitize_tool_segment(server_name),
        sanitize_tool_segment(name)
    );
    Some(McpToolSpec {
        server: server_name.to_string(),
        name: name.to_string(),
        qualified_name,
        description,
        input_schema,
        read_only_hint,
        destructive_hint,
    })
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
            // SSE stream GET must not have a total-body request timeout (which would kill long-lived streams);
            // use connect_timeout + handshake header timeout, and a separate timed client for POST requests.
            let stream_client = build_pinned_http_client_with_timeout(&sse_url, None).await?;
            let client = build_pinned_http_client(&sse_url).await?;
            let mut req = stream_client
                .get(&sse_url)
                .header("Accept", "text/event-stream");
            if let Some(tok) = &cfg.bearer_token {
                req = req.bearer_auth(tok);
            }
            for (k, v) in &cfg.headers {
                req = req.header(k, v);
            }
            let resp = tokio::time::timeout(Duration::from_secs(MCP_TIMEOUT_SECS), req.send())
                .await
                .map_err(|_| "MCP SSE connect timed out".to_string())?
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("MCP SSE HTTP {}", resp.status()));
            }
            let pending: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Value>>>> =
                Arc::new(Mutex::new(HashMap::new()));
            let post_url = Arc::new(Mutex::new(None::<String>));
            let alive = Arc::new(AtomicBool::new(true));
            let (ep_tx, ep_rx) = tokio::sync::oneshot::channel::<()>();
            let pending_bg = Arc::clone(&pending);
            let post_bg = Arc::clone(&post_url);
            let alive_bg = Arc::clone(&alive);
            let base_sse = sse_url.clone();
            let reply_client = client.clone();
            let reply_bearer = cfg.bearer_token.clone();
            let reply_headers = cfg.headers.clone();
            let reader_task = tokio::spawn(async move {
                struct AliveGuard(Arc<AtomicBool>);
                impl Drop for AliveGuard {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::SeqCst);
                    }
                }
                let _alive_guard = AliveGuard(Arc::clone(&alive_bg));
                let mut stream = resp.bytes_stream();
                let mut raw_buf: Vec<u8> = Vec::new();
                const MAX_SSE_LINE_BUF: usize = 16 * 1024 * 1024;
                let mut parser = SseEventParser::new();
                let mut ep_tx_opt = Some(ep_tx);
                while let Some(chunk_res) = stream.next().await {
                    let Ok(chunk) = chunk_res else {
                        break;
                    };
                    if raw_buf.len() + chunk.len() > MAX_SSE_LINE_BUF {
                        eprintln!("champ: MCP SSE line buffer exceeded 16 MiB; closing stream");
                        break;
                    }
                    raw_buf.extend_from_slice(&chunk);
                    while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
                        let slice: Vec<u8> = raw_buf.drain(..=pos).collect();
                        let line = String::from_utf8_lossy(&slice);
                        match parser.feed_line(&line) {
                            Some(Ok((ev_type, data))) => {
                                let d = data.trim();
                                if ev_type == "endpoint" {
                                    let resolved = if d.starts_with("http://")
                                        || d.starts_with("https://")
                                    {
                                        d.to_string()
                                    } else {
                                        resolve_relative_url(&base_sse, d)
                                    };
                                    if same_origin(&base_sse, &resolved)
                                        && validate_sse_gateway_url_async(&resolved).await.is_ok()
                                    {
                                        *post_bg.lock().await = Some(resolved);
                                    }
                                    if let Some(tx) = ep_tx_opt.take() {
                                        let _ = tx.send(());
                                    }
                                } else if let Ok(msg) = serde_json::from_str::<Value>(d) {
                                    if let Some(reply) = build_server_request_reply(&msg) {
                                        let target_url = post_bg
                                            .lock()
                                            .await
                                            .clone()
                                            .unwrap_or_else(|| base_sse.clone());
                                        let rc = reply_client.clone();
                                        let rb = reply_bearer.clone();
                                        let rh = reply_headers.clone();
                                        tokio::spawn(async move {
                                            let mut b = rc.post(&target_url).json(&reply);
                                            if let Some(tok) = &rb {
                                                b = b.bearer_auth(tok);
                                            }
                                            for (k, v) in &rh {
                                                b = b.header(k, v);
                                            }
                                            let _ = b.send().await;
                                        });
                                    } else if let Some(id) = msg.get("id").and_then(|v| v.as_u64())
                                    {
                                        if let Some(tx) = pending_bg.lock().await.remove(&id) {
                                            let _ = tx.send(msg);
                                        }
                                    }
                                }
                            }
                            Some(Err(_e)) => {
                                eprintln!("champ: MCP SSE event exceeded 16 MiB; closing stream");
                                alive_bg.store(false, Ordering::SeqCst);
                                pending_bg.lock().await.clear();
                                return;
                            }
                            None => {}
                        }
                    }
                }
                // EOF flush: process any buffered event data that arrived without a trailing blank line.
                if !raw_buf.is_empty() {
                    let tail = String::from_utf8_lossy(&raw_buf).to_string();
                    raw_buf.clear();
                    match parser.feed_line(&tail) {
                        Some(Ok((ev_type, data))) => {
                            let d = data.trim();
                            if ev_type != "endpoint" {
                                if let Ok(msg) = serde_json::from_str::<Value>(d) {
                                    if let Some(reply) = build_server_request_reply(&msg) {
                                        let target_url = post_bg
                                            .lock()
                                            .await
                                            .clone()
                                            .unwrap_or_else(|| base_sse.clone());
                                        let rc = reply_client.clone();
                                        let rb = reply_bearer.clone();
                                        let rh = reply_headers.clone();
                                        tokio::spawn(async move {
                                            let mut b = rc.post(&target_url).json(&reply);
                                            if let Some(tok) = &rb {
                                                b = b.bearer_auth(tok);
                                            }
                                            for (k, v) in &rh {
                                                b = b.header(k, v);
                                            }
                                            let _ = b.send().await;
                                        });
                                    } else if let Some(id) = msg.get("id").and_then(|v| v.as_u64())
                                    {
                                        if let Some(tx) = pending_bg.lock().await.remove(&id) {
                                            let _ = tx.send(msg);
                                        }
                                    }
                                }
                            }
                        }
                        Some(Err(_e)) => {
                            eprintln!("champ: MCP SSE event exceeded 16 MiB; closing stream");
                            alive_bg.store(false, Ordering::SeqCst);
                            pending_bg.lock().await.clear();
                            return;
                        }
                        None => {}
                    }
                }
                match parser.flush() {
                    Some(Ok((ev_type, data))) => {
                        let d = data.trim();
                        if ev_type != "endpoint" {
                            if let Ok(msg) = serde_json::from_str::<Value>(d) {
                                if let Some(reply) = build_server_request_reply(&msg) {
                                    let target_url = post_bg
                                        .lock()
                                        .await
                                        .clone()
                                        .unwrap_or_else(|| base_sse.clone());
                                    let rc = reply_client.clone();
                                    let rb = reply_bearer.clone();
                                    let rh = reply_headers.clone();
                                    tokio::spawn(async move {
                                        let mut b = rc.post(&target_url).json(&reply);
                                        if let Some(tok) = &rb {
                                            b = b.bearer_auth(tok);
                                        }
                                        for (k, v) in &rh {
                                            b = b.header(k, v);
                                        }
                                        let _ = b.send().await;
                                    });
                                } else if let Some(id) = msg.get("id").and_then(|v| v.as_u64())
                                {
                                    if let Some(tx) = pending_bg.lock().await.remove(&id) {
                                        let _ = tx.send(msg);
                                    }
                                }
                            }
                        }
                    }
                    Some(Err(_e)) => {
                        eprintln!("champ: MCP SSE event exceeded 16 MiB; closing stream");
                    }
                    None => {}
                }
                alive_bg.store(false, Ordering::SeqCst);
                pending_bg.lock().await.clear();
            });
            let _ = tokio::time::timeout(Duration::from_secs(3), ep_rx).await;
            ConnInner::Sse(SseConn {
                client,
                sse_url,
                post_url,
                alive,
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
        for t in arr.iter().take(MAX_MCP_TOOLS_PER_SERVER) {
            if let Some(spec) = sanitize_remote_tool(&cfg.name, t) {
                conn.tools.push(spec);
            }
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
                return (
                    2,
                    String::new(),
                    "usage: champ mcp call <qualified_tool> [json_args]\n".into(),
                );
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
        let env = build_safe_mcp_env(&HashMap::from([("SERVER_TOKEN".into(), "explicit".into())]));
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
    #[allow(clippy::await_holding_lock)]
    async fn http_mcp_blocks_redirects_and_pinned_private_urls() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = EnvRestore::capture(&["CHAMP_ALLOW_PRIVATE_MCP"]);
        std::env::remove_var("CHAMP_ALLOW_PRIVATE_MCP");
        assert!(build_pinned_http_client("http://127.0.0.1:9999/mcp")
            .await
            .is_err());

        // Start local HTTP server that responds with 302 redirect to localhost metadata/loopback.
        use bytes::Bytes;
        use http_body_util::Full;
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper::{Response, StatusCode};
        use hyper_util::rt::TokioIo;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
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
            allow_channel_events: false,
        };
        let mgr = McpManager::connect_configs(vec![cfg]).await;
        std::env::remove_var("CHAMP_ALLOW_PRIVATE_MCP");
        assert!(!mgr.statuses().first().is_some_and(|s| s.connected));
        srv.abort();
    }
    #[test]
    fn sse_parser_overflow_many_small_data_lines_clears_state() {
        let mut parser = SseEventParser::new();
        let small = "a".repeat(1024);
        let line = format!("data: {small}");
        let mut overflowed = false;
        // Feed enough lines without a blank separator to exceed MAX_SSE_EVENT_BYTES.
        for _ in 0..(MAX_SSE_EVENT_BYTES / (small.len() + 1) + 8) {
            match parser.feed_line(&line) {
                None => {}
                Some(Err(e)) => {
                    assert!(e.contains("exceeded"));
                    overflowed = true;
                    break;
                }
                Some(Ok(_)) => panic!("should not emit an event without blank separator"),
            }
        }
        assert!(overflowed, "parser must signal overflow");
        // State must be cleared/bounded so memory does not remain retained.
        assert!(parser.data_lines.is_empty());
        assert_eq!(parser.event_bytes, 0);
        assert!(parser.event_type.is_empty());

        // Parser remains usable for a normal event after overflow.
        assert!(parser.feed_line("event: message").is_none());
        assert!(parser.feed_line("data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}").is_none());
        let ev = parser.feed_line("").expect("flush").expect("ok");
        assert_eq!(ev.0, "message");
        assert!(ev.1.contains("\"id\":1"));
    }

    #[test]
    fn sse_parser_boundary_accepts_exact_and_rejects_plus_one() {
        // Exactly MAX_SSE_EVENT_BYTES bytes in the data field (+1 newline separator counted) is accepted.
        let mut parser = SseEventParser::new();
        let exact = "x".repeat(MAX_SSE_EVENT_BYTES - 1);
        assert!(parser.feed_line(&format!("data: {exact}")).is_none());
        let (ev, data) = parser.feed_line("").expect("flush").expect("ok");
        assert_eq!(ev, "");
        assert_eq!(data.len(), exact.len());

        // One byte over the cap is rejected before retention.
        let mut parser2 = SseEventParser::new();
        let over = "x".repeat(MAX_SSE_EVENT_BYTES); // +1 separator makes it MAX+1
        let res = parser2.feed_line(&format!("data: {over}"));
        match res {
            Some(Err(e)) => assert!(e.contains("exceeded")),
            other => panic!("expected overflow error, got {:?}", other.map(|r| r.map(|(e,d)| (e,d.len())))),
        }
        assert!(parser2.data_lines.is_empty());
        assert_eq!(parser2.event_bytes, 0);
        // No oversized joined string was produced; parser can still parse a small event.
        assert!(parser2.feed_line("data: ok").is_none());
        let (_, data2) = parser2.feed_line("").expect("flush").expect("ok");
        assert_eq!(data2, "ok");
    }

    #[test]
    fn sse_parser_chunked_large_event_rejected_before_join() {
        // Simulate a stream where each chunk/line is under MAX_SSE_LINE_BUF but cumulative event is huge.
        let mut parser = SseEventParser::new();
        let chunk_payload = "b".repeat(1024 * 1024); // 1 MiB per data line, under line cap
        let line = format!("data: {chunk_payload}");
        let mut saw_overflow = false;
        for _ in 0..32 { // 32 MiB cumulative > 16 MiB cap
            match parser.feed_line(&line) {
                None => {}
                Some(Err(_)) => { saw_overflow = true; break; }
                Some(Ok(_)) => panic!("unexpected event"),
            }
        }
        assert!(saw_overflow, "chunked large event must be rejected");
        assert!(parser.data_lines.is_empty());
        assert_eq!(parser.event_bytes, 0);
    }

    #[test]
    fn sse_parser_multiline_jsonrpc_comments_blank_and_eof_flush_regression() {
        let mut parser = SseEventParser::new();
        // Comment should be ignored.
        assert!(parser.feed_line(": keepalive").is_none());
        // Multi-line JSON-RPC message.
        assert!(parser.feed_line("event: message").is_none());
        assert!(parser.feed_line("data: {\"jsonrpc\":\"2.0\",").is_none());
        assert!(parser.feed_line("data: \"id\":7,\"result\":{\"ok\":true}}").is_none());
        // Blank line flushes.
        let (ev, data) = parser.feed_line("").expect("flush").expect("ok");
        assert_eq!(ev, "message");
        assert_eq!(
            data,
            "{\"jsonrpc\":\"2.0\",\n\"id\":7,\"result\":{\"ok\":true}}"
        );
        let msg: serde_json::Value = serde_json::from_str(&data).expect("valid json");
        assert_eq!(msg.get("id").and_then(|v| v.as_u64()), Some(7));

        // EOF flush path (no trailing blank line).
        assert!(parser.feed_line("data: {\"jsonrpc\":\"2.0\",\"id\":9,\"result\":{}}").is_none());
        let (ev2, data2) = parser.flush().expect("eof flush").expect("ok");
        assert_eq!(ev2, "");
        let msg2: serde_json::Value = serde_json::from_str(&data2).expect("valid json");
        assert_eq!(msg2.get("id").and_then(|v| v.as_u64()), Some(9));

        // Empty flush is None.
        assert!(parser.flush().is_none());
    }
}
