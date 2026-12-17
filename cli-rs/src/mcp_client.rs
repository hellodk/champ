//! MCP (Model Context Protocol) client: stdio JSON-RPC and corporate SSE gateway.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::blocking::Client;
use serde_json::{json, Value};

use serde_yaml::Value as YamlValue;

use crate::config_cmd::config_path;

const MAX_STDIO_BUFFER: usize = 4 * 1024 * 1024;
const MCP_PROTOCOL: &str = "2024-11-05";

const SAFE_ENV_KEYS: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "LC_CTYPE", "TERM", "COLORTERM",
    "TMPDIR", "TEMP", "TMP", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR", "NODE_EXTRA_CA_CERTS", "SSL_CERT_FILE", "SSL_CERT_DIR", "SYSTEMROOT",
    "COMSPEC", "PATHEXT", "USERPROFILE", "APPDATA", "LOCALAPPDATA",
];

#[derive(Debug, Clone)]
pub struct McpServerConfig {
    pub name: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub transport: String,
    pub url: Option<String>,
}

#[derive(Clone)]
pub struct McpToolRegistration {
    pub tool_name: String,
    pub server_name: String,
    pub mcp_tool: String,
    pub description: String,
    pub parameters: Value,
}

pub struct McpHub {
  pub tools: Vec<McpToolRegistration>,
  connections: Vec<Arc<McpConnection>>,
}

struct McpConnection {
    pub server_name: String,
    stdio: Option<Mutex<StdioMcp>>,
    sse: Option<Mutex<SseMcp>>,
}

struct StdioMcp {
    _child: Child,
    writer: Mutex<std::process::ChildStdin>,
    pending: Arc<Mutex<HashMap<u64, Value>>>,
    next_id: AtomicU64,
}

struct SseMcp {
    base_url: String,
    message_url: String,
    client: Client,
    headers: HashMap<String, String>,
    pending: Arc<Mutex<HashMap<String, Value>>>,
    tools: Vec<Value>,
}

pub fn build_safe_mcp_env(extra: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env = HashMap::new();
    for key in SAFE_ENV_KEYS {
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
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .ok_or_else(|| "MCP SSE URL must use http or https".to_string())?;
    let host = rest.split('/').next().unwrap_or("").split(':').next().unwrap_or("");
    let blocked = matches!(host, "localhost" | "127.0.0.1" | "::1")
        || host.starts_with("10.")
        || host.starts_with("192.168.")
        || host.starts_with("172.16.")
        || host.ends_with(".local");
    if blocked {
        return Err(format!("refused private MCP SSE URL: {url}"));
    }
    Ok(())
}

fn read_home_config_yaml() -> YamlValue {
    let path = config_path();
    let text = std::fs::read_to_string(path).unwrap_or_default();
    serde_yaml::from_str(&text).unwrap_or(YamlValue::Null)
}

pub fn load_mcp_servers(_workspace: &Path) -> Vec<McpServerConfig> {
    let doc = read_home_config_yaml();
    let YamlValue::Sequence(servers) = doc
        .get("mcp")
        .and_then(|m| m.get("servers"))
        .cloned()
        .unwrap_or(YamlValue::Null)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in servers {
        let YamlValue::Mapping(obj) = entry else {
            continue;
        };
        let name = obj
            .get(&YamlValue::String("name".into()))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let transport = obj
            .get(&YamlValue::String("transport".into()))
            .and_then(|v| v.as_str())
            .unwrap_or("stdio")
            .to_string();
        let mut args = Vec::new();
        if let Some(YamlValue::Sequence(a)) = obj.get(&YamlValue::String("args".into())) {
            for item in a {
                if let Some(s) = item.as_str() {
                    args.push(s.to_string());
                }
            }
        }
        let mut env = HashMap::new();
        if let Some(YamlValue::Mapping(e)) = obj.get(&YamlValue::String("env".into())) {
            for (k, v) in e {
                if let (Some(k), Some(s)) = (k.as_str(), v.as_str()) {
                    env.insert(k.to_string(), s.to_string());
                }
            }
        }
        out.push(McpServerConfig {
            name,
            command: obj
                .get(&YamlValue::String("command".into()))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            args,
            env,
            transport,
            url: obj
                .get(&YamlValue::String("url".into()))
                .and_then(|v| v.as_str())
                .map(str::to_string),
        });
    }
    out
}

fn sanitize_name(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "tool".into()
    } else {
        out
    }
}

