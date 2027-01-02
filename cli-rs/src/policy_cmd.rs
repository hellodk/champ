use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionProfile {
    ReadOnly,
    Supervised,
    Autonomous,
}

impl PermissionProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Supervised => "supervised",
            Self::Autonomous => "autonomous",
        }
    }

    pub fn read_only(self) -> bool {
        self == Self::ReadOnly
    }

    pub fn auto_approve(self) -> bool {
        self == Self::Autonomous
    }
}

pub fn resolve_permission_profile(
    flag: Option<&str>,
    config: Option<&str>,
    env: Option<&str>,
    yes: bool,
) -> Result<PermissionProfile, String> {
    match flag.or(config).or(env) {
        Some("read-only") => Ok(PermissionProfile::ReadOnly),
        Some("supervised") => Ok(PermissionProfile::Supervised),
        Some("autonomous") => Ok(PermissionProfile::Autonomous),
        Some(other) => Err(format!(
            "unknown permission profile '{other}' (expected read-only, supervised, or autonomous)"
        )),
        None if yes => Ok(PermissionProfile::Autonomous),
        None => Ok(PermissionProfile::Supervised),
    }
}

pub fn resolve_permission_profile_for_flags(
    flags: &crate::args::Flags,
) -> Result<PermissionProfile, String> {
    let config_profile = configured_permission_profile()?;
    resolve_permission_profile(
        flags.permission_profile.as_deref(),
        config_profile.as_deref(),
        std::env::var("CHAMP_PERMISSION_PROFILE").ok().as_deref(),
        flags.yes,
    )
}

fn configured_permission_profile() -> Result<Option<String>, String> {
    let path = crate::config_cmd::config_path();
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("failed to read config {}: {error}", path.display())),
    };
    let doc: serde_yaml::Value = serde_yaml::from_slice(&bytes)
        .map_err(|error| format!("invalid config {}: {error}", path.display()))?;
    let Some(value) = doc
        .get("agent")
        .and_then(|agent| agent.get("permissionProfile"))
    else {
        return Ok(None);
    };
    let profile = value.as_str().ok_or_else(|| {
        format!(
            "config agent.permissionProfile must be a string (config: {})",
            path.display()
        )
    })?;
    Ok(Some(profile.to_string()))
}

pub fn permission_profile_lock_reason(
    flags: &crate::args::Flags,
    profile: PermissionProfile,
) -> Option<String> {
    let explicit_policy = flags.permission_profile.is_some()
        || configured_permission_profile().ok().flatten().is_some()
        || std::env::var_os("CHAMP_PERMISSION_PROFILE").is_some();
    if explicit_policy {
        Some(format!("startup policy: {}", profile.as_str()))
    } else if flags.yes {
        Some("--yes".into())
    } else {
        None
    }
}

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
    pub warnings: Vec<String>,
}

fn is_kind(v: &str) -> bool {
    matches!(
        v,
        "tool" | "shell" | "path" | "mcp" | "subagent" | "network" | "plugin"
    )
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
    for (idx, item) in raw.into_iter().enumerate() {
        let Some(obj) = item.as_object() else {
            out.invalid += 1;
            out.warnings
                .push(format!("{scope} policy: rule #{idx} is not an object"));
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
            out.warnings.push(format!(
                "{scope} policy: skipped invalid rule #{idx} (scope={rule_scope:?}, kind={kind:?}, target={target:?}, decision={decision:?})"
            ));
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
            let msg = format!("{scope} policy: cannot read {}: {e}", path.display());
            crate::diag_log::log_warn("policy", &msg);
            if strict {
                return Err(msg);
            }
            return Ok(PolicyLoad {
                rules: Vec::new(),
                invalid: 0,
                warnings: vec![msg],
            });
        }
    };
    if strict {
        let res = parse_rules(&text, scope, true);
        if let Err(ref e) = res {
            crate::diag_log::log_warn("policy", e);
        }
        res
    } else {
        match parse_rules(&text, scope, false) {
            Ok(v) => {
                for w in &v.warnings {
                    crate::diag_log::log_warn("policy", w);
                }
                Ok(v)
            }
            Err(e) => {
                let msg = format!("{e} ({})", path.display());
                crate::diag_log::log_warn("policy", &msg);
                Ok(PolicyLoad {
                    rules: Vec::new(),
                    invalid: 1,
                    warnings: vec![msg],
                })
            }
        }
    }
}

