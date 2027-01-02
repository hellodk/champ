//! Deterministic LSP protocol lifecycle regression suite (Issue #584).
//!
//! Uses an in-process duplex-pipe fake LSP server (`tokio::io::duplex`) and
//! protocol-level FIFO barriers (`sync_barrier`) to exercise protocol message
//! ordering, diagnostics freshness, versioned & versionless publishes,
//! cancellation, timeouts, server exit cleanup, unsupported server-initiated
//! requests, and framing/document-size bounds without timing-sensitive sleeps.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use champ_cli_rs::cancel::CancelHandle;
use champ_cli_rs::lsp_manager::{
    read_lsp_message, LspManager, LspServerDef, MAX_LSP_DOC_BYTES, MAX_LSP_FRAME_BYTES,
};
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

static NEXT_WS_ID: AtomicU64 = AtomicU64::new(1);

struct TestWorkspace {
    root: PathBuf,
}

impl TestWorkspace {
    fn new(tag: &str) -> Self {
        let id = NEXT_WS_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "champ-lsp-lifecycle-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create test workspace");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }

    fn write_file(&self, rel: &str, content: &str) -> PathBuf {
        let full = self.root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&full, content).expect("write test file");
        full
    }
}

impl Drop for TestWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct FakeLspServer {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: Option<WriteHalf<DuplexStream>>,
}

impl FakeLspServer {
    fn new(stream: DuplexStream) -> Self {
        let (r, w) = tokio::io::split(stream);
        Self {
            reader: BufReader::new(r),
            writer: Some(w),
        }
    }

    async fn recv(&mut self) -> Option<Value> {
        read_lsp_message(&mut self.reader)
            .await
            .expect("fake server failed to read LSP message")
    }

    async fn recv_expect(&mut self) -> Value {
        self.recv()
            .await
            .expect("expected LSP message from client, got EOF")
    }

    async fn send(&mut self, msg: &Value) {
        let bytes = serde_json::to_vec(msg).expect("serialize LSP message");
        let header = format!("Content-Length: {}\r\n\r\n", bytes.len());
        let writer = self
            .writer
            .as_mut()
            .expect("fake server writer already closed");
        writer
            .write_all(header.as_bytes())
            .await
            .expect("write LSP header");
        writer.write_all(&bytes).await.expect("write LSP body");
        writer.flush().await.expect("flush LSP message");
    }

    async fn send_response(&mut self, id: Value, result: Value) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        }))
        .await;
    }

    async fn send_publish_diagnostics(
        &mut self,
        uri: &str,
        version: Option<i64>,
        diags: Vec<Value>,
    ) {
        let mut params = json!({
            "uri": uri,
            "diagnostics": diags
        });
        if let Some(v) = version {
            params["version"] = json!(v);
        }
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": params
        }))
        .await;
    }

    async fn handle_initialize(&mut self, capabilities: Value) {
        let init = self.recv_expect().await;
        assert_eq!(init["method"], "initialize");
        self.send_response(init["id"].clone(), json!({ "capabilities": capabilities }))
            .await;
        let initialized = self.recv_expect().await;
        assert_eq!(initialized["method"], "initialized");
    }

    /// Sends a lightweight server-initiated request and waits for the client's reply.
    /// Because the client reader processes frames strictly in FIFO order, receiving
    /// the reply deterministically guarantees every preceding server-to-client frame
    /// has been read and applied without using any sleeps.
    async fn sync_barrier(&mut self, id: u64) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "client/registerCapability",
            "params": { "registrations": [] }
        }))
        .await;
        let reply = self.recv_expect().await;
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"], Value::Null);
    }

    /// Deterministically simulates sudden server process exit (closes both stdin and stdout).
    fn exit(self) {
        drop(self);
    }
}

fn rust_server_def() -> LspServerDef {
    LspServerDef {
        id: "rust".into(),
        command: "fake-rust-analyzer".into(),
        args: vec![],
        root_patterns: vec!["Cargo.toml".into()],
        file_extensions: vec![".rs".into()],
        initialization_options: None,
    }
}

async fn setup_connected_manager(
    ws: &TestWorkspace,
    capabilities: Value,
    request_timeout: Duration,
) -> (Arc<LspManager>, FakeLspServer) {
    ws.write_file(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    );
    let def = rust_server_def();
    let mgr = Arc::new(LspManager::with_servers(ws.path(), vec![def.clone()]));
    let (client_stream, server_stream) = tokio::io::duplex(256 * 1024);
    let (client_r, client_w) = tokio::io::split(client_stream);
    let mut server = FakeLspServer::new(server_stream);

    let attach_mgr = Arc::clone(&mgr);
    let root = ws.path().to_path_buf();
    let attach_task = tokio::spawn(async move {
        attach_mgr
            .attach_io_session(def, root, client_r, client_w, request_timeout)
            .await
    });

    server.handle_initialize(capabilities).await;
    attach_task
        .await
        .expect("attach task join")
        .expect("attach_io_session should succeed");

    (mgr, server)
}

fn diag(severity: u64, line: u64, col: u64, message: &str) -> Value {
    json!({
        "range": {
            "start": { "line": line, "character": col },
            "end": { "line": line, "character": col + 1 }
        },
        "severity": severity,
        "message": message
    })
}

