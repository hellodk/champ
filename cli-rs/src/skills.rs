use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub mode: Option<String>,
    pub source: &'static str,
    pub allowed_tools: Vec<String>,
    pub body: String,
}

impl Skill {
    /// Returns true if this skill declares a read-only mode (`ask` or `plan`).
    pub fn is_read_only_mode(&self) -> bool {
        matches!(self.mode.as_deref(), Some("ask" | "plan"))
    }

    /// Render the skill body substituting any `{{userInput}}` placeholder.
    pub fn render_body(&self, user_input: Option<&str>) -> String {
        let replacement = user_input.map(str::trim).unwrap_or("");
        if self.body.contains("{{userInput}}") {
            self.body
                .replace("{{userInput}}", replacement)
                .trim()
                .to_string()
        } else {
            self.body.clone()
        }
    }
}

const RESERVED: &[&str] = &[
    "help",
    "exit",
    "quit",
    "q",
    "session",
    "sessions",
    "checkpoint",
    "compact",
    "skills",
];

fn builtin_texts() -> Vec<(&'static str, &'static str)> {
    // Keep in sync with TS built-ins (name -> markdown). Inlined to avoid FS dependency.
    let mut skills = vec![
        (
            "explain",
            r#"---
name: explain
description: Explain the current code selection in plain English
mode: ask
allowedTools: [read_file, read_files, grep_search, file_search]
---

Explain the target code clearly and accurately:
1. Read the referenced file(s) and surrounding call sites using `read_file` / `grep_search`.
2. Summarize the high-level purpose, inputs/outputs, invariants, and side effects in plain English.
3. Walk through key control-flow paths and non-obvious edge cases citing exact `file:line` references.
4. Highlight any subtle assumptions, concurrency or error-handling caveats, without modifying files.
"#,
        ),
        (
            "test",
            r#"---
name: test
description: Generate unit tests for the current file
allowedTools: [read_file, read_files, grep_search, file_search, edit_file, write_file, run_terminal_cmd]
---

Write deterministic, behavior-focused unit tests for the target code:
1. Inspect the implementation and existing test conventions (`read_file`, `grep_search`, `file_search`).
2. Cover the happy path, boundary/edge cases (empty, null, max, invalid inputs), and error paths using Arrange / Act / Assert.
3. Add or update tests with `edit_file` or `write_file` without testing private implementation details.
4. Run the targeted test command (`run_terminal_cmd`) to verify all new and existing tests pass.
"#,
        ),
        (
            "refactor",
            r#"---
name: refactor
description: Refactor the selected code (user provides the goal)
allowedTools: [read_file, read_files, grep_search, file_search, edit_file, run_terminal_cmd]
---

Refactor the target code while preserving observable behavior:
1. Read the target module and find all callers/usages via `grep_search`.
2. Keep changes focused on clarity, cohesion, and removing duplication without changing external contracts unless requested.
3. Apply minimal, surgical edits via `edit_file`.
4. Run existing tests/type checks (`run_terminal_cmd`) to verify zero behavioral regressions.
"#,
        ),
        (
            "explore",
            r#"---
name: explore
description: Build a structural map and explain repository architecture
mode: ask
allowedTools: [repo_map, repo_inventory, architecture_overview, read_file, read_files, codebase_search, grep_search, file_search]
---

Explore this repository systematically before answering:
1. Call `repo_map` (and `repo_inventory` if needed) to map directories, modules, entry points, and symbol declarations.
2. Check `architecture_overview` if `docs/ARCHITECTURE.md` exists, and inspect build manifests (`Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`, etc.) via `read_files`.
3. Use `codebase_search` / `grep_search` to trace how the main components connect.
4. Present a concise architecture summary citing exact file paths and symbol names. Clearly separate observed facts from anything uninspected.
"#,
        ),
        (
            "review",
            r#"---
name: review
description: Structured, evidence-backed repository or selection code review
mode: ask
allowedTools: [repo_map, repo_inventory, read_file, read_files, codebase_search, grep_search, file_search]
---

Perform a structured, evidence-backed review:
1. Discovery: run `repo_map` and `repo_inventory` (or inspect the specified target files) to understand module boundaries, entry points, and tests.
2. Investigate: batch-read key source files, error handling, auth/policy boundaries, config, and tests with `read_files` and `codebase_search`.
3. Verify: confirm every finding against actual source lines. Never report speculative or generic advice.
4. Report grouped findings by severity (Critical / High / Medium / Low). For each finding include: exact `file:line`, what the code actually does, why it is a problem, and a concrete fix.
"#,
        ),
        (
            "commit",
            r#"---
name: commit
description: Generate a Conventional Commits message from staged changes
mode: ask
allowedTools: [git_status, git_diff, git_log, run_terminal_cmd]
---

Draft a Conventional Commits message for the current changes:
1. Inspect `git_status` and `git_diff` (and recent style via `git_log`).
2. Summarize the change in imperative mood (`<type>(<scope>): <subject>`, max 72 chars, no trailing period).
3. Add a concise body explaining WHY the change was made, key constraints, and any breaking-change/issue footers.
4. Do not modify files or commit unless explicitly asked.
"#,
        ),
        (
            "doc",
            r#"---
name: doc
description: Generate JSDoc / docstrings for the current symbol
allowedTools: [read_file, grep_search, edit_file]
---

Add accurate, concise documentation comments for the target symbol(s):
1. Read the implementation and callers (`read_file`, `grep_search`) to confirm exact parameters, return types, error conditions, and invariants.
2. Match the language's native doc style (Rustdoc, JSDoc/TSDoc, Python docstrings, Go doc comments).
3. Document non-obvious preconditions, side effects, and failure modes—avoid restating obvious names—and apply via `edit_file`.
"#,
        ),
        (
            "fix",
            r#"---
name: fix
description: Fix the LSP diagnostic at the current cursor position
allowedTools: [read_file, read_files, grep_search, file_search, edit_file, run_terminal_cmd, lsp_diagnostics]
---

Diagnose and fix the reported error or diagnostic:
1. Inspect the diagnostic and read the relevant code and call sites (`read_file`, `grep_search`, `lsp_diagnostics`).
2. Identify the root cause rather than silencing warnings or masking symptoms.
3. Apply the minimal, type-safe fix via `edit_file`.
4. Re-run the relevant check or test command (`run_terminal_cmd`) to verify the issue is resolved cleanly.
"#,
        ),
        (
            "optimize",
            r#"---
name: optimize
description: Suggest performance optimizations for the selection
mode: ask
allowedTools: [read_file, read_files, grep_search, file_search]
---

Analyze the target code for concrete, measurable performance improvements:
1. Inspect the hot path, allocations, I/O, locking, and algorithmic complexity (`read_file`, `grep_search`).
2. Cite exact `file:line` bottlenecks and explain the asymptotic or constant-factor impact.
3. Propose prioritized optimizations with clear trade-offs and how to benchmark before/after, without modifying files.
"#,
        ),
    ];
    skills.extend(crate::enterprise_skills::enterprise_builtin_texts());
    skills
}