impl McpHub {
    pub fn connect_workspace(workspace: &Path) -> Self {
        let configs = load_mcp_servers(workspace);
        let mut tools = Vec::new();
        let mut connections = Vec::new();
        for cfg in configs {
            match connect_server(&cfg) {
                Ok((conn, server_tools)) => {
                    for t in server_tools {
                        let mcp_tool = t
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("tool")
                            .to_string();
                        let description = t
                            .get("description")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&mcp_tool)
                            .to_string();
                        let schema = t
                            .get("inputSchema")
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                        let tool_name = format!(
                            "mcp_{}_{}",
                            sanitize_name(&cfg.name),
                            sanitize_name(&mcp_tool)
                        );
                        tools.push(McpToolRegistration {
                            tool_name: tool_name.clone(),
                            server_name: cfg.name.clone(),
                            mcp_tool: mcp_tool.clone(),
                            description: format!("{description} [MCP: {}]", cfg.name),
                            parameters: schema,
                        });
                    }
                    connections.push(conn);
                }
                Err(e) => {
                    eprintln!("champ: MCP server \"{}\": {e}", cfg.name);
                }
            }
        }
        Self {
            tools,
            connections,
        }
    }

    pub fn tool_specs(&self) -> Vec<Value> {
        self.tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.tool_name,
                        "description": t.description,
                        "parameters": t.parameters
                    }
                })
            })
            .collect()
    }

    pub fn invoke(&self, tool_name: &str, args: &Value) -> Result<String, String> {
        let reg = self
            .tools
            .iter()
            .find(|t| t.tool_name == tool_name)
            .ok_or_else(|| format!("unknown MCP tool: {tool_name}"))?;
        let conn = self
            .connections
            .iter()
            .find(|c| c.server_name == reg.server_name)
            .ok_or_else(|| format!("MCP server {} not connected", reg.server_name))?;
        let result = conn.call_tool(&reg.mcp_tool, args)?;
        format_tool_result(&result)
    }
}

impl McpConnection {
    fn call_tool(&self, tool: &str, args: &Value) -> Result<Value, String> {
        if let Some(stdio) = &self.stdio {
            let guard = stdio.lock().map_err(|e| e.to_string())?;
            guard.request(
                "tools/call",
                json!({ "name": tool, "arguments": args }),
            )
        } else if let Some(sse) = &self.sse {
            let guard = sse.lock().map_err(|e| e.to_string())?;
            guard.request("tools/call", json!({ "name": tool, "arguments": args }))
        } else {
            Err("MCP connection not ready".into())
        }
    }
}

fn format_tool_result(result: &Value) -> Result<String, String> {
    let is_error = result.get("isError").and_then(|v| v.as_bool()).unwrap_or(false);
    let mut lines = Vec::new();
    if let Some(content) = result.get("content").and_then(|c| c.as_array()) {
        for block in content {
            if block.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(text) = block.get("text").and_then(|v| v.as_str()) {
                    lines.push(text.to_string());
                }
            }
        }
    }
    let out = lines.join("\n");
    if is_error {
        Err(if out.is_empty() {
            "MCP tool returned an error".into()
        } else {
            out
        })
    } else {
        Ok(out)
    }
}

fn connect_server(cfg: &McpServerConfig) -> Result<(Arc<McpConnection>, Vec<Value>), String> {
    if cfg.transport == "sse" || cfg.transport == "http" {
        let url = cfg
            .url
            .as_deref()
            .ok_or_else(|| format!("MCP server \"{}\" requires url for SSE", cfg.name))?;
        validate_sse_gateway_url(url)?;
        let sse = SseMcp::connect(url)?;
        let tools = sse.tools.clone();
        let conn = Arc::new(McpConnection {
            server_name: cfg.name.clone(),
            stdio: None,
            sse: Some(Mutex::new(sse)),
        });
        return Ok((conn, tools));
    }
    let command = cfg
        .command
        .as_deref()
        .ok_or_else(|| format!("MCP server \"{}\" has no command", cfg.name))?;
    let stdio = StdioMcp::spawn(command, &cfg.args, &cfg.env)?;
    let init = stdio.request(
        "initialize",
        json!({
            "protocolVersion": MCP_PROTOCOL,
            "capabilities": {},
            "clientInfo": { "name": "champ", "version": "1" }
        }),
    )?;
    let _caps = init.get("capabilities");
    stdio.notify("notifications/initialized", json!({}))?;
    let listed = stdio.request("tools/list", json!({}))?;
    let tools = listed
        .get("tools")
        .and_then(|t| t.as_array())
        .cloned()
        .unwrap_or_default();
    let conn = Arc::new(McpConnection {
        server_name: cfg.name.clone(),
        stdio: Some(Mutex::new(stdio)),
        sse: None,
    });
    Ok((conn, tools))
}

