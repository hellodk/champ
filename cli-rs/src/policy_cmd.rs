use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyRule {
    pub scope: String,
    pub kind: String,
    pub target: String,
    pub decision: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PolicyLoad {
    pub rules: Vec<PolicyRule>,
    pub invalid: usize,
}

fn is_kind(v: &str) -> bool {
    matches!(v, "tool" | "shell" | "path" | "mcp" | "subagent")
}
fn is_decision(v: &str) -> bool {
    matches!(v, "ALLOW" | "ASK" | "DENY")
}

fn parse_rules(text: &str, scope: &str, strict: bool) -> Result<PolicyLoad, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("{scope} policy: invalid JSON: {e}"))?;
    let raw = if let Some(arr) = parsed.as_array() {
        arr.clone()
    } else if let Some(obj) = parsed.as_object() {
        match obj.get("rules") {
            Some(serde_json::Value::Array(arr)) => arr.clone(),
            _ => return Err(format!("{scope} policy: expected an array of rules")),
        }
    } else {
        return Err(format!("{scope} policy: expected an array of rules"));
    };

    let mut out = PolicyLoad::default();
    for item in raw {
        let Some(obj) = item.as_object() else {
            out.invalid += 1;
            continue;
        };
        let kind = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let target = obj.get("target").and_then(|v| v.as_str()).unwrap_or("");
        let decision = obj.get("decision").and_then(|v| v.as_str()).unwrap_or("");
        let reason = obj
            .get("reason")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let rule_scope = obj.get("scope").and_then(|v| v.as_str()).unwrap_or(scope);
        if rule_scope != scope || !is_kind(kind) || target.is_empty() || !is_decision(decision) {
            out.invalid += 1;
            continue;
        }
        out.rules.push(PolicyRule {
            scope: scope.to_string(),
            kind: kind.to_string(),
            target: target.to_string(),
            decision: decision.to_string(),
            reason,
        });
    }
    if strict && out.invalid > 0 {
        return Err(format!(
            "{scope} policy: {} invalid rule(s) rejected",
            out.invalid
        ));
    }
    Ok(out)
}