#[tokio::test]
async fn out_of_order_versioned_diagnostics_and_stale_generation_rejected() {
    let ws = TestWorkspace::new("versioned-ooo");
    ws.write_file("main.rs", "fn v1() {}\n");
    let (mgr, mut server) = setup_connected_manager(&ws, json!({}), Duration::from_secs(5)).await;

    // Generation 1 (didOpen, version 1)
    let call_v1 = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "main.rs", "timeoutMs": 2000, "stableMs": 0 }),
            )
            .await
        }
    });

    let open_msg = server.recv_expect().await;
    assert_eq!(open_msg["method"], "textDocument/didOpen");
    assert_eq!(open_msg["params"]["textDocument"]["version"], 1);
    let uri = open_msg["params"]["textDocument"]["uri"]
        .as_str()
        .expect("uri")
        .to_string();

    server
        .send_publish_diagnostics(&uri, Some(1), vec![diag(1, 0, 0, "v1 error")])
        .await;
    let out_v1 = call_v1.await.unwrap().expect("v1 diagnostics");
    assert!(out_v1.contains("[error] v1 error"), "got: {out_v1}");

    // Generation 2 (didChange, version 2): server sends stale version 1 before fresh version 2.
    ws.write_file("main.rs", "fn v2() {}\n");
    let call_v2 = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "main.rs", "timeoutMs": 2000, "stableMs": 0 }),
            )
            .await
        }
    });

    let change_v2 = server.recv_expect().await;
    assert_eq!(change_v2["method"], "textDocument/didChange");
    assert_eq!(change_v2["params"]["textDocument"]["version"], 2);

    // Out-of-order stale publish for version 1 MUST be rejected.
    server
        .send_publish_diagnostics(&uri, Some(1), vec![diag(1, 0, 0, "stale v1 error")])
        .await;
    server.sync_barrier(9001).await;
    assert!(
        !call_v2.is_finished(),
        "stale version 1 publish must not satisfy generation 2 wait"
    );
    let mid_state = mgr
        .session_debug_state("rust", ws.path())
        .await
        .expect("debug state");
    assert_eq!(mid_state.stale_diagnostics, 1);

    // Fresh publish for version 2 satisfies the wait.
    server
        .send_publish_diagnostics(&uri, Some(2), vec![diag(2, 0, 3, "fresh v2 warning")])
        .await;
    let out_v2 = call_v2.await.unwrap().expect("v2 diagnostics");
    assert!(
        out_v2.contains("[warning] fresh v2 warning") && !out_v2.contains("stale v1 error"),
        "got: {out_v2}"
    );

    // Generation 3 (didChange, version 3): stale v2 and v1 both rejected; fresh empty v3 accepted.
    ws.write_file("main.rs", "fn v3() {}\n");
    let call_v3 = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "main.rs", "timeoutMs": 2000, "stableMs": 0 }),
            )
            .await
        }
    });

    let change_v3 = server.recv_expect().await;
    assert_eq!(change_v3["method"], "textDocument/didChange");
    assert_eq!(change_v3["params"]["textDocument"]["version"], 3);

    server
        .send_publish_diagnostics(&uri, Some(2), vec![diag(1, 0, 0, "stale v2")])
        .await;
    server
        .send_publish_diagnostics(&uri, Some(1), vec![diag(1, 0, 0, "stale v1")])
        .await;
    server.sync_barrier(9002).await;
    assert!(!call_v3.is_finished());

    server.send_publish_diagnostics(&uri, Some(3), vec![]).await;
    let out_v3 = call_v3.await.unwrap().expect("v3 diagnostics");
    assert_eq!(out_v3, "No diagnostics.\n");

    let final_state = mgr
        .session_debug_state("rust", ws.path())
        .await
        .expect("debug state");
    assert_eq!(final_state.stale_diagnostics, 0);
    assert_eq!(final_state.pending_requests, 0);
    assert_eq!(final_state.doc_versions.values().copied().next(), Some(3));
    assert_eq!(
        final_state.doc_synced_gens.values().copied().next(),
        Some(3)
    );
}

