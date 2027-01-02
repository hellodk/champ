//! Native multi-agent team execution (CLI parity with `src/cli/team-commands.ts`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

static RUN_SEQ: AtomicU64 = AtomicU64::new(0);

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agent::{self, llm, AgentRuntimeContext, TurnHooks};

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILURE: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

#[derive(Debug, Clone, Deserialize)]
pub struct TeamAgentYaml {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default, alias = "systemPrompt", alias = "prompt")]
    pub system_prompt: String,
    #[serde(default, alias = "dependsOn")]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub owns: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default, alias = "readOnly")]
    pub read_only: Option<bool>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default, alias = "maxIterations")]
    pub max_iterations: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TeamYaml {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default, alias = "agents", alias = "members")]
    pub agents: Vec<TeamAgentYaml>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamAgentState {
    pub id: String,
    pub name: String,
    pub status: String,
    pub output: String,
    pub token_count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamRunState {
    pub run_id: String,
    pub team_name: String,
    pub status: String,
    pub start_time: i64,
    pub end_time: Option<i64>,
    pub agents: Vec<TeamAgentState>,
    pub total_tokens: u64,
    pub files_changed: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TeamRunOptions {
    pub apply_worktree_diff: bool,
    pub preserve_worktree: bool,
    pub no_worktree: bool,
    pub force_read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeTeardownResult {
    pub applied_diff: bool,
    pub preserved_path: Option<std::path::PathBuf>,
    pub message: String,
}

fn run_git_sync(cwd: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args).current_dir(cwd);
    crate::security::strip_sensitive_env_std(&mut cmd);
    cmd.output()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))
}