#[derive(Debug, Clone, Default)]
pub struct LoadedSkills {
    pub skills: Vec<Skill>,
    pub problems: Vec<String>,
}

fn parse_frontmatter(
    text: &str,
) -> Result<(std::collections::BTreeMap<String, String>, String), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !text.starts_with("---") {
        return Err("Skill file must begin with YAML frontmatter (`---` line)".to_string());
    }
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    if first.trim() != "---" {
        return Err("Skill file must begin with YAML frontmatter (`---` line)".to_string());
    }
    let mut yaml_lines: Vec<String> = Vec::new();
    let mut found_close = false;
    let mut body_lines: Vec<String> = Vec::new();
    let mut in_body = false;
    for line in lines {
        if !in_body {
            if line.trim() == "---" {
                found_close = true;
                in_body = true;
                continue;
            }
            yaml_lines.push(line.to_string());
        } else {
            body_lines.push(line.to_string());
        }
    }
    if !found_close {
        return Err("Unterminated YAML frontmatter (missing closing `---`)".to_string());
    }
    let yaml_text = yaml_lines.join("\n");
    let mut map = std::collections::BTreeMap::new();
    if let Ok(serde_yaml::Value::Mapping(ym)) =
        serde_yaml::from_str::<serde_yaml::Value>(&yaml_text)
    {
        for (k, v) in ym {
            let Some(ks) = k.as_str() else {
                continue;
            };
            let val_str = match v {
                serde_yaml::Value::String(s) => s,
                serde_yaml::Value::Sequence(seq) => seq
                    .into_iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
                    .join(","),
                serde_yaml::Value::Bool(b) => b.to_string(),
                serde_yaml::Value::Number(n) => n.to_string(),
                _ => continue,
            };
            map.insert(ks.to_string(), val_str);
        }
    } else {
        for raw in &yaml_lines {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim().to_string();
                let mut val = v.trim().to_string();
                if ((val.starts_with('"') && val.ends_with('"'))
                    || (val.starts_with('\'') && val.ends_with('\'')))
                    && val.len() >= 2
                {
                    val = val[1..val.len() - 1].to_string();
                }
                map.insert(key, val);
            }
        }
    }
    let mut body = body_lines.join("\n");
    if body.starts_with('\n') {
        body = body[1..].to_string();
    }
    Ok((map, body))
}

