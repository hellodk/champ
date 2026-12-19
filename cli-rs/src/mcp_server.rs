//! Native MCP server (`champ mcp serve`) over newline-delimited JSON-RPC 2.0 on stdio.

use std::io::{self, BufRead, Write};
use std::path::Path;

use serde_json::{json, Value};

use crate::agent::tools;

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
    let id = request.get("id").cloned();
    // Ignore ALL JSON-RPC notifications (missing id or null id) cleanly before dispatch.
    if id.is_none() || id.as_ref() == Some(&Value::Null) {
        return None;
    }
    let method = request.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));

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
            let args = params
                .get("arguments")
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

    id.map(|req_id| match result {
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

pub fn run_mcp_server_sync(workspace: &Path, read_only: bool) -> i32 {
    let auto_approve = std::env::args().any(|a| a == "--auto-approve");
    run_mcp_server_sync_with_options(workspace, read_only, auto_approve)
}

pub fn run_mcp_server_sync_with_options(
    workspace: &Path,
    read_only: bool,
    auto_approve: bool,
) -> i32 {
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines().map_while(Result::ok) {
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
            let _ = writeln!(stdout, "{err}");
            let _ = stdout.flush();
            continue;
        };
        if let Some(resp) =
            handle_mcp_request_with_auto_approve(workspace, read_only, auto_approve, &req, &rt)
        {
            let _ = writeln!(stdout, "{resp}");
            let _ = stdout.flush();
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