#[tokio::test]
async fn versionless_diagnostics_around_edit_and_settle_window() {
    let ws = TestWorkspace::new("versionless-settle");
    ws.write_file("main.rs", "fn v1() {}\n");
    let (mgr, mut server) = setup_connected_manager(&ws, json!({}), Duration::from_secs(5)).await;

    // 1. Cold lsp_diagnostics opens v1; server does NOT publish within the 250ms quick-wait.
    let pending_call = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.execute_tool("lsp_diagnostics", &json!({ "path": "main.rs" }))
                .await
        }
    });

    let open_msg = server.recv_expect().await;
    assert_eq!(open_msg["method"], "textDocument/didOpen");
    let uri = open_msg["params"]["textDocument"]["uri"]
        .as_str()
        .expect("uri")
        .to_string();

    let pending_out = pending_call.await.unwrap().expect("pending diagnostics");
    assert!(
        pending_out.contains("Diagnostics pending for main.rs"),
        "got: {pending_out}"
    );

    // 2. Edit to v2 BEFORE v1's versionless publish arrives -> pending_publishes becomes 2.
    ws.write_file("main.rs", "fn v2() {}\n");
    let wait_v2 = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.execute_tool(
                "wait_for_diagnostics",
                &json!({ "path": "main.rs", "timeoutMs": 2000, "stableMs": 0 }),
            )
            .await
        }
    });

    let change_v2 = server.recv_expect().await;
    assert_eq!(change_v2["method"], "textDocument/didChange");
    assert_eq!(change_v2["params"]["textDocument"]["version"], 2);

    // First versionless publish (stale v1) decrements pending_publishes 2 -> 1 and is NOT returned.
    server
        .send_publish_diagnostics(&uri, None, vec![diag(1, 0, 0, "stale v1 versionless")])
        .await;
    server.sync_barrier(9003).await;
    assert!(
        !wait_v2.is_finished(),
        "stale v1 versionless publish must be consumed before v2"
    );
    let mid = mgr
        .session_debug_state("rust", ws.path())
        .await
        .expect("debug state");
    assert_eq!(mid.doc_pending_publishes.values().copied().next(), Some(1));

    // Second versionless publish (fresh v2) satisfies the wait.
    server
        .send_publish_diagnostics(&uri, None, vec![diag(2, 0, 0, "fresh v2 versionless")])
        .await;
    let out_v2 = wait_v2.await.unwrap().expect("v2 diagnostics");
    assert!(
        out_v2.contains("[warning] fresh v2 versionless")
            && !out_v2.contains("stale v1 versionless"),
        "got: {out_v2}"
    );

    // 3. Edit to v3: fresh versionless v3 arrives, then a trailing stale versionless publish
    // arrives inside the 180ms VERSIONLESS_SETTLE window and must be rejected (not overwrite v3).
    ws.write_file("main.rs", "fn v3() {}\n");
    let diag_v3 = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.execute_tool("lsp_diagnostics", &json!({ "path": "main.rs" }))
                .await
        }
    });

    let change_v3 = server.recv_expect().await;
    assert_eq!(change_v3["method"], "textDocument/didChange");
    assert_eq!(change_v3["params"]["textDocument"]["version"], 3);

    // Fresh v3 versionless publish arrives -> triggers VERSIONLESS_SETTLE window.
    server
        .send_publish_diagnostics(&uri, None, vec![diag(2, 0, 0, "v3 fresh settle")])
        .await;
    server.sync_barrier(9004).await;

    // Trailing stale versionless publish arrives during settle window -> must be ignored.
    server
        .send_publish_diagnostics(&uri, None, vec![diag(1, 0, 0, "v2 trailing stale")])
        .await;
    server.sync_barrier(9005).await;

    let out_v3 = diag_v3.await.unwrap().expect("v3 settled diagnostics");
    assert!(
        out_v3.contains("[warning] v3 fresh settle") && !out_v3.contains("v2 trailing stale"),
        "trailing versionless publish during settle window must not overwrite fresh v3, got: {out_v3}"
    );
}

