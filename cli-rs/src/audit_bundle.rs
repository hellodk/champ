//! Enterprise verifiable audit bundles and policy-as-code test runner.
//!
//! Exports `.champ/audit.jsonl` alongside its SHA-256 hash-chain verification status
//! and an outer integrity digest so compliance teams can verify tamper-evidence offline.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::audit_log::{
    read_audit_snapshot, verify_hash_chain, verify_hash_chain_from_str, VERIFIED_CHAIN_STATUS,
};
use crate::error::{ChampError, ChampResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditBundle {
    pub schema_version: u32,
    pub chain_status: String,
    pub verified_entries: usize,
    pub raw_jsonl: String,
    pub bundle_sha256: String,
}

fn compute_bundle_digest(
    schema_version: u32,
    chain_status: &str,
    verified_entries: usize,
    raw_jsonl: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(schema_version.to_le_bytes());
    hasher.update(b"|");
    hasher.update(chain_status.as_bytes());
    hasher.update(b"|");
    hasher.update((verified_entries as u64).to_le_bytes());
    hasher.update(b"|");
    hasher.update(raw_jsonl.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Export a tamper-evident audit bundle for `workspace`.
pub fn export_audit_bundle(workspace: &Path) -> ChampResult<AuditBundle> {
    let raw_jsonl = read_audit_snapshot(workspace)
        .map_err(|reason| ChampError::policy_denied(Some("audit-chain".into()), reason))?;
    let verified_entries = verify_hash_chain_from_str(&raw_jsonl)
        .map_err(|reason| ChampError::policy_denied(Some("audit-chain".into()), reason))?;
    let chain_status = VERIFIED_CHAIN_STATUS.to_string();
    let schema_version = 1;
    let bundle_sha256 =
        compute_bundle_digest(schema_version, &chain_status, verified_entries, &raw_jsonl);

    Ok(AuditBundle {
        schema_version,
        chain_status,
        verified_entries,
        raw_jsonl,
        bundle_sha256,
    })
}

/// Verify an exported `AuditBundle` offline; validates both the outer digest and
/// the embedded JSONL SHA-256 hash chain and entry count.
pub fn verify_audit_bundle(bundle: &AuditBundle) -> ChampResult<()> {
    if bundle.schema_version != 1 {
        return Err(ChampError::validation(
            "schemaVersion",
            format!("unsupported audit bundle version {}", bundle.schema_version),
        ));
    }
    let expected = compute_bundle_digest(
        bundle.schema_version,
        &bundle.chain_status,
        bundle.verified_entries,
        &bundle.raw_jsonl,
    );
    if !expected.eq_ignore_ascii_case(&bundle.bundle_sha256) {
        return Err(ChampError::policy_denied(
            Some("audit-bundle-integrity".into()),
            "audit bundle SHA-256 digest mismatch — bundle has been tampered with",
        ));
    }
    if bundle.chain_status != VERIFIED_CHAIN_STATUS {
        return Err(ChampError::policy_denied(
            Some("audit-bundle-integrity".into()),
            format!(
                "audit bundle chainStatus is not verified: '{}'",
                bundle.chain_status
            ),
        ));
    }
    let actual_entries = verify_hash_chain_from_str(&bundle.raw_jsonl).map_err(|reason| {
        ChampError::policy_denied(
            Some("audit-chain".into()),
            format!("embedded audit hash chain invalid: {reason}"),
        )
    })?;
    if actual_entries != bundle.verified_entries {
        return Err(ChampError::policy_denied(
            Some("audit-bundle-integrity".into()),
            format!(
                "audit bundle verifiedEntries mismatch: claimed {}, verified {}",
                bundle.verified_entries, actual_entries
            ),
        ));
    }
    Ok(())
}

fn default_empty_object() -> serde_json::Value {
    serde_json::json!({})
}

/// Single policy-as-code test case evaluated against workspace policy rules.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyTestCase {
    pub name: String,
    pub tool: String,
    #[serde(default = "default_empty_object")]
    pub args: serde_json::Value,
    pub expected_action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyTestOutcome {
    pub name: String,
    pub passed: bool,
    pub expected: String,
    pub actual: String,
}

/// Evaluate a list of policy-as-code test cases against the workspace's loaded policy layers.
pub fn run_policy_test_cases(
    workspace: &Path,
    cases: &[PolicyTestCase],
    headless: bool,
) -> ChampResult<Vec<PolicyTestOutcome>> {
    let layers = crate::policy_cmd::load_policy_layers_struct(workspace, None)
        .map_err(|e| ChampError::policy_denied(Some("policy-load".into()), e))?;
    Ok(cases
        .iter()
        .map(|case| {
            let requires_approval = crate::policy_cmd::tool_requires_approval(&case.tool);
            let eval = crate::policy_cmd::evaluate_tool_call_in_workspace(
                &layers,
                Some(workspace),
                &case.tool,
                &case.args,
                requires_approval,
                headless,
            );
            let actual = eval.decision.to_ascii_lowercase();
            let expected = case.expected_action.trim().to_ascii_lowercase();
            PolicyTestOutcome {
                name: case.name.clone(),
                passed: actual == expected,
                expected,
                actual,
            }
        })
        .collect())
}

/// Parse a policy test file accepting either a bare JSON array `[...]` or `{ "cases": [...] }`.
pub fn parse_policy_test_cases(raw: &str) -> Result<Vec<PolicyTestCase>, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid policy test JSON: {e}"))?;
    let cases_val = if val.is_array() {
        val
    } else if let Some(inner) = val.get("cases") {
        inner.clone()
    } else {
        return Err("policy test file must be a JSON array or an object with a \"cases\" array".into());
    };
    let cases: Vec<PolicyTestCase> = serde_json::from_value(cases_val)
        .map_err(|e| format!("invalid policy test case schema: {e}"))?;
    if cases.is_empty() {
        return Err("policy test file contains zero test cases".into());
    }
    for case in &cases {
        let exp = case.expected_action.trim().to_ascii_lowercase();
        if !matches!(exp.as_str(), "allow" | "ask" | "deny") {
            return Err(format!(
                "case \"{}\": invalid expectedAction \"{}\" (expected: allow, ask, deny)",
                case.name, case.expected_action
            ));
        }
    }
    Ok(cases)
}

/// CLI handler for `champ policy test <cases.json> [--headless] [--json]`.
/// Exits `0` if all cases pass, `1` if any case fails, `2` on usage/input errors.
pub fn run_policy_test_cli(
    workspace: &Path,
    file: &str,
    headless: bool,
    json_out: bool,
) -> (i32, String, String) {
    let path = Path::new(file);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    };
    let raw = match fs::read_to_string(&resolved) {
        Ok(s) => s,
        Err(e) => {
            return (
                2,
                String::new(),
                format!("Failed to read policy test file {}: {e}\n", resolved.display()),
            );
        }
    };
    let cases = match parse_policy_test_cases(&raw) {
        Ok(c) => c,
        Err(e) => return (2, String::new(), format!("{e}\n")),
    };
    let outcomes = match run_policy_test_cases(workspace, &cases, headless) {
        Ok(o) => o,
        Err(e) => return (1, String::new(), format!("Policy test evaluation failed: {e}\n")),
    };
    let total = outcomes.len();
    let passed = outcomes.iter().filter(|o| o.passed).count();
    let failed = total - passed;
    let code = if failed == 0 { 0 } else { 1 };
    if json_out {
        let payload = serde_json::json!({
            "total": total,
            "passed": passed,
            "failed": failed,
            "outcomes": outcomes,
        });
        let text = serde_json::to_string_pretty(&payload).unwrap_or_default() + "\n";
        return (code, text, String::new());
    }
    let mut out = String::new();
    for o in &outcomes {
        let mark = if o.passed { "PASS" } else { "FAIL" };
        out.push_str(&format!(
            "[{mark}] {} (expected={}, actual={})\n",
            o.name, o.expected, o.actual
        ));
    }
    out.push_str(&format!("Policy tests: {passed}/{total} passed\n"));
    (code, out, String::new())
}

/// CLI handler for `champ audit status|export [file]|verify <file>` and `champ policy test <cases.json>`.
pub fn run_audit_cli(workspace: &Path, argv: &[String]) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("status");
    match sub {
        "status" => match verify_hash_chain(workspace) {
            Ok(count) => (
                0,
                format!("Audit hash chain: {VERIFIED_CHAIN_STATUS} ({count} verified entries)\n"),
                String::new(),
            ),
            Err(reason) => (
                3,
                String::new(),
                format!("Audit hash chain invalid: {reason}\n"),
            ),
        },
        "export" => match export_audit_bundle(workspace) {
            Ok(bundle) => {
                let json = serde_json::to_string_pretty(&bundle).unwrap_or_default() + "\n";
                if let Some(out_file) = argv.get(2) {
                    match fs::write(out_file, &json) {
                        Ok(()) => (
                            0,
                            format!(
                                "Exported verified audit bundle ({} entries) to {out_file}\n",
                                bundle.verified_entries
                            ),
                            String::new(),
                        ),
                        Err(e) => (
                            1,
                            String::new(),
                            format!("failed to write {out_file}: {e}\n"),
                        ),
                    }
                } else {
                    (0, json, String::new())
                }
            }
            Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
        },
        "verify" => {
            let Some(path) = argv.get(2) else {
                return (
                    2,
                    String::new(),
                    "usage: champ audit verify <bundle.json>\n".into(),
                );
            };
            let raw = match fs::read_to_string(path) {
                Ok(s) => s,
                Err(e) => return (1, String::new(), format!("failed to read {path}: {e}\n")),
            };
            let bundle: AuditBundle = match serde_json::from_str(&raw) {
                Ok(b) => b,
                Err(e) => return (2, String::new(), format!("invalid bundle JSON: {e}\n")),
            };
            match verify_audit_bundle(&bundle) {
                Ok(()) => (
                    0,
                    format!(
                        "Audit bundle verified OK (entries={}, sha256={})\n",
                        bundle.verified_entries, bundle.bundle_sha256
                    ),
                    String::new(),
                ),
                Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
            }
        }
        other => (
            2,
            String::new(),
            format!("unknown audit subcommand: {other} (expected status|export|verify)\n"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TemporaryHome {
        path: std::path::PathBuf,
        original_home: Option<std::ffi::OsString>,
    }

    impl TemporaryHome {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "champ-audit-test-home-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            let original_home = std::env::var_os("HOME");
            std::env::set_var("HOME", &path);
            Self {
                path,
                original_home,
            }
        }
    }

    impl Drop for TemporaryHome {
        fn drop(&mut self) {
            if let Some(home) = self.original_home.take() {
                std::env::set_var("HOME", home);
            } else {
                std::env::remove_var("HOME");
            }
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn audit_bundle_verifies_valid_chain_and_detects_single_byte_tampering() {
        let ws = std::env::temp_dir().join(format!("champ-audit-bundle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        crate::audit_log::record_tool(&ws, "read_file", "allow", "ok", Some("src/lib.rs"));
        crate::audit_log::record_tool(&ws, "run_command", "deny", "blocked", Some("rm -rf /"));

        let mut bundle = export_audit_bundle(&ws).unwrap();
        assert_eq!(bundle.verified_entries, 2);
        verify_audit_bundle(&bundle).unwrap();

        // Single-byte tamper in payload must fail offline verification.
        bundle.raw_jsonl.push(' ');
        let err = verify_audit_bundle(&bundle).unwrap_err();
        assert!(err.to_string().contains("tampered"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn audit_bundle_exports_recorded_events_from_sshfs_redirected_state() {
        let _env_lock = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = TemporaryHome::new();
        let mount_id = format!(
            "audit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let ws = home.path.join(".champ").join("mounts").join(&mount_id);
        fs::create_dir_all(&ws).unwrap();

        let expected_state = home
            .path
            .join(".champ")
            .join("remote-state")
            .join(&mount_id);
        let effective_state = crate::remote_ssh::effective_local_state_dir(&ws);
        assert_eq!(effective_state, expected_state);

        crate::audit_log::record_tool(&ws, "read_file", "allow", "ok", Some("src/lib.rs"));
        let mounted_audit_path = ws.join(".champ").join("audit.jsonl");
        let redirected_audit_path = effective_state.join(".champ").join("audit.jsonl");
        assert!(!mounted_audit_path.exists());
        assert!(redirected_audit_path.is_file());
        let recorded_chain = fs::read_to_string(&redirected_audit_path).unwrap();

        let bundle = export_audit_bundle(&ws).unwrap();
        assert_eq!(bundle.verified_entries, 1);
        assert_eq!(bundle.raw_jsonl, recorded_chain);
        verify_audit_bundle(&bundle).unwrap();
    }

    #[test]
    fn audit_bundle_rejects_recomputed_digest_for_embedded_chain_changes_and_count_mismatch() {
        let ws = std::env::temp_dir().join(format!(
            "champ-audit-bundle-chain-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&ws).unwrap();
        crate::audit_log::record_tool(&ws, "read_file", "allow", "ok", Some("src/lib.rs"));
        crate::audit_log::record_tool(&ws, "write_file", "allow", "ok", Some("out.rs"));
        let original = export_audit_bundle(&ws).unwrap();

        let mut corrupted = original.clone();
        corrupted.raw_jsonl = corrupted.raw_jsonl.replacen("read_file", "delete_file", 1);
        corrupted.bundle_sha256 = compute_bundle_digest(
            corrupted.schema_version,
            &corrupted.chain_status,
            corrupted.verified_entries,
            &corrupted.raw_jsonl,
        );
        assert!(verify_audit_bundle(&corrupted).is_err());

        let mut removed = original.clone();
        let first_line_end = removed.raw_jsonl.find('\n').unwrap() + 1;
        removed.raw_jsonl.drain(..first_line_end);
        removed.bundle_sha256 = compute_bundle_digest(
            removed.schema_version,
            &removed.chain_status,
            removed.verified_entries,
            &removed.raw_jsonl,
        );
        assert!(verify_audit_bundle(&removed).is_err());

        let mut added = original.clone();
        added.raw_jsonl.push_str("{}\n");
        added.bundle_sha256 = compute_bundle_digest(
            added.schema_version,
            &added.chain_status,
            added.verified_entries,
            &added.raw_jsonl,
        );
        assert!(verify_audit_bundle(&added).is_err());

        let mut invalid_line = original.clone();
        invalid_line.raw_jsonl.push_str("{not-json}\n");
        invalid_line.bundle_sha256 = compute_bundle_digest(
            invalid_line.schema_version,
            &invalid_line.chain_status,
            invalid_line.verified_entries,
            &invalid_line.raw_jsonl,
        );
        assert!(verify_audit_bundle(&invalid_line).is_err());

        let mut wrong_count = original.clone();
        wrong_count.verified_entries += 1;
        wrong_count.bundle_sha256 = compute_bundle_digest(
            wrong_count.schema_version,
            &wrong_count.chain_status,
            wrong_count.verified_entries,
            &wrong_count.raw_jsonl,
        );
        assert!(verify_audit_bundle(&wrong_count)
            .unwrap_err()
            .to_string()
            .contains("verifiedEntries mismatch"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn audit_bundle_rejects_verified_empty_bundle() {
        let mut bundle = AuditBundle {
            schema_version: 1,
            chain_status: VERIFIED_CHAIN_STATUS.to_string(),
            verified_entries: 0,
            raw_jsonl: String::new(),
            bundle_sha256: String::new(),
        };
        bundle.bundle_sha256 = compute_bundle_digest(
            bundle.schema_version,
            &bundle.chain_status,
            bundle.verified_entries,
            &bundle.raw_jsonl,
        );

        assert!(verify_audit_bundle(&bundle).is_err());
    }

    #[test]
    fn policy_test_cli_evaluates_approval_defaults_and_json_output() {
        let ws = std::env::temp_dir().join(format!("champ-pol-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let cases_file = ws.join("cases.json");
        fs::write(
            &cases_file,
            r#"{
              "cases": [
                { "name": "read allowed", "tool": "read_file", "args": {"path": "src/lib.rs"}, "expectedAction": "allow" },
                { "name": "write asks interactively", "tool": "write_file", "args": {"path": "src/lib.rs"}, "expectedAction": "ask" }
              ]
            }"#,
        )
        .unwrap();

        let (code, out, err) =
            run_policy_test_cli(&ws, cases_file.to_str().unwrap(), false, true);
        assert_eq!(code, 0, "stderr={err} stdout={out}");
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["passed"], 2);
        assert_eq!(parsed["failed"], 0);

        // In headless mode, unapproved `write_file` escalates from `ask` to `deny`, so expected `ask` fails.
        let (h_code, h_out, _) =
            run_policy_test_cli(&ws, cases_file.to_str().unwrap(), true, false);
        assert_eq!(h_code, 1, "expected failure in headless mode: {h_out}");
        assert!(h_out.contains("[FAIL] write asks interactively"));

        let _ = fs::remove_dir_all(&ws);
    }
}
