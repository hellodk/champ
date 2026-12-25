//! RPC-style approval payload includes structured tool previews.

use champ_cli_rs::agent::tool_preview::{build_tool_preview, ApprovalRequest};
use serde_json::json;
use std::fs;

#[test]
fn edit_file_preview_has_diff_hunk_for_rpc() {
    let dir = std::env::temp_dir().join(format!("champ-term-approval-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("x.rs"), "old\n").unwrap();
    let args = json!({"path": "x.rs", "old_string": "old\n", "new_string": "new\n"});
    let preview = build_tool_preview(&dir, "edit_file", &args).expect("preview");
    assert!(preview.content.contains("-old"));
    assert!(preview.content.contains("+new"));

    let req = ApprovalRequest::new("edit_file", &args, "policy ASK", Some(preview));
    let event = json!({
        "type": "approval.required",
        "tool": req.tool_name,
        "preview": req.preview,
        "policyReason": req.policy_reason,
    });
    let line = event.to_string();
    assert!(line.contains("\"preview\""));
    assert!(line.contains("+new"));
    let _ = fs::remove_dir_all(&dir);
}