#[tokio::test]
async fn cancellation_and_timeout_while_waiting_for_diagnostics_cleans_up_pending_state() {
    // Subcase A: Cancel while waiting for push diagnostics.
    {
        let ws = TestWorkspace::new("cancel-push");
        ws.write_file("main.rs", "fn main() {}\n");
        let (mgr, mut server) =
            setup_connected_manager(&ws, json!({}), Duration::from_secs(5)).await;

        let cancel = CancelHandle::new();
        let wait_call = tokio::spawn({
            let mgr = Arc::clone(&mgr);
            let cancel = cancel.clone();
            async move {
                mgr.execute_tool_with_cancel(
                    "wait_for_diagnostics",
                    &json!({ "path": "main.rs", "timeoutMs": 5000, "stableMs": 100 }),
                    Some(&cancel),
                )
                .await
            }
        });

        let open_msg = server.recv_expect().await;
        assert_eq!(open_msg["method"], "textDocument/didOpen");

        cancel.cancel();
        let err = wait_call.await.unwrap().unwrap_err();
        assert!(err.is_cancelled() && err.to_string().contains("cancelled"), "got: {err}");

        let st = mgr
            .session_debug_state("rust", ws.path())
            .await
            .expect("debug state");
        assert_eq!(st.pending_requests, 0);
        assert!(st.doc_sync_in_progress.values().all(|&in_prog| !in_prog));
    }

    // Subcase B: Cancel while waiting for pull diagnostics (`textDocument/diagnostic`).
    {
        let ws = TestWorkspace::new("cancel-pull");
        ws.write_file("main.rs", "fn main() {}\n");
        let (mgr, mut server) = setup_connected_manager(
            &ws,
            json!({ "diagnosticProvider": { "interFileDependencies": false } }),
            Duration::from_secs(5),
        )
        .await;

        let cancel = CancelHandle::new();
        let wait_call = tokio::spawn({
            let mgr = Arc::clone(&mgr);
            let cancel = cancel.clone();
            async move {
                mgr.execute_tool_with_cancel(
                    "wait_for_diagnostics",
                    &json!({ "path": "main.rs", "timeoutMs": 5000, "stableMs": 100 }),
                    Some(&cancel),
                )
                .await
            }
        });

        let open_msg = server.recv_expect().await;
        assert_eq!(open_msg["method"], "textDocument/didOpen");
        let pull_req = server.recv_expect().await;
        assert_eq!(pull_req["method"], "textDocument/diagnostic");
        let req_id = pull_req["id"].clone();

        // Confirm request is tracked in pending before cancellation.
        let before = mgr
            .session_debug_state("rust", ws.path())
            .await
            .expect("debug state");
        assert_eq!(before.pending_requests, 1);

        cancel.cancel();
        let err = wait_call.await.unwrap().unwrap_err();
        assert!(err.is_cancelled() && err.to_string().contains("cancelled"), "got: {err}");

        let cancel_notif = server.recv_expect().await;
        assert_eq!(cancel_notif["method"], "$/cancelRequest");
        assert_eq!(cancel_notif["params"]["id"], req_id);

        let after = mgr
            .session_debug_state("rust", ws.path())
            .await
            .expect("debug state");
        assert_eq!(after.pending_requests, 0);
        assert!(after.doc_sync_in_progress.values().all(|&in_prog| !in_prog));
    }

    // Subcase C: Timeout while waiting for push diagnostics.
    {
        let ws = TestWorkspace::new("timeout-push");
        ws.write_file("main.rs", "fn main() {}\n");
        let (mgr, mut server) =
            setup_connected_manager(&ws, json!({}), Duration::from_secs(5)).await;

        let wait_call = tokio::spawn({
            let mgr = Arc::clone(&mgr);
            async move {
                mgr.execute_tool(
                    "wait_for_diagnostics",
                    &json!({ "path": "main.rs", "timeoutMs": 30, "stableMs": 10 }),
                )
                .await
            }
        });

        let open_msg = server.recv_expect().await;
        assert_eq!(open_msg["method"], "textDocument/didOpen");

        let out = wait_call.await.unwrap().expect("timeout message");
        assert!(
            out.contains("Timed out waiting for diagnostics for main.rs after 30ms"),
            "got: {out}"
        );

        let st = mgr
            .session_debug_state("rust", ws.path())
            .await
            .expect("debug state");
        assert_eq!(st.pending_requests, 0);
        assert!(st.doc_sync_in_progress.values().all(|&in_prog| !in_prog));
    }

    // Subcase D: Timeout on an outstanding JSON-RPC request cleans up pending and sends $/cancelRequest.
    {
        let ws = TestWorkspace::new("timeout-req");
        ws.write_file("main.rs", "fn main() {}\n");
        let (mgr, mut server) =
            setup_connected_manager(&ws, json!({}), Duration::from_millis(30)).await;

        let hover_call = tokio::spawn({
            let mgr = Arc::clone(&mgr);
            async move {
                mgr.execute_tool(
                    "lsp_hover",
                    &json!({ "path": "main.rs", "line": 1, "character": 0 }),
                )
                .await
            }
        });

        let open_msg = server.recv_expect().await;
        assert_eq!(open_msg["method"], "textDocument/didOpen");
        let hover_req = server.recv_expect().await;
        assert_eq!(hover_req["method"], "textDocument/hover");
        let req_id = hover_req["id"].clone();

        let err = hover_call.await.unwrap().unwrap_err();
        assert!(
            err.to_string()
                .contains("LSP request textDocument/hover timed out"),
            "got: {err}"
        );

        let cancel_notif = server.recv_expect().await;
        assert_eq!(cancel_notif["method"], "$/cancelRequest");
        assert_eq!(cancel_notif["params"]["id"], req_id);

        let st = mgr
            .session_debug_state("rust", ws.path())
            .await
            .expect("debug state");
        assert_eq!(st.pending_requests, 0);
    }
}

