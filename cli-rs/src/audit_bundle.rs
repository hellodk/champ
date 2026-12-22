//! Enterprise verifiable audit bundles and policy-as-code test runner.
//!
//! Exports `.champ/audit.jsonl` alongside its SHA-256 hash-chain verification status
//! and an outer integrity digest so compliance teams can verify tamper-evidence offline.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::audit_log::{hash_chain_status, verify_hash_chain};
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

fn compute_bundle_digest(schema_version: u32, chain_status: &str, verified_entries: usize, raw_jsonl: &str) -> String {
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
    let audit_path = workspace.join(".champ").join("audit.jsonl");
    let raw_jsonl = if audit_path.exists() {
        fs::read_to_string(&audit_path)
            .map_err(|e| ChampError::io(format!("read {}", audit_path.display()), e))?
    } else {
        String::new()
    };

    let verified_entries = verify_hash_chain(workspace)
        .map_err(|reason| ChampError::policy_denied(Some("audit-chain".into()), reason))?;
    let chain_status = hash_chain_status(workspace).to_string();
    let schema_version = 1;
    let bundle_sha256 = compute_bundle_digest(schema_version, &chain_status, verified_entries, &raw_jsonl);

    Ok(AuditBundle {
        schema_version,
        chain_status,
        verified_entries,
        raw_jsonl,
        bundle_sha256,
    })
}

/// Verify an exported `AuditBundle` offline; detects any single-byte tampering.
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
    Ok(())
}

/// Single policy-as-code test case evaluated against workspace policy rules.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyTestCase {
    pub name: String,
    pub tool: String,
    pub args: serde_json::Value,
    pub expected_action: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
            let eval = crate::policy_cmd::evaluate_tool_call_in_workspace(
                &layers,
                Some(workspace),
                &case.tool,
                &case.args,
                false,
                headless,
            );
            let actual = format!("{:?}", eval.decision).to_ascii_lowercase();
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

/// CLI handler for `champ audit status|export [file]|verify <file>` and `champ policy test <cases.json>`.
pub fn run_audit_cli(workspace: &Path, argv: &[String]) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("status");
    match sub {
        "status" => match verify_hash_chain(workspace) {
            Ok(count) => (
                0,
                format!(
                    "Audit hash chain: {} ({count} verified entries)\n",
                    hash_chain_status(workspace)
                ),
                String::new(),
            ),
            Err(reason) => (3, String::new(), format!("Audit hash chain invalid: {reason}\n")),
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
                        Err(e) => (1, String::new(), format!("failed to write {out_file}: {e}\n")),
                    }
                } else {
                    (0, json, String::new())
                }
            }
            Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
        },
        "verify" => {
            let Some(path) = argv.get(2) else {
                return (2, String::new(), "usage: champ audit verify <bundle.json>\n".into());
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
}
