//! Native MCP server (`champ mcp serve`) over newline-delimited JSON-RPC 2.0 on stdio.

use std::io::{self, BufRead, Write};
use std::path::Path;

use serde_json::{json, Value};

use crate::agent::tools;

pub const MAX_MCP_SERVER_LINE_BYTES: usize = 16 * 1024 * 1024;

pub fn handle_mcp_request(
    workspace: &Path,
    read_only: bool,
    request: &Value,
    rt: &tokio::runtime::Runtime,
) -> Option<Value> {
    handle_mcp_request_with_auto_approve(workspace, read_only, false, request, rt)
}

pub fn handle_mcp_request_with_auto_approve(
    workspace: &Path,
    read_only: bool,
    auto_approve: bool,
    request: &Value,
    rt: &tokio::runtime::Runtime,
) -> Option<Value> {
    if !request.is_object() {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": { "code": -32600, "message": "invalid request: expected JSON object" }
        }));
    }
    let id = request.get("id").cloned();
    // Ignore ALL JSON-RPC notifications (missing id or null id) cleanly before dispatch.
    if id.is_none() || id.as_ref() == Some(&Value::Null) {
        return None;
    }
    let Some(req_id) = id.filter(|v| v.is_string() || v.is_number()) else {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": Value::Null,
            "error": { "code": -32600, "message": "invalid request: id must be string, number, or null" }
        }));
    };
    let Some(method) = request
        .get("method")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    else {
        return Some(json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": { "code": -32600, "message": "invalid request: missing method" }
        }));
    };
    let params = match request.get("params") {
        None | Some(Value::Null) => json!({}),
        Some(v) if v.is_object() => v.clone(),
        Some(_) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32602, "message": "invalid params: expected object" }
            }));
        }
    };

    let result: Result<Value, (i64, String)> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {
                "tools": { "listChanged": false },
                "resources": { "listChanged": false },
                "prompts": { "listChanged": false }
            },
            "serverInfo": {
                "name": "champ",
                "version": crate::version_string()
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let specs: Vec<Value> = tools::tool_specs(read_only, None)
                .into_iter()
                .filter_map(|t| {
                    let f = t.get("function")?;
                    let name = f.get("name")?.as_str()?;
                    if read_only && !tools::is_read_only_tool(name) {
                        return None;
                    }
                    Some(json!({
                        "name": name,
                        "description": f.get("description").and_then(|v| v.as_str()).unwrap_or(""),
                        "inputSchema": f.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}}))
                    }))
                })
                .collect();
            Ok(json!({ "tools": specs }))
        }
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let args_opt = params.get("arguments");
            if let Some(a) = args_opt {
                if !a.is_null() && !a.is_object() {
                    return Some(json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32602, "message": "tools/call arguments must be an object" }
                    }));
                }
            }
            let args = args_opt
                .filter(|v| v.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            if name.is_empty() {
                Err((-32602, "tools/call requires a tool name".into()))
            } else if read_only && !tools::is_read_only_tool(name) {
                Ok(json!({
                    "content": [{ "type": "text", "text": format!("tool {name} disabled in read-only mode") }],
                    "isError": true
                }))
            } else {
                let mut pending = Vec::new();
                let res = rt.block_on(tools::execute(
                    workspace,
                    name,
                    &args,
                    !read_only && auto_approve,
                    true,
                    None,
                    &mut pending,
                    None,
                ));
                if !pending.is_empty() {
                    let _ = crate::review_cmd::record_agent_edits(workspace, &pending);
                }
                match res {
                    Ok(out) => Ok(json!({
                        "content": [{ "type": "text", "text": out }],
                        "isError": false
                    })),
                    Err(e) => Ok(json!({
                        "content": [{ "type": "text", "text": e }],
                        "isError": true
                    })),
                }
            }
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        other => Err((-32601, format!("method not found: {other}"))),
    };

    Some(match result {
        Ok(res) => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": res
        }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "error": { "code": code, "message": message }
        }),
    })
}

pub fn read_bounded_sync_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader
            .fill_buf()
            .map_err(|e| format!("mcp server stdin read: {e}"))?;
        if available.is_empty() {
            if oversized {
                return Err(format!(
                    "request line exceeded maximum size of {max_bytes} bytes"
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
                    "request line exceeded maximum size of {max_bytes} bytes"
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

pub fn run_mcp_server_sync(workspace: &Path, read_only: bool) -> i32 {
    let auto_approve = std::env::args().any(|a| a == "--auto-approve");
    run_mcp_server_sync_with_options(workspace, read_only, auto_approve)
}

pub fn run_mcp_server_sync_with_options(
    workspace: &Path,
    read_only: bool,
    auto_approve: bool,
) -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_mcp_server_with_io(
        workspace,
        read_only,
        auto_approve,
        stdin.lock(),
        stdout.lock(),
        MAX_MCP_SERVER_LINE_BYTES,
    )
}

pub fn run_mcp_server_with_io<R: BufRead, W: Write>(
    workspace: &Path,
    read_only: bool,
    auto_approve: bool,
    mut reader: R,
    mut writer: W,
    max_line_bytes: usize,
) -> i32 {
    let Ok(rt) = tokio::runtime::Runtime::new() else {
        return 1;
    };
    loop {
        let line = match read_bounded_sync_line(&mut reader, max_line_bytes) {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(msg) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32600, "message": msg }
                });
                let _ = writeln!(writer, "{err}");
                let _ = writer.flush();
                continue;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            let err = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": "parse error" }
            });
            let _ = writeln!(writer, "{err}");
            let _ = writer.flush();
            continue;
        };
        if let Some(resp) =
            handle_mcp_request_with_auto_approve(workspace, read_only, auto_approve, &req, &rt)
        {
            let _ = writeln!(writer, "{resp}");
            let _ = writer.flush();
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_server_handles_initialize_and_tools_list_and_read_file() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-mcpsrv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("hello.txt"), "world").unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let init = handle_mcp_request(
            &ws,
            true,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            &rt,
        )
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "champ");

        let list = handle_mcp_request(
            &ws,
            true,
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            &rt,
        )
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "read_file"));
        assert!(!tools.iter().any(|t| t["name"] == "write_file"));

        let call = handle_mcp_request(
            &ws,
            true,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "read_file", "arguments": { "path": "hello.txt" } }
            }),
            &rt,
        )
        .unwrap();
        assert_eq!(call["result"]["isError"], false);
        assert!(call["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("world"));

        let _ = std::fs::remove_dir_all(&ws);
    }
}