fn home_dir() -> PathBuf {
    crate::config_cmd::champ_home()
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
    let trusted = crate::security::is_workspace_trusted_with_home(cwd, Some(&home));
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

#[derive(Debug, Clone, Default)]
pub struct PolicyLayers {
    pub managed: Vec<PolicyRule>,
    pub user: Vec<PolicyRule>,
    pub project: Vec<PolicyRule>,
    pub session: Vec<PolicyRule>,
    pub invalid: usize,
    pub warnings: Vec<String>,
}

impl PolicyLayers {
    pub fn with_session_rules(&self, extra: &[PolicyRule]) -> Self {
        let mut cloned = self.clone();
        for rule in extra {
            let mut r = rule.clone();
            r.scope = "session".into();
            cloned.session.push(r);
        }
        cloned
    }
}

pub fn allow_tool_for_session_rule(tool: &str) -> PolicyRule {
    PolicyRule {
        scope: "session".into(),
        kind: "tool".into(),
        target: tool.to_string(),
        decision: "ALLOW".into(),
        reason: Some("session always-allow".into()),
    }
}

/// Builds a prefix-scoped session `shell` ALLOW rule (e.g. `cargo test *`) for simple commands.
/// Returns `None` if the command contains chaining, redirection, or substitution operators.
pub fn allow_shell_prefix_for_session_rule(command: &str) -> Option<PolicyRule> {
    let trimmed = command.trim();
    if trimmed.is_empty()
        || trimmed.contains(';')
        || trimmed.contains('|')
        || trimmed.contains('&')
        || trimmed.contains('`')
        || trimmed.contains("$(")
        || trimmed.contains('>')
        || trimmed.contains('<')
        || trimmed.contains('\n')
    {
        return None;
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    if parts.is_empty() {
        return None;
    }
    let prefix = if parts.len() >= 2 {
        format!("{} {} *", parts[0], parts[1])
    } else {
        format!("{} *", parts[0])
    };
    Some(PolicyRule {
        scope: "session".into(),
        kind: "shell".into(),
        target: prefix,
        decision: "ALLOW".into(),
        reason: Some("session prefix-scoped shell allow".into()),
    })
}

fn extract_host(url_or_host: &str) -> &str {
    let after_scheme = url_or_host
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url_or_host);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    host_port.split(':').next().unwrap_or(host_port)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyEvaluation {
    pub decision: String,
    pub source: String,
    pub reason: String,
}

pub fn load_policy_layers_struct(
    cwd: &Path,
    home_override: Option<&Path>,
) -> Result<PolicyLayers, String> {
    let managed_path = std::env::var_os("CHAMP_MANAGED_POLICY")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let home = home_override
        .map(|p| p.to_path_buf())
        .unwrap_or_else(home_dir);
    let user_path = home.join(".champ").join("policy.json");
    let project_path = cwd.join(".champ").join("policy.json");

    let mut layers = PolicyLayers::default();
    if let Some(p) = managed_path {
        let loaded = load_file(&p, "managed", true)?;
        layers.invalid += loaded.invalid;
        layers.warnings.extend(loaded.warnings);
        layers.managed = loaded.rules;
    }
    let user = load_file(&user_path, "user", true)?;
    layers.invalid += user.invalid;
    layers.warnings.extend(user.warnings);
    layers.user = user.rules;

    let project = load_file(&project_path, "project", false)?;
    layers.invalid += project.invalid;
    layers.warnings.extend(project.warnings);
    let trusted = crate::security::is_workspace_trusted_with_home(cwd, Some(&home));
    for r in project.rules {
        if trusted || r.decision != "ALLOW" {
            layers.project.push(r);
        }
    }
    Ok(layers)
}

pub fn pattern_matches(pattern: &str, value: &str) -> bool {
    if pattern == value {
        return true;
    }
    // `secrets_dir/` is a directory prefix: it must cover the directory itself
    // and every nested path, including when grep_search uses ripgrep and only
    // sees file paths such as `secrets_dir/nested.key`.
    if let Some(dir) = pattern.strip_suffix('/') {
        if !dir.is_empty()
            && !dir.contains('*')
            && !dir.contains('?')
            && (value == dir || value.starts_with(&format!("{dir}/")))
        {
            return true;
        }
    }
    if !pattern.contains('*') && !pattern.contains('?') {
        return false;
    }
    let re = glob_to_regex(pattern);
    regex::Regex::new(&re)
        .map(|r| r.is_match(value))
        .unwrap_or(false)
}

/// Match shell policy rules, allowing prefix patterns like `"cargo test *"` to also match
/// the exact argument-less command `"cargo test"` (while never matching `"cargo test2"`).
pub fn shell_pattern_matches(pattern: &str, command: &str) -> bool {
    let trimmed = command.trim();
    if pattern_matches(pattern, trimmed) {
        return true;
    }
    if let Some(exact_prefix) = pattern.strip_suffix(" *") {
        if trimmed == exact_prefix {
            return true;
        }
    }
    false
}

fn glob_to_regex(pattern: &str) -> String {
    let mut source = String::from("^");
    for ch in pattern.chars() {
        match ch {
            '*' => source.push_str("[\\s\\S]*"),
            '?' => source.push_str("[\\s\\S]"),
            c => source.push_str(&regex::escape(&c.to_string())),
        }
    }
    source.push('$');
    source
}

pub fn evaluate_one(
    layers: &PolicyLayers,
    kind: &str,
    id: &str,
    requires_approval: bool,
    headless: bool,
) -> PolicyEvaluation {
    let scoped: [(&str, &[PolicyRule]); 4] = [
        ("managed", &layers.managed),
        ("user", &layers.user),
        ("project", &layers.project),
        ("session", &layers.session),
    ];
    for (scope, rules) in scoped {
        for rule in rules {
            let matched = if kind == "network" {
                pattern_matches(&rule.target, id) || pattern_matches(&rule.target, extract_host(id))
            } else if kind == "shell" {
                shell_pattern_matches(&rule.target, id)
            } else {
                pattern_matches(&rule.target, id)
            };
            if rule.kind != kind || !matched {
                continue;
            }
            // A session ALLOW rule resolves non-managed ASK prompts, never overriding DENY.
            if (scope == "user" || scope == "project")
                && rule.decision == "ASK"
                && layers.session.iter().any(|sr| {
                    sr.kind == kind
                        && sr.decision == "ALLOW"
                        && (if kind == "shell" {
                            shell_pattern_matches(&sr.target, id)
                        } else {
                            pattern_matches(&sr.target, id)
                                || (kind == "network"
                                    && pattern_matches(&sr.target, extract_host(id)))
                        })
                })
            {
                return PolicyEvaluation {
                    decision: "ALLOW".into(),
                    source: "session".into(),
                    reason: format!("session override: {kind} {id}"),
                };
            }
            if headless && rule.decision == "ASK" {
                return PolicyEvaluation {
                    decision: "DENY".into(),
                    source: scope.to_string(),
                    reason: rule
                        .reason
                        .clone()
                        .map(|r| format!("headless mode cannot ask: {r}"))
                        .unwrap_or_else(|| "headless mode cannot request approval".into()),
                };
            }
            return PolicyEvaluation {
                decision: rule.decision.clone(),
                source: scope.to_string(),
                reason: rule
                    .reason
                    .clone()
                    .unwrap_or_else(|| format!("{scope} policy: {kind} {id}")),
            };
        }
    }
    if kind == "tool" && requires_approval {
        if headless {
            return PolicyEvaluation {
                decision: "DENY".into(),
                source: "default".into(),
                reason: "headless mode cannot request approval for this tool".into(),
            };
        }
        return PolicyEvaluation {
            decision: "ASK".into(),
            source: "default".into(),
            reason: "tool requires approval".into(),
        };
    }
    PolicyEvaluation {
        decision: "ALLOW".into(),
        source: "default".into(),
        reason: "no matching policy rule".into(),
    }
}

fn worst_evaluation(evaluations: &[PolicyEvaluation]) -> PolicyEvaluation {
    if let Some(deny) = evaluations.iter().find(|e| e.decision == "DENY") {
        return deny.clone();
    }
    if let Some(ask) = evaluations.iter().find(|e| e.decision == "ASK") {
        return ask.clone();
    }
    evaluations.first().cloned().unwrap_or(PolicyEvaluation {
        decision: "ALLOW".into(),
        source: "default".into(),
        reason: "no matching policy rule".into(),
    })
}

fn lexical_normalize_path(raw: &str) -> String {
    let mut stack: Vec<String> = Vec::new();
    let is_abs = Path::new(raw).is_absolute();
    for comp in Path::new(raw).components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !stack.is_empty() && stack.last().map(|s| s.as_str()) != Some("..") {
                    stack.pop();
                } else if !is_abs {
                    stack.push("..".into());
                }
            }
            std::path::Component::Normal(s) => stack.push(s.to_string_lossy().into_owned()),
            _ => {}
        }
    }
    if stack.is_empty() {
        ".".into()
    } else if is_abs {
        format!("/{}", stack.join("/"))
    } else {
        stack.join("/")
    }
}