pub fn create_agent_worktree(
    parent_ws: &Path,
    agent_id: &str,
) -> Result<(std::path::PathBuf, String), String> {
    if !crate::session::is_valid_session_id(agent_id) {
        return Err(format!("invalid agent id for worktree: {agent_id}"));
    }
    let worktree_root = parent_ws.join(".champ").join("worktrees");
    fs::create_dir_all(&worktree_root).map_err(|e| e.to_string())?;
    let suffix = crate::security::random_hex(4);
    let wt_path = worktree_root.join(format!("{agent_id}-{suffix}"));
    let branch = format!("champ/team-{agent_id}-{suffix}");
    let out = run_git_sync(
        parent_ws,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            &wt_path.to_string_lossy(),
            "HEAD",
        ],
    )?;
    if !out.status.success() {
        return Err(format!(
            "git worktree add failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok((wt_path, branch))
}

pub fn teardown_agent_worktree(
    parent_ws: &Path,
    worktree_dir: &Path,
    branch: Option<&str>,
    options: TeamRunOptions,
) -> Result<WorktreeTeardownResult, String> {
    teardown_agent_worktree_with_owns(parent_ws, worktree_dir, branch, options, &[])
}

fn cleanup_worktree_if_not_preserved(
    parent_ws: &Path,
    worktree_dir: &Path,
    branch: Option<&str>,
    preserve_worktree: bool,
) {
    if preserve_worktree {
        return;
    }
    let _ = run_git_sync(
        parent_ws,
        &[
            "worktree",
            "remove",
            "--force",
            &worktree_dir.to_string_lossy(),
        ],
    );
    if let Some(br) = branch {
        let _ = run_git_sync(parent_ws, &["branch", "-D", br]);
    }
}

fn check_dirty_parent_before_worktree(
    parent_ws: &Path,
    mutators: &[&TeamAgentYaml],
    owns_map: &HashMap<String, Vec<String>>,
) -> Result<Option<String>, String> {
    let out = run_git_sync(parent_ws, &["status", "--porcelain", "-z", "-uall"])?;
    if !out.status.success() {
        return Err(format!(
            "git status failed before worktree creation: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let mut dirty_paths = Vec::new();
    let mut iter = out.stdout.split(|&b| b == 0);
    while let Some(raw_entry) = iter.next() {
        if raw_entry.len() < 4 {
            continue;
        }
        let x = raw_entry[0] as char;
        let y = raw_entry[1] as char;
        let path = String::from_utf8_lossy(&raw_entry[3..])
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        if !path.is_empty() && path != ".champ" && !path.starts_with(".champ/") {
            dirty_paths.push(path);
        }
        if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            if let Some(orig) = iter.next() {
                let orig_path = String::from_utf8_lossy(orig)
                    .replace('\\', "/")
                    .trim_start_matches("./")
                    .to_string();
                if !orig_path.is_empty()
                    && orig_path != ".champ"
                    && !orig_path.starts_with(".champ/")
                {
                    dirty_paths.push(orig_path);
                }
            }
        }
    }
    if dirty_paths.is_empty() {
        return Ok(None);
    }
    let mut overlapping = Vec::new();
    let mut non_overlapping = Vec::new();
    for dirty in &dirty_paths {
        let overlaps_agent = mutators.iter().any(|agent| {
            let owns = owns_map.get(&agent.id).map(|v| v.as_slice()).unwrap_or(&[]);
            owns.is_empty() || crate::agent::tools::path_matches_owns(dirty, owns)
        });
        if overlaps_agent {
            overlapping.push(dirty.clone());
        } else {
            non_overlapping.push(dirty.clone());
        }
    }
    if !overlapping.is_empty() {
        return Err(format!(
            "refusing to branch worktrees from HEAD with uncommitted changes overlapping owned files: {} (commit, stash, or pass --no-worktree)",
            overlapping.join(", ")
        ));
    }
    Ok(Some(format!(
        "[warn] parent workspace has uncommitted changes outside agent owns: {}",
        non_overlapping.join(", ")
    )))
}

fn teardown_agent_worktree_with_owns(
    parent_ws: &Path,
    worktree_dir: &Path,
    branch: Option<&str>,
    options: TeamRunOptions,
    owns: &[String],
) -> Result<WorktreeTeardownResult, String> {
    let mut applied_diff = false;
    if options.apply_worktree_diff {
        let add_out = run_git_sync(worktree_dir, &["add", "-A", "--", ".", ":!.champ"])?;
        if !add_out.status.success() {
            cleanup_worktree_if_not_preserved(
                parent_ws,
                worktree_dir,
                branch,
                options.preserve_worktree,
            );
            return Err(format!(
                "git add -A failed in worktree {}: {}",
                worktree_dir.display(),
                String::from_utf8_lossy(&add_out.stderr).trim()
            ));
        }
        let names_out = run_git_sync(
            worktree_dir,
            &["diff", "--cached", "--name-only", "-z", "HEAD"],
        )?;
        if !names_out.status.success() {
            cleanup_worktree_if_not_preserved(
                parent_ws,
                worktree_dir,
                branch,
                options.preserve_worktree,
            );
            return Err(format!(
                "git diff --name-only failed in worktree {}: {}",
                worktree_dir.display(),
                String::from_utf8_lossy(&names_out.stderr).trim()
            ));
        }
        let summary_out = run_git_sync(worktree_dir, &["diff", "--cached", "--summary", "HEAD"])?;
        if !summary_out.status.success() {
            cleanup_worktree_if_not_preserved(
                parent_ws,
                worktree_dir,
                branch,
                options.preserve_worktree,
            );
            return Err(format!(
                "git diff --summary failed in worktree {}: {}",
                worktree_dir.display(),
                String::from_utf8_lossy(&summary_out.stderr).trim()
            ));
        }
        let summary_str = String::from_utf8_lossy(&summary_out.stdout);
        if summary_str.contains("mode 120000") {
            cleanup_worktree_if_not_preserved(
                parent_ws,
                worktree_dir,
                branch,
                options.preserve_worktree,
            );
            return Err(format!(
                "refusing symlink changes in worktree {}",
                worktree_dir.display()
            ));
        }
        for raw_changed in names_out.stdout.split(|&b| b == 0) {
            let changed = String::from_utf8_lossy(raw_changed);
            let clean = changed.trim().replace('\\', "/");
            if clean.is_empty() {
                continue;
            }
            if clean == ".git"
                || clean.starts_with(".git/")
                || clean == ".champ"
                || clean.starts_with(".champ/")
            {
                cleanup_worktree_if_not_preserved(
                    parent_ws,
                    worktree_dir,
                    branch,
                    options.preserve_worktree,
                );
                return Err(format!(
                    "refusing protected path edit '{clean}' from worktree {}",
                    worktree_dir.display()
                ));
            }
            if !owns.is_empty() && !crate::agent::tools::path_matches_owns(&clean, owns) {
                cleanup_worktree_if_not_preserved(
                    parent_ws,
                    worktree_dir,
                    branch,
                    options.preserve_worktree,
                );
                return Err(format!(
                    "worktree edited unowned path '{clean}' (allowed: {})",
                    owns.join(", ")
                ));
            }
        }
        let diff_out = run_git_sync(worktree_dir, &["diff", "--cached", "--binary", "HEAD"])?;
        if !diff_out.status.success() {
            return Err(format!(
                "git diff failed in worktree {}: {}",
                worktree_dir.display(),
                String::from_utf8_lossy(&diff_out.stderr).trim()
            ));
        }
        if !diff_out.stdout.is_empty() {
            let patch_path = parent_ws
                .join(".champ")
                .join("worktrees")
                .join(format!("patch-{}.diff", crate::security::random_hex(6)));
            crate::security::write_atomic_secure_bytes_under(
                parent_ws,
                &patch_path,
                &diff_out.stdout,
                true,
            )?;
            let check = run_git_sync(
                parent_ws,
                &["apply", "--check", &patch_path.to_string_lossy()],
            )?;
            if !check.status.success() {
                let stderr = String::from_utf8_lossy(&check.stderr).trim().to_string();
                let _ = fs::remove_file(&patch_path);
                return Err(format!(
                    "conflict applying worktree diff (worktree preserved at {}): {stderr}",
                    worktree_dir.display()
                ));
            }
            let apply = run_git_sync(parent_ws, &["apply", &patch_path.to_string_lossy()])?;
            let _ = fs::remove_file(&patch_path);
            if !apply.status.success() {
                return Err(format!(
                    "git apply failed (worktree preserved at {}): {}",
                    worktree_dir.display(),
                    String::from_utf8_lossy(&apply.stderr).trim()
                ));
            }
            applied_diff = true;
        }
    }

    if options.preserve_worktree {
        return Ok(WorktreeTeardownResult {
            applied_diff,
            preserved_path: Some(worktree_dir.to_path_buf()),
            message: format!(
                "preserved worktree at {}{}",
                worktree_dir.display(),
                if applied_diff { " (diff applied)" } else { "" }
            ),
        });
    }

    cleanup_worktree_if_not_preserved(parent_ws, worktree_dir, branch, false);
    Ok(WorktreeTeardownResult {
        applied_diff,
        preserved_path: None,
        message: if applied_diff {
            "applied worktree diff and removed worktree".into()
        } else {
            "removed temporary worktree".into()
        },
    })
}

#[derive(Debug, Clone)]
pub struct TeamSummary {
    pub name: String,
    pub description: String,
    pub agents: usize,
}

const MUTATING_TOOLS: &[&str] = &[
    "edit_file",
    "apply_hunks",
    "create_file",
    "delete_file",
    "git",
    "generate_doc",
    "generate_diagram",
    "run_terminal_cmd",
    "write_file",
];

fn normalize_team(mut team: TeamYaml, expected_name: Option<&str>) -> Result<TeamYaml, String> {
    if let Some(name) = expected_name {
        if team.name.is_empty() {
            team.name = name.to_string();
        } else if team.name != name {
            return Err(format!(
                "team file name mismatch: expected {name}, got {}",
                team.name
            ));
        }
    }
    let sequential = team
        .mode
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("sequential"));
    let mut seen_ids = HashSet::new();
    let mut prev_id: Option<String> = None;
    for (idx, agent) in team.agents.iter_mut().enumerate() {
        if agent.id.trim().is_empty() {
            let base = if !agent.role.trim().is_empty() {
                agent.role.trim()
            } else if !agent.name.trim().is_empty() {
                agent.name.trim()
            } else {
                "agent"
            };
            let mut slug: String = base
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect();
            if !slug
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            {
                slug = format!("a{slug}");
            }
            agent.id = format!("{slug}-{}", idx + 1);
        }
        if !seen_ids.insert(agent.id.clone()) {
            return Err(format!("duplicate team agent id \"{}\"", agent.id));
        }
        if agent.name.trim().is_empty() {
            agent.name = if !agent.role.trim().is_empty() {
                agent.role.clone()
            } else {
                agent.id.clone()
            };
        }
        if agent.role.trim().is_empty() {
            agent.role = agent.name.clone();
        }
        if sequential && agent.depends_on.is_empty() {
            if let Some(ref pid) = prev_id {
                agent.depends_on.push(pid.clone());
            }
        }
        prev_id = Some(agent.id.clone());
    }
    Ok(team)
}

fn parse_team_file(path: &Path, expected_name: Option<&str>) -> Result<TeamYaml, String> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let is_json = path.extension().and_then(|e| e.to_str()) == Some("json");
    let raw: TeamYaml = if is_json {
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
    } else {
        serde_yaml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
    };
    normalize_team(raw, expected_name)
}

pub fn list_teams(workspace: &Path) -> Result<Vec<TeamSummary>, String> {
    if !crate::security::is_workspace_trusted(workspace) {
        return Ok(Vec::new());
    }
    let dir = workspace.join(".champ").join("teams");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        if !matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("yaml") | Some("yml") | Some("json")
        ) {
            continue;
        }
        let fallback_name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let mut team = parse_team_file(&path, None)?;
        if team.name.is_empty() {
            team.name = fallback_name.to_string();
        }
        out.push(TeamSummary {
            name: team.name,
            description: team.description,
            agents: team.agents.len(),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn load_team(workspace: &Path, name: &str) -> Result<TeamYaml, String> {
    if !crate::security::is_workspace_trusted(workspace) {
        return Err(format!(
            "refusing to load workspace team \"{name}\" in untrusted workspace"
        ));
    }
    if !crate::session::is_valid_session_id(name) {
        return Err(format!("invalid team name \"{name}\""));
    }
    let dir = workspace.join(".champ").join("teams");
    for ext in ["yaml", "yml", "json"] {
        let path = dir.join(format!("{name}.{ext}"));
        if path.is_file() {
            return parse_team_file(&path, Some(name));
        }
    }
    Err(format!("team \"{name}\" not found"))
}

pub fn run_team_history(workspace: &Path) -> Result<String, String> {
    let dir = workspace.join(".champ").join("team-runs");
    if !dir.is_dir() {
        return Ok("No team runs recorded in this workspace\n".into());
    }
    let mut rows = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let record: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let state = record.get("state").cloned().unwrap_or(record);
        rows.push(state);
    }
    if rows.is_empty() {
        return Ok("No team runs recorded in this workspace\n".into());
    }
    rows.sort_by_key(|s| s.get("startTime").and_then(|v| v.as_i64()).unwrap_or(0));
    let mut out = String::new();
    for state in rows {
        let run_id = state.get("runId").and_then(|v| v.as_str()).unwrap_or("?");
        let status = state.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let team = state
            .get("teamName")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let start = state.get("startTime").and_then(|v| v.as_i64()).unwrap_or(0);
        let agents = state
            .get("agents")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let tokens = state
            .get("totalTokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        out.push_str(&format!(
            "{run_id}  {status:<9}  {team}  {}  {agents} agents  {tokens} tokens\n",
            ist(start)
        ));
    }
    Ok(out)
}

pub async fn run_team(
    workspace: &Path,
    team_name: &str,
    task: &str,
    yes: bool,
) -> Result<(i32, String, String), String> {
    run_team_with_options(
        workspace,
        team_name,
        task,
        yes,
        TeamRunOptions::default(),
        None,
    )
    .await
}

pub async fn run_team_with_options(
    workspace: &Path,
    team_name: &str,
    task: &str,
    yes: bool,
    options: TeamRunOptions,
    abort: Option<Arc<AtomicBool>>,
) -> Result<(i32, String, String), String> {
    run_team_internal(workspace, team_name, task, yes, options, abort, None).await
}

/// Resume a previously saved team run, preserving completed agent outputs.
pub async fn resume_team_run(
    workspace: &Path,
    run_id: &str,
    yes: bool,
    options: TeamRunOptions,
    abort: Option<Arc<AtomicBool>>,
) -> Result<(i32, String, String), String> {
    if !crate::session::is_valid_session_id(run_id) {
        return Err(format!("invalid run id: {run_id}"));
    }
    let path = workspace
        .join(".champ")
        .join("team-runs")
        .join(format!("{run_id}.json"));
    if !path.is_file() {
        return Err(format!("no team run \"{run_id}\" found"));
    }
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let record: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let state = record.get("state").unwrap_or(&record);
    let team_name = state
        .get("teamName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("run \"{run_id}\" has no team name"))?;
    let saved_task = state
        .get("task")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("resume team run {run_id}"));
    let mut prior_done: HashMap<String, TeamAgentState> = HashMap::new();
    if let Some(arr) = state.get("agents").and_then(|v| v.as_array()) {
        for item in arr {
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let status = item.get("status").and_then(|v| v.as_str()).unwrap_or("");
            if !id.is_empty() && status == "done" {
                prior_done.insert(
                    id.to_string(),
                    TeamAgentState {
                        id: id.to_string(),
                        name: item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or(id)
                            .into(),
                        status: "done".into(),
                        output: item
                            .get("output")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        token_count: item.get("tokenCount").and_then(|v| v.as_u64()).unwrap_or(0),
                    },
                );
            }
        }
    }
    run_team_internal(
        workspace,
        team_name,
        &saved_task,
        yes,
        options,
        abort,
        Some(prior_done),
    )
    .await
}