fn parse_skill(
    text: &str,
    source: &'static str,
    file_path: Option<&Path>,
) -> Result<Skill, String> {
    let (meta, body) = parse_frontmatter(text)?;
    let name = meta.get("name").map(|s| s.trim()).unwrap_or("");
    if name.is_empty() {
        return Err("Skill frontmatter missing required field: `name`".to_string());
    }
    let description = meta.get("description").map(|s| s.trim()).unwrap_or("");
    if description.is_empty() {
        return Err("Skill frontmatter missing required field: `description`".to_string());
    }
    let mode = meta.get("mode").and_then(|m| {
        let m = m.trim();
        if ["agent", "ask", "manual", "plan", "composer"].contains(&m) {
            Some(m.to_string())
        } else {
            None
        }
    });
    // validate mode if present but invalid
    if let Some(m) = meta.get("mode") {
        let m = m.trim();
        if !["agent", "ask", "manual", "plan", "composer"].contains(&m) {
            return Err(
                "Skill frontmatter `mode` must be one of: agent, ask, manual, plan, composer"
                    .to_string(),
            );
        }
    }
    let allowed_tools = meta
        .get("allowedTools")
        .or_else(|| meta.get("allowed-tools"))
        .map(|raw| {
            raw.trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let _ = file_path;
    Ok(Skill {
        name: name.to_string(),
        description: description.to_string(),
        mode,
        source,
        allowed_tools,
        body: body.trim().to_string(),
    })
}

fn source_rank(source: &str) -> u8 {
    match source {
        "plugin" => 0,
        "user-plugin" => 1,
        "built-in" => 2,
        "user" => 3,
        "workspace" => 4,
        _ => 0,
    }
}

fn register_skill(out: &mut LoadedSkills, skill: Skill, warn_reserved: bool) {
    let bare = skill
        .name
        .strip_prefix('/')
        .unwrap_or(&skill.name)
        .to_string();
    let is_plugin = matches!(skill.source, "plugin" | "user-plugin");
    if warn_reserved && RESERVED.iter().any(|r| r.eq_ignore_ascii_case(&bare)) {
        if is_plugin {
            out.problems.push(format!(
                "skill '{}' from {} cannot shadow the built-in /{} command",
                bare, skill.source, bare
            ));
            return;
        }
        out.problems.push(format!(
            "skill '{}' is shadowed by the built-in /{} command",
            bare, bare
        ));
    }
    if let Some(pos) = out
        .skills
        .iter()
        .position(|s| s.name.eq_ignore_ascii_case(&skill.name))
    {
        let existing_rank = source_rank(out.skills[pos].source);
        let new_rank = source_rank(skill.source);
        if new_rank > existing_rank {
            out.skills[pos] = skill;
        } else if is_plugin && out.skills[pos].source == "built-in" {
            out.problems.push(format!(
                "plugin skill '{}' cannot override built-in skill",
                skill.name
            ));
        }
    } else {
        out.skills.push(skill);
    }
}

fn extract_plugin_skills_dir(manifest_path: &Path) -> Option<PathBuf> {
    let raw = fs::read_to_string(manifest_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let rel = val
        .get("skillsDir")
        .or_else(|| val.get("skills_dir"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let plugin_root = manifest_path.parent()?;
    let root_canon = plugin_root.canonicalize().ok()?;
    let target = plugin_root.join(rel).canonicalize().ok()?;
    if target.is_dir() && target.starts_with(&root_canon) {
        Some(target)
    } else {
        None
    }
}

fn collect_plugin_skill_dirs(plugins_dir: &Path, root_manifest: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(plugins_dir) {
        let mut dirs: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            if let Some(sdir) = extract_plugin_skills_dir(&dir.join("plugin.json")) {
                out.push(sdir);
            }
        }
    }
    if let Some(manifest) = root_manifest {
        if let Some(sdir) = extract_plugin_skills_dir(manifest) {
            out.push(sdir);
        }
    }
    out
}

fn load_dir(dir: &Path, source: &'static str, out: &mut LoadedSkills) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            out.problems.push(format!("{}: {}", dir.display(), err));
            return;
        }
    };
    let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let is_file = entry.file_type().map(|t| t.is_file()).unwrap_or(false);
        if !is_file {
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(err) => {
                out.problems.push(format!("{}: {}", path.display(), err));
                continue;
            }
        };
        let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw).to_string();
        match parse_skill(&text, source, Some(&path)) {
            Ok(skill) => {
                if let Ok((_m, body)) = parse_frontmatter(&text) {
                    if body.trim().is_empty() {
                        out.problems
                            .push(format!("{}: empty skill body", path.display()));
                        continue;
                    }
                }
                register_skill(out, skill, true);
            }
            Err(err) => out.problems.push(format!("{}: {}", path.display(), err)),
        }
    }
}