fn normalize_policy_path(cwd: Option<&Path>, raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(ws) = cwd {
        let ws_canon = ws.canonicalize().unwrap_or_else(|_| ws.to_path_buf());
        if let Ok(resolved) = crate::agent::tools::resolve_in_workspace_for_write(ws, trimmed) {
            if let Ok(rel) = resolved.strip_prefix(&ws_canon) {
                let s = rel.to_string_lossy().replace('\\', "/");
                if !s.is_empty() {
                    return s;
                }
            }
        }
        // Fallback to canonical read resolution so `sub/../.env` and workspace symlinks
        // still match `path` DENY/ASK rules for the underlying canonical workspace file.
        if let Ok(resolved) = crate::agent::tools::resolve_in_workspace(ws, trimmed) {
            if let Ok(rel) = resolved.strip_prefix(&ws_canon) {
                let s = rel.to_string_lossy().replace('\\', "/");
                if !s.is_empty() {
                    return s;
                }
            }
        }
    }
    lexical_normalize_path(trimmed)
}

pub fn evaluate_tool_call(
    layers: &PolicyLayers,
    tool_name: &str,
    args: &serde_json::Value,
    requires_approval: bool,
    headless: bool,
) -> PolicyEvaluation {
    evaluate_tool_call_in_workspace(layers, None, tool_name, args, requires_approval, headless)
}