async fn run_team_agent_with_tools(
    agent_ws: &Path,
    ep: &llm::LlmEndpoint,
    agent_def: &TeamAgentYaml,
    user_prompt: &str,
    auto_approve: bool,
    force_read_only: bool,
    abort: Option<Arc<AtomicBool>>,
) -> Result<(String, u64), String> {
    if abort.as_ref().is_some_and(|f| f.load(Ordering::SeqCst)) {
        return Err("cancelled".into());
    }
    let agent_ep = if let Some(ref m) = agent_def.model {
        llm::switch_endpoint_model(ep, m)?
    } else {
        ep.clone()
    };
    let read_only = force_read_only
        || agent_def
            .read_only
            .unwrap_or_else(|| !can_mutate(agent_def));
    let role_label = if agent_def.role.is_empty() {
        agent_def.name.as_str()
    } else {
        agent_def.role.as_str()
    };
    let sys_prompt = if agent_def.system_prompt.trim().is_empty() {
        format!(
            "You are team agent '{}' (role: '{}'). Use available tools to complete your assigned task accurately and concisely.",
            agent_def.name, role_label
        )
    } else {
        format!(
            "{}\n\n[Team agent: {} | role: {}]",
            agent_def.system_prompt.trim(),
            agent_def.name,
            role_label
        )
    };
    let mut ctx = AgentRuntimeContext::new(agent_ws, agent_ep, read_only, auto_approve)
        .await
        .with_system_prompt(sys_prompt);
    if !agent_def.tools.is_empty() {
        ctx.allowed_tools = Some(agent_def.tools.clone());
    }
    if !agent_def.owns.is_empty() {
        ctx.allowed_write_paths = Some(agent_def.owns.clone());
    }
    let mut hooks = TurnHooks {
        abort,
        ..TurnHooks::default()
    };
    let mut jsonl = None;
    let max_iter = agent_def.max_iterations.unwrap_or(15).clamp(1, 30);
    let res = agent::run_loop_with_ctx(
        &mut ctx,
        user_prompt,
        None,
        max_iter,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await;
    let tokens = ctx.cumulative_usage.total_tokens;
    ctx.shutdown().await;
    match res {
        Ok((_output, "cancelled")) => Err("cancelled".into()),
        Ok((output, _status)) => Ok((output, tokens)),
        Err(e) if e == "aborted" => Err("cancelled".into()),
        Err(e) => Err(e),
    }
}

async fn run_team_internal(
    workspace: &Path,
    team_name: &str,
    task: &str,
    yes: bool,
    options: TeamRunOptions,
    abort: Option<Arc<AtomicBool>>,
    prior_done: Option<HashMap<String, TeamAgentState>>,
) -> Result<(i32, String, String), String> {
    let team = load_team(workspace, team_name)?;
    if team.agents.is_empty() {
        return Err(format!("team \"{team_name}\" has no agents"));
    }
    let file_ownership = build_file_ownership(&team);
    let groups = compute_execution_groups(&team.agents)?;
    let conflicts = find_ownership_conflicts(&team.agents, &file_ownership, &groups);
    if !conflicts.is_empty() {
        let mut err = String::new();
        for c in &conflicts {
            err.push_str(&format!("champ: {c}\n"));
        }
        err.push_str(
            "champ: refusing to run — declare disjoint `owns` patterns for agents that mutate files\n",
        );
        return Ok((EXIT_USAGE, String::new(), err));
    }

    let run_id = make_run_id();
    let start = now_ms();
    let ep = llm::resolve_endpoint()?;
    let mut memory: HashMap<String, String> = HashMap::new();
    memory.insert("task".into(), task.to_string());
    let mut agent_states: HashMap<String, TeamAgentState> = HashMap::new();
    let prior_map = prior_done.unwrap_or_default();
    let mut total_tokens = 0u64;
    for agent_def in &team.agents {
        if let Some(done_state) = prior_map.get(&agent_def.id) {
            memory.insert(agent_def.id.clone(), done_state.output.clone());
            total_tokens += done_state.token_count;
            agent_states.insert(agent_def.id.clone(), done_state.clone());
        } else {
            agent_states.insert(
                agent_def.id.clone(),
                TeamAgentState {
                    id: agent_def.id.clone(),
                    name: agent_def.name.clone(),
                    status: "pending".into(),
                    output: String::new(),
                    token_count: 0,
                },
            );
        }
    }

    let mut stdout = String::new();
    let mut files_changed = Vec::new();
    let mut failed = false;
    let mut cancelled = false;
    let has_git = workspace.join(".git").exists();

    for group in &groups {
        let pending_group: Vec<&TeamAgentYaml> = group
            .iter()
            .copied()
            .filter(|a| !prior_map.contains_key(&a.id))
            .collect();
        if pending_group.is_empty() {
            continue;
        }
        if abort.as_ref().is_some_and(|f| f.load(Ordering::SeqCst)) {
            cancelled = true;
            for agent_def in &pending_group {
                if let Some(st) = agent_states.get_mut(&agent_def.id) {
                    st.status = "cancelled".into();
                }
                stdout.push_str(&format!("[{}] cancelled\n", agent_def.id));
            }
            continue;
        }
        let runnable: Vec<&TeamAgentYaml> = pending_group
            .iter()
            .copied()
            .filter(|agent_def| {
                let bad_dep = agent_def.depends_on.iter().find(|dep| {
                    !dep.is_empty()
                        && agent_states
                            .get(dep.as_str())
                            .is_some_and(|st| st.status != "done")
                });
                if let Some(dep) = bad_dep {
                    failed = true;
                    if let Some(st) = agent_states.get_mut(&agent_def.id) {
                        st.status = "failed".into();
                        st.output =
                            format!("skipped: upstream dependency '{dep}' did not complete");
                    }
                    stdout.push_str(&format!("[{}] failed (upstream {dep})\n", agent_def.id));
                    false
                } else {
                    true
                }
            })
            .collect();
        if runnable.is_empty() {
            continue;
        }

        let mutators_in_group: Vec<&TeamAgentYaml> = runnable
            .iter()
            .copied()
            .filter(|a| !options.force_read_only && can_mutate(a))
            .collect();
        let isolate_worktrees = has_git
            && !options.no_worktree
            && !mutators_in_group.is_empty()
            && (options.apply_worktree_diff || options.preserve_worktree || runnable.len() > 1);
        let effective_apply_diff = if isolate_worktrees {
            options.apply_worktree_diff || !options.preserve_worktree
        } else {
            false
        };
        let serialize_non_git_mutators =
            !has_git && !options.no_worktree && !mutators_in_group.is_empty() && runnable.len() > 1;

        if isolate_worktrees {
            match check_dirty_parent_before_worktree(workspace, &mutators_in_group, &file_ownership)
            {
                Ok(Some(warn)) => stdout.push_str(&format!("{warn}\n")),
                Ok(None) => {}
                Err(err_msg) => {
                    failed = true;
                    for agent_def in &runnable {
                        if let Some(st) = agent_states.get_mut(&agent_def.id) {
                            st.status = "failed".into();
                            st.output = err_msg.clone();
                        }
                        stdout.push_str(&format!("[{}] failed ({err_msg})\n", agent_def.id));
                    }
                    continue;
                }
            }
        }
        if serialize_non_git_mutators {
            stdout.push_str(
                "[team] non-git workspace: serializing mutating group to avoid concurrent file races\n",
            );
        }

        for agent_def in &runnable {
            if let Some(st) = agent_states.get_mut(&agent_def.id) {
                st.status = "running".into();
            }
            stdout.push_str(&format!("[{}] running\n", agent_def.id));
        }

        let memory_snap = memory.clone();
        let owns_map = &file_ownership;
        let run_one = |agent_def: &TeamAgentYaml| {
            let ep_c = ep.clone();
            let ws_c = workspace.to_path_buf();
            let abort_c = abort.clone();
            let user_prompt = build_agent_prompt(agent_def, task, &memory_snap);
            let agent_owned = agent_def.clone();
            let aid = agent_def.id.clone();
            let can_mutate_agent = !options.force_read_only && can_mutate(agent_def);
            let force_ro = options.force_read_only;
            async move {
                if abort_c.as_ref().is_some_and(|f| f.load(Ordering::SeqCst)) {
                    return (
                        aid,
                        Err("cancelled".to_string()),
                        0u64,
                        None::<(std::path::PathBuf, String)>,
                    );
                }
                let wt = if isolate_worktrees && can_mutate_agent {
                    match create_agent_worktree(&ws_c, &aid) {
                        Ok(created) => Some(created),
                        Err(e) => {
                            return (
                                aid,
                                Err(format!("failed to create isolated worktree: {e}")),
                                0u64,
                                None,
                            );
                        }
                    }
                } else {
                    None
                };
                let exec_ws = wt
                    .as_ref()
                    .map(|(p, _)| p.as_path())
                    .unwrap_or(ws_c.as_path());
                match run_team_agent_with_tools(
                    exec_ws,
                    &ep_c,
                    &agent_owned,
                    &user_prompt,
                    yes,
                    force_ro,
                    abort_c,
                )
                .await
                {
                    Ok((content, usage)) => (aid, Ok(content), usage, wt),
                    Err(e) => (aid, Err(e), 0u64, wt),
                }
            }
        };

        let group_results = if serialize_non_git_mutators {
            let mut seq_results = Vec::with_capacity(runnable.len());
            for agent_def in &runnable {
                seq_results.push(run_one(agent_def).await);
            }
            seq_results
        } else {
            futures_util::future::join_all(runnable.iter().map(|a| run_one(a))).await
        };

        for (aid, outcome, usage, wt) in group_results {
            let mut teardown_err: Option<String> = None;
            if let Some((wt_dir, br)) = wt {
                let mut td_opts = options;
                td_opts.apply_worktree_diff = effective_apply_diff;
                if outcome.is_err() {
                    // Never apply partial edits from failed or cancelled agents.
                    td_opts.apply_worktree_diff = false;
                }
                let owns = owns_map.get(&aid).map(|v| v.as_slice()).unwrap_or(&[]);
                match teardown_agent_worktree_with_owns(
                    workspace,
                    &wt_dir,
                    Some(&br),
                    td_opts,
                    owns,
                ) {
                    Ok(td) => {
                        if td.applied_diff {
                            files_changed.push(format!("applied:{aid}"));
                        }
                        if let Some(p) = td.preserved_path {
                            files_changed.push(p.display().to_string());
                        }
                    }
                    Err(e) => {
                        failed = true;
                        stdout.push_str(&format!("[{aid}] worktree teardown error: {e}\n"));
                        teardown_err = Some(e);
                    }
                }
            }
            match outcome {
                Ok(_content) if teardown_err.is_some() => {
                    failed = true;
                    let err_msg = teardown_err.unwrap_or_default();
                    if let Some(st) = agent_states.get_mut(&aid) {
                        st.status = "failed".into();
                        st.output = err_msg;
                        st.token_count = usage;
                    }
                    stdout.push_str(&format!("[{aid}] failed (worktree teardown)\n"));
                }
                Ok(content) => {
                    total_tokens += usage;
                    memory.insert(aid.clone(), content.clone());
                    if let Some(st) = agent_states.get_mut(&aid) {
                        st.status = "done".into();
                        st.output = content;
                        st.token_count = usage;
                    }
                    stdout.push_str(&format!("[{aid}] done\n"));
                }
                Err(e) if e == "cancelled" => {
                    cancelled = true;
                    if let Some(st) = agent_states.get_mut(&aid) {
                        st.status = "cancelled".into();
                    }
                    stdout.push_str(&format!("[{aid}] cancelled\n"));
                }
                Err(e) => {
                    failed = true;
                    if let Some(st) = agent_states.get_mut(&aid) {
                        st.status = "failed".into();
                        st.output = e;
                    }
                    stdout.push_str(&format!("[{aid}] failed\n"));
                }
            }
        }
    }

    let end = now_ms();
    let status = if cancelled {
        "cancelled"
    } else if failed {
        "failed"
    } else {
        "completed"
    };
    let agents: Vec<TeamAgentState> = team
        .agents
        .iter()
        .filter_map(|a| agent_states.get(&a.id).cloned())
        .collect();
    let state = TeamRunState {
        run_id: run_id.clone(),
        team_name: team.name.clone(),
        status: status.into(),
        start_time: start,
        end_time: Some(end),
        agents,
        total_tokens,
        files_changed,
    };
    save_run_with_task(workspace, &state, task)?;

    stdout.push_str(&format!("\nTeam run {run_id}: {status}\n"));
    for agent_st in &state.agents {
        stdout.push_str(&format!(
            "  {:<8} {} ({}) {} tokens\n",
            agent_st.status, agent_st.name, agent_st.id, agent_st.token_count
        ));
    }
    stdout.push_str(&format!("Started {} · Ended {}\n", ist(start), ist(end)));
    stdout.push_str(&format!(
        "Total {} tokens · {} files changed\n",
        state.total_tokens,
        state.files_changed.len()
    ));

    let code = if status == "completed" {
        EXIT_OK
    } else {
        EXIT_FAILURE
    };
    Ok((code, stdout, String::new()))
}

fn build_file_ownership(team: &TeamYaml) -> HashMap<String, Vec<String>> {
    let mut map = HashMap::new();
    for agent in &team.agents {
        map.insert(agent.id.clone(), agent.owns.clone());
    }
    map
}

fn can_mutate(agent: &TeamAgentYaml) -> bool {
    if agent.read_only == Some(true) {
        return false;
    }
    if agent.tools.is_empty() {
        return agent.read_only == Some(false) || !agent.owns.is_empty();
    }
    agent.tools.iter().any(|t| {
        let name = t.as_str();
        !matches!(name, "todo_write" | "ask_user")
            && (MUTATING_TOOLS.contains(&name) || !crate::agent::tools::is_read_only_tool(name))
    })
}

fn normalize_pattern(pattern: &str) -> String {
    let mut value = pattern
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    while value.ends_with('/') {
        value.pop();
    }
    value
}

fn static_prefix(pattern: &str) -> String {
    let mut parts = Vec::new();
    let normalized = normalize_pattern(pattern);
    for segment in normalized.split('/') {
        if segment.contains(['*', '?', '[']) {
            break;
        }
        parts.push(segment);
    }
    parts.join("/")
}

fn overlaps(left: &str, right: &str) -> bool {
    let a = normalize_pattern(left);
    let b = normalize_pattern(right);
    if a == b {
        return true;
    }
    let pa = static_prefix(&a);
    let pb = static_prefix(&b);
    if pa.is_empty() || pb.is_empty() {
        return true;
    }
    format!("{pa}/").starts_with(&format!("{pb}/"))
        || format!("{pb}/").starts_with(&format!("{pa}/"))
}

pub fn find_ownership_conflicts(
    agents: &[TeamAgentYaml],
    ownership: &HashMap<String, Vec<String>>,
    groups: &[Vec<&TeamAgentYaml>],
) -> Vec<String> {
    let mut issues = Vec::new();
    for agent in agents {
        if !can_mutate(agent) {
            continue;
        }
        let patterns = ownership.get(&agent.id).cloned().unwrap_or_default();
        if patterns.is_empty() {
            issues.push(format!(
                "agent \"{}\" can mutate files but declares no owns patterns",
                agent.id
            ));
            continue;
        }
        for pattern in &patterns {
            if normalize_pattern(pattern).is_empty() {
                issues.push(format!(
                    "agent \"{}\" has an empty ownership pattern",
                    agent.id
                ));
            }
            if pattern.contains("..") {
                issues.push(format!(
                    "agent \"{}\" ownership pattern \"{pattern}\" must be workspace-relative",
                    agent.id
                ));
            }
        }
    }
    for group in groups {
        let mutators: Vec<_> = group.iter().filter(|a| can_mutate(a)).collect();
        for i in 0..mutators.len() {
            for j in (i + 1)..mutators.len() {
                let left = ownership.get(&mutators[i].id).cloned().unwrap_or_default();
                let right = ownership.get(&mutators[j].id).cloned().unwrap_or_default();
                if left.is_empty() || right.is_empty() {
                    issues.push(format!(
                        "agents \"{}\" and \"{}\" own overlapping paths",
                        mutators[i].id, mutators[j].id
                    ));
                    continue;
                }
                for l in &left {
                    for r in &right {
                        if overlaps(l, r) {
                            issues.push(format!(
                                "agents \"{}\" and \"{}\" own overlapping paths",
                                mutators[i].id, mutators[j].id
                            ));
                        }
                    }
                }
            }
        }
    }
    issues
}

fn compute_execution_groups(agents: &[TeamAgentYaml]) -> Result<Vec<Vec<&TeamAgentYaml>>, String> {
    let known: HashSet<&str> = agents.iter().map(|a| a.id.as_str()).collect();
    for agent in agents {
        for dep in &agent.depends_on {
            if !dep.is_empty() && !known.contains(dep.as_str()) {
                return Err(format!(
                    "agent \"{}\" depends on unknown agent \"{}\"",
                    agent.id, dep
                ));
            }
        }
    }
    let mut remaining: HashSet<&str> = known;
    let mut done: HashSet<&str> = HashSet::new();
    let mut groups = Vec::new();
    while !remaining.is_empty() {
        let mut group = Vec::new();
        for agent in agents {
            if !remaining.contains(agent.id.as_str()) {
                continue;
            }
            if agent
                .depends_on
                .iter()
                .all(|dep| dep.is_empty() || done.contains(dep.as_str()))
            {
                group.push(agent);
            }
        }
        if group.is_empty() {
            return Err("team dependency cycle detected".to_string());
        }
        for agent in &group {
            remaining.remove(agent.id.as_str());
            done.insert(agent.id.as_str());
        }
        groups.push(group);
    }
    Ok(groups)
}

fn build_agent_prompt(
    agent: &TeamAgentYaml,
    task: &str,
    memory: &HashMap<String, String>,
) -> String {
    let mut lines = vec![format!("Team task: {task}")];
    if !agent.depends_on.is_empty() {
        // Deterministic, dependency-ordered handoff strictly following `depends_on` edges.
        for dep in &agent.depends_on {
            if dep == "task" || dep == &agent.id {
                continue;
            }
            if let Some(value) = memory.get(dep) {
                lines.push(format!("Output from {dep}:\n{value}"));
            }
        }
    } else {
        // Deterministic alphabetical order when no explicit `depends_on` is declared.
        let mut keys: Vec<&String> = memory
            .keys()
            .filter(|k| k.as_str() != "task" && k.as_str() != agent.id.as_str())
            .collect();
        keys.sort();
        for key in keys {
            if let Some(value) = memory.get(key) {
                lines.push(format!("Output from {key}:\n{value}"));
            }
        }
    }
    lines.join("\n\n")
}

fn save_run_with_task(workspace: &Path, state: &TeamRunState, task: &str) -> Result<(), String> {
    let dir = workspace.join(".champ").join("team-runs");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let record = json!({
        "state": {
            "runId": state.run_id,
            "teamName": state.team_name,
            "task": task,
            "status": state.status,
            "startTime": state.start_time,
            "endTime": state.end_time,
            "agents": state.agents.iter().map(|a| json!({
                "id": a.id,
                "name": a.name,
                "status": a.status,
                "output": a.output,
                "tokenCount": a.token_count,
            })).collect::<Vec<_>>(),
            "totalTokens": state.total_tokens,
            "filesChanged": state.files_changed,
        },
        "savedAt": now_ms(),
    });
    let path = dir.join(format!("{}.json", state.run_id));
    let text = serde_json::to_string_pretty(&record).unwrap_or_default();
    crate::security::write_atomic_secure(&path, text.as_bytes(), true)
}

fn make_run_id() -> String {
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(
        "team-{:x}-{:x}-{seq}",
        now_ms(),
        std::process::id() as u64 ^ now_ms() as u64
    )
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn ist(ms: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if ms <= 0 {
        return "unknown".into();
    }
    let secs = ms / 1000;
    let ist_secs = secs + 5 * 3600 + 30 * 60;
    let days = ist_secs / 86_400;
    let rem = ist_secs % 86_400;
    let (year, month, day) = crate::agent::jsonl::civil_from_days(days);
    let mon = MONTHS
        .get((month - 1).clamp(0, 11) as usize)
        .copied()
        .unwrap_or("Jan");
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    format!("{day:02} {mon} {year:04}, {hour:02}:{min:02}:{sec:02} IST")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_overlap_detected() {
        let agents = vec![TeamAgentYaml {
            id: "a".into(),
            name: "A".into(),
            role: "r".into(),
            system_prompt: "s".into(),
            depends_on: vec![],
            owns: vec!["src/**".into()],
            tools: vec!["edit_file".into()],
            read_only: None,
            model: None,
            max_iterations: None,
        }];
        let ownership = HashMap::from([("a".into(), vec!["src/**".into()])]);
        let groups = vec![agents.iter().collect()];
        let issues = find_ownership_conflicts(&agents, &ownership, &groups);
        assert!(issues.is_empty());
    }

    #[test]
    fn compute_execution_groups_rejects_cycles_and_unknown_deps() {
        let base = TeamAgentYaml {
            id: "a".into(),
            name: "A".into(),
            role: "dev".into(),
            system_prompt: "".into(),
            depends_on: vec!["missing".into()],
            owns: vec![],
            tools: vec![],
            read_only: None,
            model: None,
            max_iterations: None,
        };
        assert!(compute_execution_groups(std::slice::from_ref(&base)).is_err());

        let mut a = base.clone();
        a.depends_on = vec!["b".into()];
        let mut b = base;
        b.id = "b".into();
        b.depends_on = vec!["a".into()];
        assert!(compute_execution_groups(&[a, b]).is_err());

        let rendered = ist(1_766_145_600_000); // 2025-12-19T12:00:00Z -> 17:30:00 IST
        assert!(rendered.ends_with("IST"));
        assert!(!rendered.contains("1970"));
    }

    #[test]
    fn isolated_worktree_preserve_apply_and_conflict_safety() {
        let repo = std::env::temp_dir().join(format!("champ-wt-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&repo);
        fs::create_dir_all(&repo).unwrap();
        assert!(run_git_sync(&repo, &["init"]).unwrap().status.success());
        let _ = run_git_sync(&repo, &["config", "user.email", "t@example.com"]);
        let _ = run_git_sync(&repo, &["config", "user.name", "Test"]);
        fs::write(repo.join("f.txt"), "base\n").unwrap();
        assert!(run_git_sync(&repo, &["add", "."]).unwrap().status.success());
        assert!(run_git_sync(&repo, &["commit", "-m", "init"])
            .unwrap()
            .status
            .success());

        // 1. preserveWorktree keeps directory intact
        let (wt1, br1) = create_agent_worktree(&repo, "agent-a").unwrap();
        fs::write(wt1.join("f.txt"), "from-agent-a\n").unwrap();
        let res1 = teardown_agent_worktree(
            &repo,
            &wt1,
            Some(&br1),
            TeamRunOptions {
                apply_worktree_diff: false,
                preserve_worktree: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res1.preserved_path, Some(wt1.clone()));
        assert!(wt1.exists());

        // 2. Conflict preserves worktree instead of losing edits even with preserve_worktree: false
        fs::write(repo.join("f.txt"), "parent-conflict\n").unwrap();
        let err = teardown_agent_worktree(
            &repo,
            &wt1,
            Some(&br1),
            TeamRunOptions {
                apply_worktree_diff: true,
                preserve_worktree: false,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("conflict"));
        assert!(wt1.exists());

        // 3. Clean apply applies diff to parent and removes worktree
        fs::write(repo.join("f.txt"), "base\n").unwrap();
        let res2 = teardown_agent_worktree(
            &repo,
            &wt1,
            Some(&br1),
            TeamRunOptions {
                apply_worktree_diff: true,
                preserve_worktree: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(res2.applied_diff);
        assert!(res2.preserved_path.is_none());
        assert_eq!(
            fs::read_to_string(repo.join("f.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "from-agent-a\n"
        );
        let _ = fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn run_team_handles_partial_failure_and_cancellation() {
        use bytes::Bytes;
        use http_body_util::{BodyExt, Full};
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper::{Request, Response, StatusCode};
        use hyper_util::rt::TokioIo;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                tokio::spawn(async move {
                    let svc = service_fn(|req: Request<hyper::body::Incoming>| async move {
                        let bytes = req.collect().await.unwrap().to_bytes();
                        let s = String::from_utf8_lossy(&bytes);
                        if s.contains("fail-sys") {
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::BAD_REQUEST)
                                    .body(Full::new(Bytes::from("boom")))
                                    .unwrap(),
                            )
                        } else {
                            let body = json!({
                                "choices": [{ "message": { "role": "assistant", "content": "ok-agent" } }],
                                "usage": { "total_tokens": 12 }
                            })
                            .to_string();
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header("Content-Type", "application/json")
                                    .body(Full::new(Bytes::from(body)))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let ws = std::env::temp_dir().join(format!("champ-team-fail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ/teams")).unwrap();
        fs::write(
            ws.join(".champ/teams/pair.yaml"),
            "name: pair\ndescription: test\nagents:\n  - id: a1\n    name: OK\n    role: dev\n    systemPrompt: ok-sys\n  - id: a2\n    name: FAIL\n    role: rev\n    systemPrompt: fail-sys\n",
        )
        .unwrap();

        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_base = std::env::var("CHAMP_BASE_URL").ok();
        let prev_model = std::env::var("CHAMP_MODEL").ok();
        let prev_home = std::env::var("CHAMP_HOME").ok();
        let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
        let home = ws.join(".champ-home");
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("CHAMP_HOME", &home);
        std::env::set_var("CHAMP_BASE_URL", format!("http://{addr}"));
        std::env::set_var("CHAMP_MODEL", "team-test-model");
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

        // 1. Partial failure: a1 done, a2 failed -> EXIT_FAILURE with run persisted
        let (code, out, _) = run_team(&ws, "pair", "do work", true).await.unwrap();
        assert_eq!(code, EXIT_FAILURE);
        assert!(out.contains("[a1] done"));
        assert!(out.contains("[a2] failed"));

        // 2. Cancellation via abort flag
        let abort = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (code2, out2, _) = run_team_with_options(
            &ws,
            "pair",
            "do work",
            true,
            TeamRunOptions::default(),
            Some(abort),
        )
        .await
        .unwrap();
        assert_eq!(code2, EXIT_FAILURE);
        assert!(out2.contains("cancelled"));

        if let Some(v) = prev_base {
            std::env::set_var("CHAMP_BASE_URL", v);
        } else {
            std::env::remove_var("CHAMP_BASE_URL");
        }
        if let Some(v) = prev_model {
            std::env::set_var("CHAMP_MODEL", v);
        } else {
            std::env::remove_var("CHAMP_MODEL");
        }
        if let Some(v) = prev_home {
            std::env::set_var("CHAMP_HOME", v);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        if let Some(v) = prev_trust {
            std::env::set_var("CHAMP_TRUST_WORKSPACE", v);
        } else {
            std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        }
        srv.abort();
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn team_agent_executes_tools_in_worktree_and_resumes() {
        use bytes::Bytes;
        use http_body_util::{BodyExt, Full};
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper::{Request, Response, StatusCode};
        use hyper_util::rt::TokioIo;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                tokio::spawn(async move {
                    let svc = service_fn(|req: Request<hyper::body::Incoming>| async move {
                        let bytes = req.collect().await.unwrap().to_bytes();
                        let req_json: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                        let msgs = req_json["messages"].as_array().cloned().unwrap_or_default();
                        let has_tool = msgs.iter().any(|m| m["role"] == "tool");
                        let sys = msgs
                            .first()
                            .and_then(|m| m["content"].as_str())
                            .unwrap_or("");
                        let has_tools_param = req_json
                            .get("tools")
                            .and_then(|t| t.as_array())
                            .is_some_and(|a| !a.is_empty());
                        let body = if sys.contains("reviewer") || has_tool {
                            assert!(has_tools_param || has_tool);
                            json!({
                                "choices": [{ "message": { "role": "assistant", "content": "verified-with-tools" } }],
                                "usage": { "total_tokens": 10 }
                            })
                        } else {
                            assert!(has_tools_param, "team agent must receive tools");
                            json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": "tc_wt",
                                            "type": "function",
                                            "function": {
                                                "name": "write_file",
                                                "arguments": "{\"path\":\"team_out.txt\",\"content\":\"written-by-team\\n\"}"
                                            }
                                        }]
                                    }
                                }],
                                "usage": { "total_tokens": 15 }
                            })
                        };
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(body.to_string())))
                                .unwrap(),
                        )
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let ws = std::env::temp_dir().join(format!("champ-team-tools-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ/teams")).unwrap();
        assert!(run_git_sync(&ws, &["init"]).unwrap().status.success());
        let _ = run_git_sync(&ws, &["config", "user.email", "t@example.com"]);
        let _ = run_git_sync(&ws, &["config", "user.name", "Test"]);
        fs::write(ws.join("base.txt"), "base\n").unwrap();
        assert!(run_git_sync(&ws, &["add", "."]).unwrap().status.success());
        assert!(run_git_sync(&ws, &["commit", "-m", "init"])
            .unwrap()
            .status
            .success());

        fs::write(
            ws.join(".champ/teams/build.yaml"),
            "name: build\ndescription: tool team\nagents:\n  - id: writer\n    name: Writer\n    role: writer\n    systemPrompt: writer\n    owns: [\"team_out.txt\"]\n    tools: [\"write_file\"]\n  - id: reviewer\n    name: Reviewer\n    role: reviewer\n    systemPrompt: reviewer\n    dependsOn: [\"writer\"]\n    tools: [\"read_file\"]\n",
        )
        .unwrap();

        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_base = std::env::var("CHAMP_BASE_URL").ok();
        let prev_model = std::env::var("CHAMP_MODEL").ok();
        let prev_home = std::env::var("CHAMP_HOME").ok();
        let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
        let home = ws.join(".champ-home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("CHAMP_HOME", &home);
        std::env::set_var("CHAMP_BASE_URL", format!("http://{addr}"));
        std::env::set_var("CHAMP_MODEL", "team-tool-model");
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

        let (code, out, err) = run_team_with_options(
            &ws,
            "build",
            "create team_out.txt",
            true,
            TeamRunOptions {
                apply_worktree_diff: true,
                preserve_worktree: false,
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(code, EXIT_OK, "err={err} out={out}");
        assert_eq!(
            fs::read_to_string(ws.join("team_out.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "written-by-team\n"
        );

        // Verify resume skips already-done agents and preserves original task.
        let run_file = fs::read_dir(ws.join(".champ/team-runs"))
            .unwrap()
            .filter_map(|e| e.ok())
            .find(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .unwrap();
        let run_id = run_file
            .path()
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (rcode, rout, rerr) =
            resume_team_run(&ws, &run_id, true, TeamRunOptions::default(), None)
                .await
                .unwrap();
        assert_eq!(rcode, EXIT_OK, "rerr={rerr} rout={rout}");
        assert!(rout.contains("completed"));

        if let Some(v) = prev_base {
            std::env::set_var("CHAMP_BASE_URL", v);
        } else {
            std::env::remove_var("CHAMP_BASE_URL");
        }
        if let Some(v) = prev_model {
            std::env::set_var("CHAMP_MODEL", v);
        } else {
            std::env::remove_var("CHAMP_MODEL");
        }
        if let Some(v) = prev_home {
            std::env::set_var("CHAMP_HOME", v);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        if let Some(v) = prev_trust {
            std::env::set_var("CHAMP_TRUST_WORKSPACE", v);
        } else {
            std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        }
        srv.abort();
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn dirty_parent_check_expands_untracked_subdirs_with_uall() {
        let ws = std::env::temp_dir().join(format!("champ-dirty-uall-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        assert!(run_git_sync(&ws, &["init"]).unwrap().status.success());
        let _ = run_git_sync(&ws, &["config", "user.email", "t@example.com"]);
        let _ = run_git_sync(&ws, &["config", "user.name", "Test"]);
        fs::write(ws.join("base.txt"), "base\n").unwrap();
        assert!(run_git_sync(&ws, &["add", "."]).unwrap().status.success());
        assert!(run_git_sync(&ws, &["commit", "-m", "init"])
            .unwrap()
            .status
            .success());

        // Create an untracked file nested inside an untracked directory.
        fs::create_dir_all(ws.join("newdir/sub")).unwrap();
        fs::write(ws.join("newdir/sub/owned.rs"), "// dirty\n").unwrap();

        let agent = TeamAgentYaml {
            id: "a".into(),
            name: "A".into(),
            role: "a".into(),
            model: None,
            tools: vec!["write_file".into()],
            owns: vec!["newdir/sub/owned.rs".into()],
            depends_on: vec![],
            system_prompt: String::new(),
            max_iterations: None,
            read_only: Some(false),
        };
        let mut owns_map = HashMap::new();
        owns_map.insert(agent.id.clone(), agent.owns.clone());
        let err = check_dirty_parent_before_worktree(&ws, &[&agent], &owns_map).unwrap_err();
        assert!(
            err.contains("newdir/sub/owned.rs"),
            "expected expanded nested untracked file in error, got: {err}"
        );

        let mut other_owns = HashMap::new();
        other_owns.insert(agent.id.clone(), vec!["src/**".to_string()]);
        let warn = check_dirty_parent_before_worktree(&ws, &[&agent], &other_owns)
            .unwrap()
            .unwrap();
        assert!(warn.contains("newdir/sub/owned.rs"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn build_agent_prompt_is_deterministic_and_respects_depends_on_order() {
        let agent = TeamAgentYaml {
            id: "reviewer".into(),
            name: "Reviewer".into(),
            role: "reviewer".into(),
            model: None,
            tools: vec![],
            owns: vec![],
            depends_on: vec!["planner".into(), "coder".into()],
            system_prompt: String::new(),
            max_iterations: None,
            read_only: Some(true),
        };
        let mut memory = HashMap::new();
        memory.insert("task".into(), "Ship feature".into());
        memory.insert("unrelated".into(), "noise".into());
        memory.insert("coder".into(), "wrote code".into());
        memory.insert("planner".into(), "made plan".into());

        let prompt = build_agent_prompt(&agent, "Ship feature", &memory);
        let p_idx = prompt
            .find("Output from planner:")
            .expect("planner present");
        let c_idx = prompt.find("Output from coder:").expect("coder present");
        assert!(p_idx < c_idx, "depends_on order must be preserved");
        assert!(
            !prompt.contains("Output from unrelated:"),
            "unrelated branch outputs must not leak into depends_on handoff"
        );
    }
}