pub fn load_cli_skills(
    workspace_root: &Path,
    skip_disk: bool,
    home_override: Option<&Path>,
) -> LoadedSkills {
    let mut out = LoadedSkills::default();

    for (name, text) in builtin_texts() {
        match parse_skill(text, "built-in", None) {
            Ok(s) => register_skill(&mut out, s, false),
            Err(err) => out.problems.push(format!("built-in/{name}: {err}")),
        }
    }

    if !skip_disk {
        let ws_dir = workspace_root.join(".champ").join("skills");
        let home = home_override.map(|p| p.to_path_buf()).unwrap_or_else(|| {
            std::env::var_os("CHAMP_HOME")
                .filter(|v| !v.to_string_lossy().trim().is_empty())
                .map(PathBuf::from)
                .or_else(dirs_next_home)
                .unwrap_or_else(|| PathBuf::from("."))
        });
        let user_dir = home.join(".champ").join("skills");
        let user_plugins_dir = home.join(".champ").join("plugins");
        for pdir in collect_plugin_skill_dirs(&user_plugins_dir, None) {
            load_dir(&pdir, "user-plugin", &mut out);
        }
        load_dir(&user_dir, "user", &mut out);
        if crate::security::is_workspace_trusted_with_home(workspace_root, home_override) {
            let ws_plugins_dir = workspace_root.join(".champ").join("plugins");
            let ws_plugins_manifest = workspace_root.join(".champ").join("plugins.json");
            for pdir in collect_plugin_skill_dirs(&ws_plugins_dir, Some(&ws_plugins_manifest)) {
                load_dir(&pdir, "plugin", &mut out);
            }
            load_dir(&ws_dir, "workspace", &mut out);
        }
    }

    out
}

pub fn resolve_skill(workspace_root: &Path, name: &str, skip_disk: bool) -> Option<Skill> {
    let clean = name.trim().trim_start_matches('/');
    load_cli_skills(workspace_root, skip_disk, None)
        .skills
        .into_iter()
        .find(|s| s.name.eq_ignore_ascii_case(clean))
}

/// Format a compact 1-line-per-skill catalog for progressive disclosure in the system prompt.
/// Respects workspace trust (disk workspace skills only loaded if workspace is trusted).
pub fn format_compact_skill_catalog(workspace_root: &Path, skip_disk: bool) -> Option<String> {
    let loaded = load_cli_skills(workspace_root, skip_disk, None);
    if loaded.skills.is_empty() {
        return None;
    }
    let mut sorted = loaded.skills;
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut lines = vec![
        "[Available skills — call `load_skill(name, input?)` on demand when a task matches:]"
            .to_string(),
    ];
    for s in sorted {
        let desc: String = s.description.chars().take(100).collect();
        lines.push(format!("- {}: {}", s.name, desc));
    }
    Some(lines.join("\n"))
}

fn dirs_next_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