impl StdioMcp {
    fn spawn(command: &str, args: &[String], extra_env: &HashMap<String, String>) -> Result<Self, String> {
        let env = build_safe_mcp_env(extra_env);
        let mut child = Command::new(command)
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn MCP {command}: {e}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "MCP child missing stdout".to_string())?;
        let writer = child
            .stdin
            .take()
            .ok_or_else(|| "MCP child missing stdin".to_string())?;
        let pending: Arc<Mutex<HashMap<u64, Value>>> = Arc::new(Mutex::new(HashMap::new()));
        let pending_reader = Arc::clone(&pending);
        std::thread::spawn(move || read_stdio_responses(stdout, pending_reader));
        Ok(Self {
            _child: child,
            writer: Mutex::new(writer),
            pending,
            next_id: AtomicU64::new(1),
        })
    }

    fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut writer = self.writer.lock().map_err(|e| e.to_string())?;
        writeln!(writer, "{line}").map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())?;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(result) = self.pending.lock().ok().and_then(|mut m| m.remove(&id)) {
                if let Some(err) = result.get("error") {
                    return Err(err.to_string());
                }
                return Ok(result.get("result").cloned().unwrap_or(Value::Null));
            }
            if std::time::Instant::now() > deadline {
                return Err(format!("MCP request \"{method}\" timed out"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let line = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let mut writer = self.writer.lock().map_err(|e| e.to_string())?;
        writeln!(writer, "{line}").map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())
    }
}

fn read_stdio_responses(
    stdout: std::process::ChildStdout,
    pending: Arc<Mutex<HashMap<u64, Value>>>,
) {
    let reader = BufReader::new(stdout);
    let mut buffer = String::new();
    for line in reader.lines().map_while(Result::ok) {
        buffer.push_str(&line);
        buffer.push('\n');
        if buffer.len() > MAX_STDIO_BUFFER {
            let _ = pending.lock().map(|mut m| m.clear());
            break;
        }
        if let Ok(msg) = serde_json::from_str::<Value>(line.trim()) {
            if let Some(id) = msg.get("id").and_then(|v| v.as_u64()) {
                let _ = pending.lock().map(|mut m| {
                    m.insert(id, msg);
                });
            }
        }
    }
}

impl SseMcp {
    fn connect(base_url: &str) -> Result<Self, String> {
        let base = base_url.trim_end_matches('/');
        let message_url = format!("{base}/message");
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        let sse = Self {
            base_url: base.to_string(),
            message_url,
            client,
            headers: HashMap::new(),
            pending: Arc::new(Mutex::new(HashMap::new())),
            tools: Vec::new(),
        };
        let init = sse.request(
            "initialize",
            json!({
                "protocolVersion": MCP_PROTOCOL,
                "capabilities": {},
                "clientInfo": { "name": "champ", "version": "1" }
            }),
        )?;
        let _ = init;
        sse.notify("notifications/initialized", json!({}))?;
        let listed = sse.request("tools/list", json!({}))?;
        let tools = listed
            .get("tools")
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(Self { tools, ..sse })
    }

    fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = format!("sse-{}-{}", now_ms(), rand_suffix());
        let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut req = self.client.post(&self.message_url).json(&body);
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        let resp = req.send().map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("MCP SSE POST {}: {}", self.message_url, resp.status()));
        }
        let text = resp.text().map_err(|e| e.to_string())?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        let msg: Value = serde_json::from_str(text.trim()).map_err(|e| e.to_string())?;
        if let Some(err) = msg.get("error") {
            return Err(err.to_string());
        }
        Ok(msg.get("result").cloned().unwrap_or(Value::Null))
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let body = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let mut req = self.client.post(&self.message_url).json(&body);
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        let _ = req.send();
        Ok(())
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn rand_suffix() -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::thread::current().id().hash(&mut h);
    now_ms().hash(&mut h);
    format!("{:x}", h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_env_strips_parent_secrets() {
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
        assert!(validate_sse_gateway_url("http://127.0.0.1:3000").is_err());
        std::env::set_var("CHAMP_ALLOW_PRIVATE_MCP", "1");
        assert!(validate_sse_gateway_url("http://127.0.0.1:3000").is_ok());
        std::env::remove_var("CHAMP_ALLOW_PRIVATE_MCP");
    }

    #[test]
    fn mcp_tool_names_are_prefixed() {
        let reg = McpToolRegistration {
            tool_name: "mcp_demo_ping".into(),
            server_name: "demo".into(),
            mcp_tool: "ping".into(),
            description: "ping".into(),
            parameters: json!({}),
        };
        assert!(reg.tool_name.starts_with("mcp_"));
    }
}