pub fn evaluate_tool_call_in_workspace(
    layers: &PolicyLayers,
    cwd: Option<&Path>,
    tool_name: &str,
    args: &serde_json::Value,
    requires_approval: bool,
    headless: bool,
) -> PolicyEvaluation {
    let mut evals = vec![evaluate_one(
        layers,
        "tool",
        tool_name,
        requires_approval,
        headless,
    )];
    if tool_name.starts_with("mcp_") {
        evals.push(evaluate_one(layers, "mcp", tool_name, false, headless));
    }
    if tool_name == "run_terminal_cmd" {
        if let Some(cmd) = args.get("command").and_then(|v| v.as_str()) {
            let shell_eval = evaluate_one(layers, "shell", cmd, false, headless);
            if shell_eval.decision == "ALLOW"
                && shell_eval.source != "default"
                && evals[0].decision == "ASK"
                && evals[0].source == "default"
            {
                evals[0] = shell_eval.clone();
            }
            evals.push(shell_eval);
        }
    }
    if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
        if !path.is_empty() {
            let norm = normalize_policy_path(cwd, path);
            evals.push(evaluate_one(layers, "path", &norm, false, headless));
            if norm != path {
                evals.push(evaluate_one(layers, "path", path, false, headless));
            }
        }
    }
    worst_evaluation(&evals)
}

pub fn evaluate_effective_tool_policy(
    layers: &PolicyLayers,
    cwd: Option<&Path>,
    tool_name: &str,
    args: &serde_json::Value,
    requires_approval: bool,
    headless: bool,
    auto_approve: bool,
) -> PolicyEvaluation {
    // Only treat headless as blocking ASK when auto_approve is false; `--yes` / autonomous
    // may satisfy ASK rules while never overriding explicit DENY rules.
    let effective_headless = headless && !auto_approve;
    let eval = evaluate_tool_call_in_workspace(
        layers,
        cwd,
        tool_name,
        args,
        requires_approval,
        effective_headless,
    );
    if eval.decision == "ASK" && auto_approve {
        PolicyEvaluation {
            decision: "ALLOW".into(),
            source: eval.source,
            reason: format!("auto-approved ({})", eval.reason),
        }
    } else {
        eval
    }
}