#[tokio::test]
async fn server_exit_with_outstanding_request_errors_deterministically_and_cleans_up() {
    // Subcase A: Server exits while a JSON-RPC request (`textDocument/hover`) is in flight.
    {
        let ws = TestWorkspace::new("exit-hover");
        ws.write_file("main.rs", "fn main() {}\n");
        let (mgr, mut server) =
            setup_connected_manager(&ws, json!({}), Duration::from_secs(10)).await;

        let hover_call = tokio::spawn({
            let mgr = Arc::clone(&mgr);
            async move {
                mgr.execute_tool(
                    "lsp_hover",
                    &json!({ "path": "main.rs", "line": 1, "character": 0 }),
                )
                .await
            }
        });

        let open_msg = server.recv_expect().await;
        assert_eq!(open_msg["method"], "textDocument/didOpen");
        let hover_req = server.recv_expect().await;
        assert_eq!(hover_req["method"], "textDocument/hover");

        let mid = mgr
            .session_debug_state("rust", ws.path())
            .await
            .expect("debug state");
        assert!(mid.alive);
        assert_eq!(mid.pending_requests, 1);

        // Deterministic process exit (EOF).
        server.exit();

        let err = hover_call.await.unwrap().unwrap_err();
        assert!(
            err.to_string()
                .contains("LSP closed before textDocument/hover completed"),
            "got: {err}"
        );

        let after = mgr
            .session_debug_state("rust", ws.path())
            .await
            .expect("debug state");
        assert!(!after.alive, "session must be marked dead after EOF");
        assert_eq!(
            after.pending_requests, 0,
            "pending requests must be cleared on server exit"
        );

        let statuses = mgr.statuses().await;
        assert!(!statuses[0].running);
    }

    // Subcase B: Server exits while `wait_for_diagnostics` is waiting for publishDiagnostics.
    {
        let ws = TestWorkspace::new("exit-diag");
        ws.write_file("main.rs", "fn main() {}\n");
        let (mgr, mut server) =
            setup_connected_manager(&ws, json!({}), Duration::from_secs(10)).await;

        let wait_call = tokio::spawn({
            let mgr = Arc::clone(&mgr);
            async move {
                mgr.execute_tool(
                    "wait_for_diagnostics",
                    &json!({ "path": "main.rs", "timeoutMs": 10000, "stableMs": 100 }),
                )
                .await
            }
        });

        let open_msg = server.recv_expect().await;
        assert_eq!(open_msg["method"], "textDocument/didOpen");

        server.exit();

        let out = wait_call.await.unwrap().expect("closed notice");
        assert_eq!(
            out,
            "LSP closed before publishing diagnostics for main.rs.\n"
        );

        let after = mgr
            .session_debug_state("rust", ws.path())
            .await
            .expect("debug state");
        assert!(!after.alive);
        assert_eq!(after.pending_requests, 0);
    }
}

#[tokio::test]
async fn unsupported_server_initiated_requests_return_method_not_found_without_wedging_client() {
    let ws = TestWorkspace::new("server-req");
    ws.write_file("main.rs", "fn main() {}\n");
    let (mgr, mut server) = setup_connected_manager(&ws, json!({}), Duration::from_secs(5)).await;

    let hover_call = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move {
            mgr.execute_tool(
                "lsp_hover",
                &json!({ "path": "main.rs", "line": 1, "character": 0 }),
            )
            .await
        }
    });

    let open_msg = server.recv_expect().await;
    assert_eq!(open_msg["method"], "textDocument/didOpen");
    let hover_req = server.recv_expect().await;
    assert_eq!(hover_req["method"], "textDocument/hover");
    let hover_id = hover_req["id"].clone();

    // 1. Unsupported `workspace/applyEdit` -> JSON-RPC -32601 MethodNotFound.
    server
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 100,
            "method": "workspace/applyEdit",
            "params": { "edit": {} }
        }))
        .await;
    let apply_reply = server.recv_expect().await;
    assert_eq!(apply_reply["id"], 100);
    assert_eq!(apply_reply["error"]["code"], -32601);
    assert!(apply_reply.get("result").is_none());

    // 2. Arbitrary unknown server-initiated method -> JSON-RPC -32601 MethodNotFound.
    server
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "experimental/nonExistentRequest",
            "params": {}
        }))
        .await;
    let unknown_reply = server.recv_expect().await;
    assert_eq!(unknown_reply["id"], 101);
    assert_eq!(unknown_reply["error"]["code"], -32601);
    assert!(unknown_reply.get("result").is_none());

    // 3. Supported `workspace/configuration` still returns array of nulls.
    server
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "workspace/configuration",
            "params": { "items": [{ "section": "rust" }, { "section": "check" }] }
        }))
        .await;
    let cfg_reply = server.recv_expect().await;
    assert_eq!(cfg_reply["id"], 102);
    assert_eq!(cfg_reply["result"], json!([null, null]));

    // 4. Supported `client/registerCapability` still returns result: null.
    server
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 103,
            "method": "client/registerCapability",
            "params": { "registrations": [] }
        }))
        .await;
    let reg_reply = server.recv_expect().await;
    assert_eq!(reg_reply["id"], 103);
    assert_eq!(reg_reply["result"], Value::Null);
    assert!(reg_reply.get("error").is_none());

    // 5. Client is not wedged: replying to the original hover request succeeds cleanly.
    server
        .send_response(hover_id, json!({ "contents": "fn main()" }))
        .await;
    let hover_out = hover_call.await.unwrap().expect("hover should succeed");
    assert_eq!(hover_out, "fn main()\n");

    let st = mgr
        .session_debug_state("rust", ws.path())
        .await
        .expect("debug state");
    assert!(st.alive);
    assert_eq!(st.pending_requests, 0);
}

