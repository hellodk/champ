//! NDJSON RPC server (`champ --rpc`), compatible with `src/cli/rpc.ts`.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use serde_json::{json, Value};

use crate::agent::{self, TurnHooks};
use crate::args::Flags;

pub const RPC_PROTOCOL_VERSION: u32 = 1;

struct RpcState {
    abort: Arc<AtomicBool>,
    busy: Mutex<bool>,
    approval_tx: Mutex<Option<mpsc::Sender<bool>>>,
}

fn write_line(value: Value) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

impl RpcState {
    fn notify(&self, method: &str, params: Value) {
        write_line(json!({ "method": method, "params": params }));
    }

    fn reply_ok(&self, id: Option<Value>, result: Value) {
        write_line(json!({ "id": id, "ok": true, "result": result }));
    }

    fn reply_error(&self, id: Option<Value>, code: &str, message: &str) {
        write_line(json!({
            "id": id,
            "ok": false,
            "error": { "code": code, "message": message }
        }));
    }
}

pub fn run_rpc_sync(workspace: &Path, flags: &Flags) -> i32 {
    let state = Arc::new(RpcState {
        abort: Arc::new(AtomicBool::new(false)),
        busy: Mutex::new(false),
        approval_tx: Mutex::new(None),
    });

    let stdin = io::stdin();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => {
                state.notify("error", json!({ "message": "invalid JSON request" }));
                continue;
            }
        };
        let id = request.get("id").cloned();
        let method = request
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let params = request
            .get("params")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let params_val = Value::Object(params);

        match method {
            "prompt" => {
                let mut busy = state.busy.lock().expect("busy lock");
                if *busy {
                    state.reply_error(id, "busy", "a prompt is already running");
                    continue;
                }
                let text = params_val
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if text.is_empty() {
                    state.reply_error(
                        id,
                        "invalid_params",
                        "prompt requires a non-empty text",
                    );
                    continue;
                }
                *busy = true;
                drop(busy);

                let (approve_tx, approve_rx) = mpsc::channel();
                {
                    let mut slot = state.approval_tx.lock().expect("approval lock");
                    *slot = Some(approve_tx);
                }

                let st = Arc::clone(&state);
                let flags = flags.clone();
                let ws = workspace.to_path_buf();
                let response_id = id.clone();
                state.abort.store(false, Ordering::SeqCst);
                let abort_flag = Arc::clone(&state.abort);

                let join = std::thread::spawn(move || {
                    let rt = tokio::runtime::Runtime::new().expect("tokio");
                    let mut seq = 0u32;
                    let mut hooks = TurnHooks {
                        on_text: Some(Box::new({
                            let st = Arc::clone(&st);
                            move |chunk| {
                                st.notify("message.delta", json!({ "text": chunk }));
                            }
                        })),
                        on_tool_start: Some(Box::new({
                            let st = Arc::clone(&st);
                            move |tool_id, name, args| {
                                st.notify(
                                    "tool.started",
                                    json!({ "id": tool_id, "name": name, "arguments": args }),
                                );
                            }
                        })),
                        on_tool_result: Some(Box::new({
                            let st = Arc::clone(&st);
                            move |tool_id, name, ok, output| {
                                let method = if ok { "tool.completed" } else { "tool.failed" };
                                st.notify(
                                    method,
                                    json!({ "id": tool_id, "name": name, "output": output }),
                                );
                            }
                        })),
                        approve: Some(Box::new(move |description| {
                            seq += 1;
                            let token = format!("approval-{seq}");
                            st.notify(
                                "approval.required",
                                json!({ "token": token, "description": description }),
                            );
                            approve_rx.recv().unwrap_or(false)
                        })),
                        abort: Some(Arc::clone(&abort_flag)),
                    };
                    let mut jsonl = None;
                    rt.block_on(agent::run_turn(
                        &ws,
                        &flags,
                        &text,
                        true,
                        &mut hooks,
                        &mut jsonl,
                    ))
                });

                let outcome = join.join();
                {
                    let mut busy = state.busy.lock().expect("busy lock");
                    *busy = false;
                }
                let mut slot = state.approval_tx.lock().expect("approval lock");
                *slot = None;

                match outcome {
                    Ok(Ok((text, status))) => {
                        state.reply_ok(
                            response_id,
                            json!({ "text": text, "status": status, "aborted": false }),
                        );
                    }
                    Ok(Err(e)) => {
                        state.reply_error(response_id, "internal_error", &e);
                        state.notify("error", json!({ "message": e }));
                    }
                    Err(_) => {
                        state.reply_error(response_id, "internal_error", "prompt thread panicked");
                    }
                }
            }
            "abort" => {
                let aborted = state.abort.swap(true, Ordering::SeqCst);
                if let Ok(mut tx_slot) = state.approval_tx.lock() {
                    if let Some(tx) = tx_slot.take() {
                        let _ = tx.send(false);
                    }
                }
                state.reply_ok(id, json!({ "aborted": aborted }));
            }
            "get_state" => {
                let model = crate::agent::llm::resolve_endpoint()
                    .map(|e| e.model)
                    .unwrap_or_else(|_| "unknown".into());
                let busy = *state.busy.lock().unwrap_or_else(|e| e.into_inner());
                state.reply_ok(
                    id,
                    json!({
                        "aborting": state.abort.load(Ordering::SeqCst),
                        "busy": busy,
                        "protocol": RPC_PROTOCOL_VERSION,
                        "model": model,
                        "workspace": workspace.display().to_string(),
                    }),
                );
            }
            "list_tools" => {
                let read_only = flags.permission_profile.as_deref() == Some("read-only");
                let tools: Vec<Value> = crate::agent::tools::tool_specs(read_only)
                    .into_iter()
                    .filter_map(|t| {
                        t.get("function").map(|f| {
                            json!({
                                "name": f.get("name"),
                                "description": f.get("description"),
                            })
                        })
                    })
                    .collect();
                state.reply_ok(id, json!({ "tools": tools }));
            }
            "approve_tool" => {
                let approved = params_val
                    .get("approved")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Ok(mut slot) = state.approval_tx.lock() {
                    if let Some(tx) = slot.take() {
                        let _ = tx.send(approved);
                    }
                }
                state.reply_ok(id, json!({ "approved": approved }));
            }
            other => {
                state.reply_error(
                    id,
                    "unknown_method",
                    &format!("unknown RPC method: {other}"),
                );
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::RPC_PROTOCOL_VERSION;

    #[test]
    fn rpc_protocol_version_matches_ts() {
        assert_eq!(RPC_PROTOCOL_VERSION, 1);
    }
}