/// Evaluate `path` policy for a candidate entry during `file_search`, `grep_search`, or `list_directory`.
/// Returns `false` for `DENY` (always) and for `ASK` when not auto-approved.
pub fn is_path_readable_under_policy(
    layers: &PolicyLayers,
    cwd: &Path,
    rel_path: &str,
    headless: bool,
    auto_approve: bool,
) -> bool {
    let effective_headless = headless && !auto_approve;
    let norm = normalize_policy_path(Some(cwd), rel_path);
    let mut evals = vec![evaluate_one(
        layers,
        "path",
        &norm,
        false,
        effective_headless,
    )];
    if norm != rel_path {
        evals.push(evaluate_one(
            layers,
            "path",
            rel_path,
            false,
            effective_headless,
        ));
    }
    let eval = worst_evaluation(&evals);
    match eval.decision.as_str() {
        "ALLOW" => true,
        "ASK" => auto_approve,
        _ => false,
    }
}

pub fn tool_requires_approval(name: &str) -> bool {
    if name.starts_with("mcp_") || name == "delegate_task" {
        return true;
    }
    if matches!(name, "todo_write" | "ask_user")
        || crate::lsp_manager::LspManager::is_lsp_tool(name)
        || crate::agent::tools::is_read_only_tool(name)
    {
        return false;
    }
    true
}

/// Returns true only when an ASK decision can safely be cached per-tool for the session
/// (never for managed rules or targeted shell/path/mcp rules).
pub fn is_session_cacheable_ask(
    layers: &PolicyLayers,
    cwd: Option<&Path>,
    tool_name: &str,
    args: &serde_json::Value,
    eval: &PolicyEvaluation,
) -> bool {
    if eval.source == "managed" {
        return false;
    }
    if tool_name.starts_with("mcp_") {
        let mcp_eval = evaluate_one(layers, "mcp", tool_name, false, false);
        if mcp_eval.decision != "ALLOW" {
            return false;
        }
    }
    if tool_name == "run_terminal_cmd" {
        if let Some(cmd) = args.get("command").and_then(|v| v.as_str()) {
            let sh_eval = evaluate_one(layers, "shell", cmd, false, false);
            if sh_eval.decision != "ALLOW" {
                return false;
            }
        }
    }
    if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
        if !path.is_empty() {
            let norm = normalize_policy_path(cwd, path);
            if evaluate_one(layers, "path", &norm, false, false).decision != "ALLOW"
                || (norm != path
                    && evaluate_one(layers, "path", path, false, false).decision != "ALLOW")
            {
                return false;
            }
        }
    }
    true
}