#[tokio::test]
async fn lsp_header_content_length_and_document_size_bounds() {
    // 1. Missing Content-Length header.
    let missing_cl = b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n{}";
    let mut r = BufReader::new(&missing_cl[..]);
    let err = read_lsp_message(&mut r).await.unwrap_err();
    assert!(err.contains("missing Content-Length"), "got: {err}");

    // 2. Non-numeric Content-Length header.
    let bad_cl = b"Content-Length: not-a-number\r\n\r\n{}";
    let mut r = BufReader::new(&bad_cl[..]);
    let err = read_lsp_message(&mut r).await.unwrap_err();
    assert!(err.contains("invalid Content-Length"), "got: {err}");

    // 3. Oversized Content-Length > MAX_LSP_FRAME_BYTES.
    let oversized = format!("Content-Length: {}\r\n\r\n", MAX_LSP_FRAME_BYTES + 1);
    let mut r = BufReader::new(oversized.as_bytes());
    let err = read_lsp_message(&mut r).await.unwrap_err();
    assert!(err.contains("exceeds maximum allowed size"), "got: {err}");

    // 4. Valid frame with leading blank lines, case-insensitive header, and extra header.
    let body = br#"{"jsonrpc":"2.0","id":7,"result":"ok"}"#;
    let mut valid = format!(
        "\r\n\r\nContent-Type: application/json\r\ncOnTeNt-LeNgTh: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    valid.extend_from_slice(body);
    let mut r = BufReader::new(&valid[..]);
    let parsed = read_lsp_message(&mut r)
        .await
        .expect("valid frame")
        .expect("some value");
    assert_eq!(parsed["id"], 7);
    assert_eq!(parsed["result"], "ok");
    assert!(read_lsp_message(&mut r).await.expect("eof").is_none());

    // 5. Document size bound (> MAX_LSP_DOC_BYTES) rejected before sending didOpen.
    let ws = TestWorkspace::new("doc-bounds");
    let (mgr, _server) = setup_connected_manager(&ws, json!({}), Duration::from_secs(5)).await;
    let huge = fs::File::create(ws.path().join("huge.rs")).expect("create huge.rs");
    huge.set_len(MAX_LSP_DOC_BYTES + 1).expect("set_len");

    let err = mgr
        .execute_tool(
            "lsp_hover",
            &json!({ "path": "huge.rs", "line": 1, "character": 0 }),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("exceeds LSP sync size limit"),
        "got: {err}"
    );

    let st = mgr
        .session_debug_state("rust", ws.path())
        .await
        .expect("debug state");
    assert_eq!(st.synced_docs, 0);
    assert_eq!(st.pending_requests, 0);
}

/// Issue #647: fixture workspace covering nested root detection, files with
/// spaces & non-ASCII characters, core language features, diagnostics
/// publish/clear, and explicit unsupported capability handling.
#[tokio::test]
async fn lsp_fixture_workspace_core_features_and_unicode_paths() {
    let ws = TestWorkspace::new("fixture-core");
    let nested = ws.path().join("packages/app");
    ws.write_file(
        "packages/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    let spaced_file = ws.write_file(
        "packages/app/src/my café.rs",
        "pub fn greet() -> &'static str { \"hi\" }\n",
    );
    let root = champ_cli_rs::lsp_manager::find_project_root(
        ws.path(),
        &spaced_file,
        &["Cargo.toml".into()],
    );
    assert_eq!(
        root.canonicalize().unwrap(),
        nested.canonicalize().unwrap(),
        "nested Cargo.toml must be detected as project root"
    );

    let mut def = rust_server_def();
    def.initialization_options = Some(json!({ "fixture": true }));
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (client_r, client_w) = tokio::io::split(client_io);
    let mgr = Arc::new(LspManager::with_servers(ws.path(), vec![def.clone()]));
    let mut server = FakeLspServer::new(server_io);

    let attach_mgr = Arc::clone(&mgr);
    let attach_root = nested.clone();
    let attach_task = tokio::spawn(async move {
        attach_mgr
            .attach_io_session(def, attach_root, client_r, client_w, Duration::from_secs(5))
            .await
    });
    let init_req = server.recv_expect().await;
    assert_eq!(init_req["method"], "initialize");
    assert_eq!(
        init_req["params"]["initializationOptions"],
        json!({ "fixture": true })
    );
    server
        .send_response(init_req["id"].clone(), json!({ "capabilities": {} }))
        .await;
    let initialized = server.recv_expect().await;
    assert_eq!(initialized["method"], "initialized");
    attach_task
        .await
        .expect("attach join")
        .expect("attach session");

    let expected_uri = format!(
        "file://{}",
        spaced_file
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .replace(' ', "%20")
            .replace("é", "%C3%A9")
    );

    // Diagnostics publish then clear on the spaced/non-ASCII URI.
    server
        .send_publish_diagnostics(
            &expected_uri,
            Some(1),
            vec![json!({
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 3 } },
                "severity": 1,
                "message": "fixture error"
            })],
        )
        .await;
    let mgr_hover = Arc::clone(&mgr);
    let hover_task = tokio::spawn(async move {
        mgr_hover
            .execute_tool(
                "lsp_hover",
                &json!({ "path": "packages/app/src/my café.rs", "line": 1, "character": 7 }),
            )
            .await
    });
    let did_open = server.recv_expect().await;
    assert_eq!(did_open["method"], "textDocument/didOpen");
    assert_eq!(did_open["params"]["textDocument"]["uri"], expected_uri);
    let hover_req = server.recv_expect().await;
    assert_eq!(hover_req["method"], "textDocument/hover");
    server
        .send_response(
            hover_req["id"].clone(),
            json!({ "contents": { "kind": "markdown", "value": "fn greet() -> &'static str" } }),
        )
        .await;
    let hover_out = hover_task.await.unwrap().expect("hover ok");
    assert!(hover_out.contains("fn greet()"), "got: {hover_out}");

    // Definition & unsupported references (null result handled gracefully).
    let mgr_def = Arc::clone(&mgr);
    let def_task = tokio::spawn(async move {
        mgr_def
            .execute_tool(
                "lsp_definition",
                &json!({ "path": "packages/app/src/my café.rs", "line": 1, "character": 7 }),
            )
            .await
    });
    let def_req = server.recv_expect().await;
    assert_eq!(def_req["method"], "textDocument/definition");
    server
        .send_response(
            def_req["id"].clone(),
            json!({
                "uri": expected_uri,
                "range": { "start": { "line": 0, "character": 7 }, "end": { "line": 0, "character": 12 } }
            }),
        )
        .await;
    let def_out = def_task.await.unwrap().expect("def ok");
    assert!(def_out.contains("my café.rs"), "got: {def_out}");

    let mgr_refs = Arc::clone(&mgr);
    let refs_task = tokio::spawn(async move {
        mgr_refs
            .execute_tool(
                "lsp_references",
                &json!({ "path": "packages/app/src/my café.rs", "line": 1, "character": 7 }),
            )
            .await
    });
    let refs_req = server.recv_expect().await;
    assert_eq!(refs_req["method"], "textDocument/references");
    server
        .send_response(refs_req["id"].clone(), Value::Null)
        .await;
    let refs_out = refs_task.await.unwrap().expect("null refs should not fail");
    assert!(refs_out.to_lowercase().contains("no "), "got: {refs_out}");

    // Document symbols & workspace symbols.
    let mgr_sym = Arc::clone(&mgr);
    let sym_task = tokio::spawn(async move {
        mgr_sym
            .execute_tool(
                "lsp_document_symbols",
                &json!({ "path": "packages/app/src/my café.rs" }),
            )
            .await
    });
    let sym_req = server.recv_expect().await;
    assert_eq!(sym_req["method"], "textDocument/documentSymbol");
    server
        .send_response(
            sym_req["id"].clone(),
            json!([{
                "name": "greet",
                "kind": 12,
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 38 } },
                "selectionRange": { "start": { "line": 0, "character": 7 }, "end": { "line": 0, "character": 12 } }
            }]),
        )
        .await;
    let sym_out = sym_task.await.unwrap().expect("doc symbols ok");
    assert!(sym_out.contains("greet"), "got: {sym_out}");

    let mgr_ws = Arc::clone(&mgr);
    let ws_task = tokio::spawn(async move {
        mgr_ws
            .execute_tool("lsp_workspace_symbols", &json!({ "query": "greet" }))
            .await
    });
    let ws_req = server.recv_expect().await;
    assert_eq!(ws_req["method"], "workspace/symbol");
    server
        .send_response(
            ws_req["id"].clone(),
            json!([{
                "name": "greet",
                "kind": 12,
                "location": {
                    "uri": expected_uri,
                    "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 12 } }
                }
            }]),
        )
        .await;
    let ws_out = ws_task.await.unwrap().expect("ws symbols ok");
    assert!(ws_out.contains("greet"), "got: {ws_out}");

    // Diagnostics clear.
    server
        .send_publish_diagnostics(&expected_uri, Some(2), vec![])
        .await;
    let snap = mgr.diagnostics_snapshot_all().await;
    assert!(
        snap.items.is_empty(),
        "expected diagnostics cleared, got: {:?}",
        snap.items
    );
}