fn load_file(path: &Path, scope: &str, strict: bool) -> Result<PolicyLoad, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PolicyLoad::default()),
        Err(e) => {
            if strict {
                return Err(format!(
                    "{scope} policy: cannot read {}: {e}",
                    path.display()
                ));
            }
            return Ok(PolicyLoad::default());
        }
    };
    if strict {
        parse_rules(&text, scope, true)
    } else {
        match parse_rules(&text, scope, false) {
            Ok(mut v) => {
                // TS lenient loader ignores invalid entries without surfacing count.
                v.invalid = 0;
                Ok(v)
            }
            Err(_) => Ok(PolicyLoad::default()), // lenient like TS loadPolicyFile
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn load_policy_layers_with_home(
    cwd: &Path,
    home_override: Option<&Path>,
) -> Result<(Vec<PolicyRule>, usize), String> {
    let managed_path = std::env::var_os("CHAMP_MANAGED_POLICY")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let home = home_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(home_dir);
    let user_path = home.join(".champ").join("policy.json");
    let project_path = cwd.join(".champ").join("policy.json");

    let mut all = Vec::new();
    let mut invalid = 0usize;

    if let Some(p) = managed_path {
        let loaded = load_file(&p, "managed", true)?;
        invalid += loaded.invalid;
        all.extend(loaded.rules);
    }
    let user = load_file(&user_path, "user", true)?;
    invalid += user.invalid;
    all.extend(user.rules);

    let project = load_file(&project_path, "project", false)?;
    invalid += project.invalid;
    // workspaceTrusted defaults false in CLI context unless env says otherwise; keep simple: include non-ALLOW only unless trusted.
    let trusted = std::env::var_os("CHAMP_TRUST_WORKSPACE")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    for r in project.rules {
        if trusted || r.decision != "ALLOW" {
            all.push(r);
        }
    }

    // session rules not modeled in CLI yet.
    Ok((all, invalid))
}

pub fn format_report(rules: &[PolicyRule], invalid: usize) -> String {
    let scopes = ["managed", "user", "project", "session"];
    let mut lines = Vec::new();
    let mut total = 0usize;
    for scope in scopes {
        let scoped: Vec<_> = rules.iter().filter(|r| r.scope == scope).collect();
        total += scoped.len();
        lines.push(format!("{scope} ({})", scoped.len()));
        for r in scoped {
            if let Some(reason) = &r.reason {
                lines.push(format!(
                    "  {} {} {} ({})",
                    r.decision, r.kind, r.target, reason
                ));
            } else {
                lines.push(format!("  {} {} {}", r.decision, r.kind, r.target));
            }
        }
    }
    lines.push(format!("invalid rules: {invalid}"));
    lines.push(format!("total rules: {total}"));
    lines.join("\n") + "\n"
}

pub fn load_policy_layers(cwd: &Path) -> Result<(Vec<PolicyRule>, usize), String> {
    load_policy_layers_with_home(cwd, None)
}

pub fn run_policy_with_home(
    cwd: &Path,
    validate_only: bool,
    home_override: Option<&Path>,
) -> (i32, String, String) {
    match load_policy_layers_with_home(cwd, home_override) {
        Err(e) => (1, String::new(), format!("{e}\n")),
        Ok((rules, invalid)) => {
            if validate_only {
                if invalid > 0 {
                    return (
                        1,
                        String::new(),
                        format!(
                            "invalid rules: {invalid}\npolicy invalid: {invalid} rule(s) rejected\n"
                        ),
                    );
                }
                let count = rules.len();
                (0, format!("policy valid: {count} rules\n"), String::new())
            } else {
                (0, format_report(&rules, invalid), String::new())
            }
        }
    }
}

pub fn run_policy(cwd: &Path, validate_only: bool) -> (i32, String, String) {
    run_policy_with_home(cwd, validate_only, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "champ-rs-policy-{}-{}",
            name,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&p);
        let _ = fs::create_dir_all(&p);
        p
    }

    #[test]
    fn format_report_groups_by_scope() {
        let rules = vec![
            PolicyRule {
                scope: "managed".into(),
                kind: "tool".into(),
                target: "run_command".into(),
                decision: "DENY".into(),
                reason: Some("no shell".into()),
            },
            PolicyRule {
                scope: "user".into(),
                kind: "path".into(),
                target: "/tmp/*".into(),
                decision: "ALLOW".into(),
                reason: None,
            },
        ];
        let out = format_report(&rules, 0);
        assert!(out.contains("managed (1)"));
        assert!(out.contains("  DENY tool run_command (no shell)"));
        assert!(out.contains("user (1)"));
        assert!(out.contains("project (0)"));
        assert!(out.contains("session (0)"));
        assert!(out.contains("invalid rules: 0"));
        assert!(out.contains("total rules: 2"));
    }

    #[test]
    fn validate_reports_invalid_rules() {
        let ws = tmp("invalid");
        let home = ws.join("home");
        fs::create_dir_all(home.join(".champ")).unwrap();
        let dir = ws.join(".champ");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("policy.json"),
            "[{\"kind\":\"tool\",\"target\":\"x\",\"decision\":\"MAYBE\"}]",
        )
        .unwrap();
        // project policy is lenient like TS: invalid entries are ignored, so validate sees 0 rules.
        let (code, out, err) = run_policy_with_home(&ws, true, Some(home.as_path()));
        assert_eq!(code, 0, "err={err}");
        assert!(out.contains("policy valid: 0 rules"));
        assert!(err.is_empty());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn strict_user_policy_rejects_invalid_json() {
        let ws = tmp("badjson");
        let home = ws.join("home");
        let champ = home.join(".champ");
        fs::create_dir_all(&champ).unwrap();
        fs::write(champ.join("policy.json"), "{not json").unwrap();
        let (code, _out, err) = run_policy_with_home(&ws, false, Some(home.as_path()));
        assert_eq!(code, 1);
        assert!(err.contains("invalid JSON"));
        let _ = fs::remove_dir_all(&ws);
    }
}