pub fn enforce_tool_policy(
    cwd: &Path,
    tool_name: &str,
    args: &serde_json::Value,
    headless: bool,
    auto_approve: bool,
    mut approve: Option<
        &mut (dyn FnMut(&crate::agent::tool_preview::ApprovalRequest) -> bool + Send),
    >,
) -> Result<PolicyEvaluation, String> {
    let layers = load_policy_layers_struct(cwd, None)?;
    let requires = tool_requires_approval(tool_name);
    let evaluation = evaluate_effective_tool_policy(
        &layers,
        Some(cwd),
        tool_name,
        args,
        requires,
        headless,
        auto_approve,
    );
    match evaluation.decision.as_str() {
        "ALLOW" => Ok(evaluation),
        "DENY" => Err(format!(
            "policy {}: {}",
            evaluation.source, evaluation.reason
        )),
        "ASK" if auto_approve => Ok(PolicyEvaluation {
            decision: "ALLOW".into(),
            source: evaluation.source,
            reason: "auto-approved (--yes)".into(),
        }),
        "ASK" => {
            if headless {
                return Err("policy: headless mode cannot request approval".into());
            }
            let preview = crate::agent::tool_preview::build_tool_preview(cwd, tool_name, args);
            let cacheable =
                is_session_cacheable_ask(&layers, Some(cwd), tool_name, args, &evaluation);
            let req = crate::agent::tool_preview::ApprovalRequest::new(
                tool_name,
                args,
                &evaluation.reason,
                preview,
            )
            .with_session_cache(cacheable);
            let approved = if let Some(cb) = approve.as_mut() {
                cb(&req)
            } else {
                eprint!("champ policy: approve tool `{tool_name}`? [y/N] ");
                let mut line = String::new();
                std::io::stdin()
                    .read_line(&mut line)
                    .map_err(|e| e.to_string())?;
                line.trim().eq_ignore_ascii_case("y")
            };
            if approved {
                Ok(PolicyEvaluation {
                    decision: "ALLOW".into(),
                    source: evaluation.source,
                    reason: "approved interactively".into(),
                })
            } else {
                Err("policy: approval denied".into())
            }
        }
        other => Err(format!("unknown policy decision: {other}")),
    }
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

    #[test]
    fn permission_profile_resolution_uses_explicit_precedence_over_yes() {
        let cases = [
            (Some("read-only"), Some("autonomous"), None, true, Some(PermissionProfile::ReadOnly)),
            (None, Some("supervised"), Some("autonomous"), true, Some(PermissionProfile::Supervised)),
            (None, None, Some("read-only"), true, Some(PermissionProfile::ReadOnly)),
            (None, None, None, true, Some(PermissionProfile::Autonomous)),
            (None, None, None, false, Some(PermissionProfile::Supervised)),
            (Some("invalid"), None, None, false, None),
        ];
        for (flag, config, env, yes, expected) in cases {
            let actual = resolve_permission_profile(flag, config, env, yes).ok();
            assert_eq!(actual, expected, "flag={flag:?}, config={config:?}, env={env:?}, yes={yes}");
            if let Some(profile) = actual {
                assert_eq!(profile.auto_approve(), profile == PermissionProfile::Autonomous);
            }
        }
    }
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
        // #494: project policy preserves invalid rule counts and surfaces them instead of dropping them silently.
        let (code, _out, err) = run_policy_with_home(&ws, true, Some(home.as_path()));
        assert_eq!(code, 1, "expected invalid rule failure, err={err}");
        assert!(err.contains("invalid rules: 1"), "err={err}");
        assert!(err.contains("1 rule(s) rejected"), "err={err}");
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn evaluate_denies_tool_rule() {
        let layers = PolicyLayers {
            managed: vec![PolicyRule {
                scope: "managed".into(),
                kind: "tool".into(),
                target: "run_terminal_cmd".into(),
                decision: "DENY".into(),
                reason: Some("blocked".into()),
            }],
            ..Default::default()
        };
        let ev = evaluate_tool_call(
            &layers,
            "run_terminal_cmd",
            &serde_json::json!({ "command": "ls" }),
            true,
            true,
        );
        assert_eq!(ev.decision, "DENY");
    }

    #[test]
    fn pattern_glob_matches() {
        assert!(pattern_matches("read_*", "read_file"));
        assert!(!pattern_matches("read_*", "write_file"));
        assert!(pattern_matches("secrets_dir/", "secrets_dir"));
        assert!(pattern_matches("secrets_dir/", "secrets_dir/"));
        assert!(pattern_matches("secrets_dir/", "secrets_dir/nested.key"));
        assert!(!pattern_matches("secrets_dir/", "secrets_dir_other/nested.key"));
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

    #[test]
    fn with_session_rules_is_immutable_and_respects_managed_deny() {
        let base = PolicyLayers {
            managed: vec![PolicyRule {
                scope: "managed".into(),
                kind: "tool".into(),
                target: "delete_file".into(),
                decision: "DENY".into(),
                reason: Some("forbidden".into()),
            }],
            project: vec![PolicyRule {
                scope: "project".into(),
                kind: "tool".into(),
                target: "write_file".into(),
                decision: "ASK".into(),
                reason: None,
            }],
            ..Default::default()
        };
        let merged = base.with_session_rules(&[
            allow_tool_for_session_rule("write_file"),
            allow_tool_for_session_rule("delete_file"),
        ]);
        assert!(base.session.is_empty());
        assert_eq!(merged.session.len(), 2);

        let ev_write =
            evaluate_tool_call(&merged, "write_file", &serde_json::json!({}), true, false);
        assert_eq!(ev_write.decision, "ALLOW");
        assert_eq!(ev_write.source, "session");

        let ev_del =
            evaluate_tool_call(&merged, "delete_file", &serde_json::json!({}), true, false);
        assert_eq!(ev_del.decision, "DENY");
        assert_eq!(ev_del.source, "managed");
    }

    #[test]
    fn trust_store_controls_project_allow_rules_consistently() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = tmp("trust-store");
        let home = ws.join("home");
        fs::create_dir_all(home.join(".champ")).unwrap();
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(
            ws.join(".champ/policy.json"),
            r#"[{"kind":"tool","target":"run_terminal_cmd","decision":"ALLOW"}]"#,
        )
        .unwrap();

        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        let untrusted = load_policy_layers_struct(&ws, Some(&home)).unwrap();
        assert!(untrusted.project.is_empty());

        let prev_home = std::env::var("CHAMP_HOME").ok();
        std::env::set_var("CHAMP_HOME", &home);
        crate::security::trust_workspace(&ws).unwrap();
        let trusted = load_policy_layers_struct(&ws, Some(&home)).unwrap();
        if let Some(p) = prev_home {
            std::env::set_var("CHAMP_HOME", p);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        assert_eq!(trusted.project.len(), 1);
        assert_eq!(trusted.project[0].decision, "ALLOW");
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn lenient_project_policy_preserves_invalid_count_and_warnings() {
        let ws = tmp("lenient-warn");
        let home = ws.join("home");
        fs::create_dir_all(home.join(".champ")).unwrap();
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(
            ws.join(".champ/policy.json"),
            r#"[{"kind":"tool","target":"read_file","decision":"ALLOW"},{"kind":"bogus","target":"x","decision":"DENY"}]"#,
        )
        .unwrap();
        let layers = load_policy_layers_struct(&ws, Some(&home)).unwrap();
        assert_eq!(layers.invalid, 1);
        assert_eq!(layers.warnings.len(), 1);
        assert!(layers.warnings[0].contains("bogus"));

        fs::write(ws.join(".champ/policy.json"), "{ not valid json").unwrap();
        let bad = load_policy_layers_struct(&ws, Some(&home)).unwrap();
        assert_eq!(bad.invalid, 1);
        assert_eq!(bad.warnings.len(), 1);
        assert!(bad.warnings[0].contains("invalid JSON"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn user_policy_malformed_json_fails_closed() {
        let ws = tmp("user-strict");
        let home = ws.join("home");
        fs::create_dir_all(home.join(".champ")).unwrap();
        fs::write(home.join(".champ/policy.json"), "{broken").unwrap();
        let res = load_policy_layers_struct(&ws, Some(&home));
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("invalid JSON"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn network_plugin_prefix_shell_and_edit_only_rules() {
        let layers = PolicyLayers {
            user: vec![
                PolicyRule {
                    scope: "user".into(),
                    kind: "network".into(),
                    target: "*.example.com".into(),
                    decision: "DENY".into(),
                    reason: Some("blocked domain".into()),
                },
                PolicyRule {
                    scope: "user".into(),
                    kind: "plugin".into(),
                    target: "docs:*".into(),
                    decision: "ALLOW".into(),
                    reason: None,
                },
            ],
            project: vec![PolicyRule {
                scope: "project".into(),
                kind: "shell".into(),
                target: "cargo test *".into(),
                decision: "ASK".into(),
                reason: None,
            }],
            ..Default::default()
        };

        let net = evaluate_one(
            &layers,
            "network",
            "https://api.example.com/v1/items",
            false,
            false,
        );
        assert_eq!(net.decision, "DENY");
        assert_eq!(net.source, "user");

        let plugin = evaluate_one(&layers, "plugin", "docs:search", false, false);
        assert_eq!(plugin.decision, "ALLOW");

        let prefix = allow_shell_prefix_for_session_rule("cargo test --lib").unwrap();
        assert_eq!(prefix.target, "cargo test *");
        assert!(allow_shell_prefix_for_session_rule("cargo test && rm -rf /").is_none());

        let with_prefix = layers.with_session_rules(&[prefix]);
        let shell_ev = evaluate_one(&with_prefix, "shell", "cargo test --all", false, false);
        assert_eq!(shell_ev.decision, "ALLOW");
        assert_eq!(shell_ev.source, "session");

    }
}