/// Issue #648: bounded restarts, explicit lifecycle states, and redacted startup stderr.
#[tokio::test]
async fn lsp_lifecycle_bounds_restarts_and_surfaces_unhealthy_state() {
    use champ_cli_rs::lsp_manager::LspServerState;

    let ws = TestWorkspace::new("restart-bound");
    ws.write_file(
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    );
    ws.write_file("src/lib.rs", "pub fn x() {}\n");

    let missing_def = LspServerDef {
        id: "rust".into(),
        command: "definitely-nonexistent-champ-lsp-bin".into(),
        args: vec![],
        root_patterns: vec!["Cargo.toml".into()],
        file_extensions: vec![".rs".into()],
        initialization_options: None,
    };
    let mgr = LspManager::with_servers(ws.path(), vec![missing_def]);

    let initial = mgr.statuses().await;
    assert_eq!(initial[0].state, LspServerState::Stopped);

    // Exhaust MAX_CONSECUTIVE_RESTARTS (3) attempts.
    for _ in 0..3 {
        let err = mgr
            .execute_tool(
                "lsp_hover",
                &json!({ "path": "src/lib.rs", "line": 1, "character": 0 }),
            )
            .await
            .unwrap_err();
        assert!(!err.to_string().is_empty());
    }
    let capped_err = mgr
        .execute_tool(
            "lsp_hover",
            &json!({ "path": "src/lib.rs", "line": 1, "character": 0 }),
        )
        .await
        .unwrap_err();
    assert!(
        capped_err
            .to_string()
            .contains("consecutive startup/crash failures"),
        "expected bounded restart error, got: {capped_err}"
    );

    let after = mgr.statuses().await;
    assert_eq!(after[0].state, LspServerState::Unhealthy);
    assert!(after[0].error.is_some());
}