pub fn format_skill_list(skills: &[Skill]) -> String {
    if skills.is_empty() {
        return "[champ] no skills registered".to_string();
    }
    let mut sorted = skills.to_vec();
    sorted.sort_by(|a, b| {
        let by_name = a.name.cmp(&b.name);
        if by_name != std::cmp::Ordering::Equal {
            return by_name;
        }
        a.source.cmp(b.source)
    });

    let name_width = sorted.iter().map(|s| s.name.len()).max().unwrap_or(0);
    let mode_width = sorted
        .iter()
        .map(|s| s.mode.as_deref().unwrap_or("agent").len())
        .max()
        .unwrap_or(5);
    let source_width = sorted.iter().map(|s| s.source.len()).max().unwrap_or(0);

    let mut lines = vec!["[champ] skills (workspace > user > built-in)".to_string()];
    for s in &sorted {
        let name = format!("/{}", s.name);
        let name = format!("{name:<width$}", width = name_width + 1);
        let mode = format!(
            "{:<width$}",
            s.mode.as_deref().unwrap_or("agent"),
            width = mode_width
        );
        let source = format!("{:<width$}", s.source, width = source_width);
        lines.push(format!(
            "  {}  {}  {}  {}",
            name, mode, source, s.description
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "champ-rs-skills-{}-{}",
            name,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join(".champ/skills")).unwrap();
        p
    }

    fn write_skill(dir: &Path, filename: &str, content: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(filename), content).unwrap();
    }

    #[test]
    fn lists_builtins_only_when_no_skills() {
        let ws = tmp("noskills");
        let loaded = load_cli_skills(&ws, true, Some(ws.as_path()));
        assert!(loaded.problems.is_empty());
        let names: Vec<String> = loaded.skills.iter().map(|s| s.name.clone()).collect();
        assert!(names.contains(&"explain".to_string()));
        assert!(names.contains(&"review".to_string()));
        assert!(names.contains(&"test".to_string()));
        assert!(names.contains(&"architect".to_string()));
        assert!(names.contains(&"aws".to_string()));
        assert!(names.contains(&"debug-k8s".to_string()));
        assert_eq!(loaded.skills.len(), builtin_texts().len());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn loads_workspace_skill_and_overrides_builtin() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = tmp("ws");
        let dir = ws.join(".champ/skills");
        write_skill(
            &dir,
            "explain.md",
            "---\nname: explain\ndescription: custom explain\nmode: ask\n---\n\nBody\n",
        );
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        let untrusted = load_cli_skills(&ws, false, Some(ws.join("home").as_path()));
        let untrusted_explain = untrusted
            .skills
            .iter()
            .find(|s| s.name == "explain")
            .unwrap();
        assert_eq!(untrusted_explain.source, "built-in");

        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let loaded = load_cli_skills(&ws, false, Some(ws.join("home").as_path()));
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        let explain = loaded.skills.iter().find(|s| s.name == "explain").unwrap();
        assert_eq!(explain.description, "custom explain");
        assert_eq!(explain.source, "workspace");
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn loads_user_skill_from_champ_home() {
        let ws = tmp("user");
        let home = ws.join("home");
        let user_dir = home.join(".champ/skills");
        write_skill(
            &user_dir,
            "myskill.md",
            "---\nname: myskill\ndescription: mine\nmode: agent\n---\n\nBody\n",
        );
        let loaded = load_cli_skills(&ws, false, Some(home.as_path()));
        let s = loaded.skills.iter().find(|s| s.name == "myskill").unwrap();
        assert_eq!(s.source, "user");
        assert_eq!(s.description, "mine");
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn invalid_skill_reports_problem_but_keeps_others() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = tmp("invalid");
        let dir = ws.join(".champ/skills");
        write_skill(&dir, "bad.md", "---\nname: bad\n---\n\nBody\n"); // missing description
        write_skill(
            &dir,
            "good.md",
            "---\nname: good\ndescription: ok\n---\n\nBody\n",
        );
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let loaded = load_cli_skills(&ws, false, Some(ws.join("home").as_path()));
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert!(loaded
            .problems
            .iter()
            .any(|p| p.contains("missing required field: `description`")));
        assert!(loaded.skills.iter().any(|s| s.name == "good"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn reserved_name_shadowing_warning() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = tmp("reserved");
        let dir = ws.join(".champ/skills");
        write_skill(
            &dir,
            "help.md",
            "---\nname: help\ndescription: custom help\n---\n\nBody\n",
        );
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let loaded = load_cli_skills(&ws, false, Some(ws.join("home").as_path()));
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert!(loaded
            .problems
            .iter()
            .any(|p| p.contains("shadowed by the built-in /help command")));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn format_skill_list_matches_ts_shape() {
        let ws = tmp("format");
        let loaded = load_cli_skills(&ws, true, Some(ws.as_path()));
        let out = format_skill_list(&loaded.skills);
        assert!(out.starts_with("[champ] skills (workspace > user > built-in)"));
        assert!(out.contains("/explain"));
        assert!(out.contains("built-in"));
        assert!(out.contains("Explain the current code selection in plain English"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn no_skills_excludes_disk_skills() {
        let ws = tmp("noskillsdisk");
        let dir = ws.join(".champ/skills");
        write_skill(
            &dir,
            "myskill.md",
            "---\nname: myskill\ndescription: mine\n---\n\nBody\n",
        );
        let loaded = load_cli_skills(&ws, true, Some(ws.join("home").as_path()));
        assert!(!loaded.skills.iter().any(|s| s.name == "myskill"));
        assert_eq!(loaded.skills.len(), builtin_texts().len());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn multiline_allowed_tools_frontmatter_is_accepted() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = tmp("multiline");
        let dir = ws.join(".champ/skills");
        write_skill(
            &dir,
            "multi.md",
            "---\nname: multi\ndescription: multiline tools\nallowedTools:\n  - read_file\n  - grep_search\nmode: ask\n---\n\nBody\n",
        );
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let loaded = load_cli_skills(&ws, false, Some(ws.join("home").as_path()));
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        let found = loaded.skills.iter().find(|s| s.name == "multi").unwrap();
        assert_eq!(found.allowed_tools, vec!["read_file", "grep_search"]);
        assert!(!loaded.problems.iter().any(|p| p.contains("multi.md")));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn builtin_explore_and_review_skills_include_repo_intelligence_tools() {
        let loaded = load_cli_skills(Path::new("/tmp"), false, None);
        let explore = loaded
            .skills
            .iter()
            .find(|s| s.name == "explore")
            .expect("explore skill");
        assert!(explore.allowed_tools.contains(&"repo_map".to_string()));
        assert!(explore
            .allowed_tools
            .contains(&"codebase_search".to_string()));
        assert!(explore.body.contains("repo_map"));

        let review = loaded
            .skills
            .iter()
            .find(|s| s.name == "review")
            .expect("review skill");
        assert!(review.allowed_tools.contains(&"repo_map".to_string()));
        assert!(review.allowed_tools.contains(&"read_files".to_string()));
        assert!(review.body.contains("file:line"));
    }

    #[test]
    fn compact_skill_catalog_lists_names_and_descriptions() {
        let catalog =
            format_compact_skill_catalog(Path::new("/tmp"), true).expect("should format catalog");
        assert!(catalog.contains("load_skill"));
        assert!(catalog.contains("- review:"));
        assert!(catalog.contains("- explore:"));
    }

    #[test]
    fn all_builtin_and_enterprise_skill_allowed_tools_exist_in_registry() {
        let loaded = load_cli_skills(Path::new("/tmp"), true, None);
        assert!(loaded.skills.len() >= 44);
        for sk in &loaded.skills {
            assert!(
                sk.body.len() >= 40,
                "built-in skill '{}' has stub body: {:?}",
                sk.name,
                sk.body
            );
            for tool in &sk.allowed_tools {
                let valid = crate::agent::tools::is_builtin_tool(tool)
                    || crate::lsp_manager::LspManager::is_lsp_tool(tool)
                    || tool == "delegate_task";
                assert!(
                    valid,
                    "skill '{}' references unknown tool '{}' in allowedTools",
                    sk.name, tool
                );
            }
        }
    }

    #[test]
    fn skill_render_body_substitutes_user_input_and_detects_read_only_mode() {
        let loaded = load_cli_skills(Path::new("/tmp"), true, None);
        let adr = loaded
            .skills
            .iter()
            .find(|s| s.name == "adr")
            .expect("adr skill");
        let rendered = adr.render_body(Some("Adopt SQLite WAL for session persistence"));
        assert!(!rendered.contains("{{userInput}}"));
        assert!(rendered.contains("Adopt SQLite WAL for session persistence"));
        assert!(!adr.is_read_only_mode());

        let explain = loaded
            .skills
            .iter()
            .find(|s| s.name == "explain")
            .expect("explain");
        assert!(explain.is_read_only_mode());
    }
}