/// Issue #649: reproducible small (10), medium (100), and large (1,000) file
/// workspace discovery benchmark.
#[test]
fn lsp_benchmark_workspace_discovery_scales() {
    for count in [10usize, 100, 1000] {
        let ws = TestWorkspace::new(&format!("bench-{count}"));
        ws.write_file(
            "Cargo.toml",
            "[package]\nname = \"bench\"\nversion = \"0.1.0\"\n",
        );
        for i in 0..count {
            let dir = i / 50;
            ws.write_file(
                &format!("src/mod_{dir}/file_{i}.rs"),
                &format!("pub fn f_{i}() -> usize {{ {i} }}\n"),
            );
        }
        let mgr = LspManager::new(ws.path());
        let start = std::time::Instant::now();
        let (groups, discovered, truncated) = mgr.benchmark_discovery();
        let elapsed = start.elapsed();
        eprintln!(
            "lsp_bench size={count} groups={groups} discovered={discovered} truncated={truncated} elapsed_ms={:.2}",
            elapsed.as_secs_f64() * 1000.0
        );
        // Default discovery cap is 500 files (CHAMP_LSP_MAX_DISCOVER_FILES); overflow is reported.
        let expected_discovered = count.min(500);
        assert_eq!(
            discovered, expected_discovered,
            "expected {expected_discovered} files discovered"
        );
        assert_eq!(truncated, count - expected_discovered);
    }
}

#[tokio::test]
async fn lsp_extended_read_only_tools_completion_code_actions_format_rename() {
    let ws = TestWorkspace::new("ext-tools");
    ws.write_file("Cargo.toml", "[package]\nname = \"ext\"\nversion = \"0.1.0\"\n");
    ws.write_file("src/lib.rs", "pub fn old_name() -> i32 { 1 }\n");

    let (mgr, mut server) =
        setup_connected_manager(&ws, json!({}), Duration::from_secs(5)).await;

    // 1. lsp_completion
    let comp_task = {
        let mgr = mgr.clone();
        tokio::spawn(async move {
            mgr.execute_tool_with_cancel(
                "lsp_completion",
                &json!({ "path": "src/lib.rs", "line": 1, "character": 7 }),
                None,
            )
            .await
        })
    };
    let did_open = server.recv_expect().await;
    assert_eq!(did_open["method"], "textDocument/didOpen");
    let req = server.recv_expect().await;
    assert_eq!(req["method"], "textDocument/completion");
    server
        .send_response(
            req["id"].clone(),
            json!({ "items": [{ "label": "old_name", "detail": "fn() -> i32" }] }),
        )
        .await;
    let out = comp_task.await.unwrap().unwrap();
    assert!(out.contains("old_name"), "got: {out}");

    // 2. lsp_code_actions
    let ca_task = {
        let mgr = mgr.clone();
        tokio::spawn(async move {
            mgr.execute_tool_with_cancel(
                "lsp_code_actions",
                &json!({ "path": "src/lib.rs", "line": 1, "character": 0 }),
                None,
            )
            .await
        })
    };
    let req = server.recv_expect().await;
    assert_eq!(req["method"], "textDocument/codeAction");
    server
        .send_response(
            req["id"].clone(),
            json!([{ "title": "Add doc comment", "kind": "refactor" }]),
        )
        .await;
    let out = ca_task.await.unwrap().unwrap();
    assert!(out.contains("Add doc comment"), "got: {out}");

    // 3. lsp_format (preview-only, does not mutate file)
    let fmt_task = {
        let mgr = mgr.clone();
        tokio::spawn(async move {
            mgr.execute_tool_with_cancel(
                "lsp_format",
                &json!({ "path": "src/lib.rs", "tabSize": 4, "insertSpaces": true }),
                None,
            )
            .await
        })
    };
    let req = server.recv_expect().await;
    assert_eq!(req["method"], "textDocument/formatting");
    server
        .send_response(
            req["id"].clone(),
            json!([{
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 10 } },
                "newText": "pub fn old_name()"
            }]),
        )
        .await;
    let out = fmt_task.await.unwrap().unwrap();
    assert!(out.contains("Formatting preview"), "got: {out}");

    // 4. lsp_rename (preview-only, does not mutate file)
    let ren_task = {
        let mgr = mgr.clone();
        tokio::spawn(async move {
            mgr.execute_tool_with_cancel(
                "lsp_rename",
                &json!({ "path": "src/lib.rs", "line": 1, "character": 7, "newName": "new_name" }),
                None,
            )
            .await
        })
    };
    let req = server.recv_expect().await;
    assert_eq!(req["method"], "textDocument/rename");
    assert_eq!(req["params"]["newName"], "new_name");
    let uri = format!("file://{}", ws.path().join("src/lib.rs").display());
    server
        .send_response(
            req["id"].clone(),
            json!({
                "changes": {
                    uri: [{
                        "range": { "start": { "line": 0, "character": 7 }, "end": { "line": 0, "character": 15 } },
                        "newText": "new_name"
                    }]
                }
            }),
        )
        .await;
    let out = ren_task.await.unwrap().unwrap();
    assert!(out.contains("Rename preview"), "got: {out}");
    assert!(out.contains("src/lib.rs: 1 edit(s)"), "got: {out}");

    mgr.shutdown().await;
}
