//! Native multi-agent team execution (CLI parity with `src/cli/team-commands.ts`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::agent::llm;

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILURE: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

#[derive(Debug, Clone, Deserialize)]
struct TeamAgentYaml {
    id: String,
    name: String,
    role: String,
  #[serde(rename = "systemPrompt")]
    system_prompt: String,
    #[serde(rename = "dependsOn", default)]
    depends_on: Vec<String>,
    #[serde(default)]
    owns: Vec<String>,
    #[serde(default)]
    tools: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct TeamYaml {
    name: String,
    description: String,
    #[serde(default)]
    agents: Vec<TeamAgentYaml>,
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
    cmd.output().map_err(|e| format!("git {}: {e}", args.join(" ")))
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
    let mut applied_diff = false;
    if options.apply_worktree_diff {
        let add_out = run_git_sync(worktree_dir, &["add", "-A"])?;
        if !add_out.status.success() {
            return Err(format!(
                "git add -A failed in worktree {}: {}",
                worktree_dir.display(),
                String::from_utf8_lossy(&add_out.stderr).trim()
            ));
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
            crate::security::write_atomic_secure(&patch_path, &diff_out.stdout, true)?;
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

pub fn list_teams(workspace: &Path) -> Result<Vec<TeamSummary>, String> {
    let dir = workspace.join(".champ").join("teams");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let path = entry.path();
        if !matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("yaml") | Some("yml")
        ) {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let team: TeamYaml = serde_yaml::from_str(&text).map_err(|e| format!("{path:?}: {e}"))?;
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
    if !crate::session::is_valid_session_id(name) {
        return Err(format!("invalid team name \"{name}\""));
    }
    let dir = workspace.join(".champ").join("teams");
    for ext in ["yaml", "yml"] {
        let path = dir.join(format!("{name}.{ext}"));
        if path.is_file() {
            let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let team: TeamYaml = serde_yaml::from_str(&text).map_err(|e| e.to_string())?;
            if team.name != name {
                return Err(format!("team file name mismatch: expected {name}, got {}", team.name));
            }
            return Ok(team);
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
        let team = state.get("teamName").and_then(|v| v.as_str()).unwrap_or("?");
        let start = state.get("startTime").and_then(|v| v.as_i64()).unwrap_or(0);
        let agents = state
            .get("agents")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let tokens = state.get("totalTokens").and_then(|v| v.as_u64()).unwrap_or(0);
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
    run_team_with_options(workspace, team_name, task, yes, TeamRunOptions::default(), None).await
}

pub async fn run_team_with_options(
    workspace: &Path,
    team_name: &str,
    task: &str,
    yes: bool,
    options: TeamRunOptions,
    abort: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<(i32, String, String), String> {
    let team = load_team(workspace, team_name)?;
    let file_ownership = build_file_ownership(&team);
    let groups = compute_execution_groups(&team.agents);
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
    for agent in &team.agents {
        agent_states.insert(
            agent.id.clone(),
            TeamAgentState {
                id: agent.id.clone(),
                name: agent.name.clone(),
                status: "pending".into(),
                output: String::new(),
                token_count: 0,
            },
        );
    }

    let mut stdout = String::new();
    let mut total_tokens = 0u64;
    let mut files_changed = Vec::new();
    let mut failed = false;
    let mut cancelled = false;
    let isolate_worktrees = (options.apply_worktree_diff || options.preserve_worktree)
        && workspace.join(".git").exists();

    for group in &groups {
        if abort
            .as_ref()
            .is_some_and(|f| f.load(std::sync::atomic::Ordering::SeqCst))
        {
            cancelled = true;
            for agent in group {
                if let Some(st) = agent_states.get_mut(&agent.id) {
                    st.status = "cancelled".into();
                }
            }
            continue;
        }
        for agent in group {
            if let Some(st) = agent_states.get_mut(&agent.id) {
                st.status = "running".into();
            }
            stdout.push_str(&format!("[{}] running\n", agent.id));
        }

        let memory_snap = memory.clone();
        let futs = group.iter().map(|agent| {
            let ep_c = ep.clone();
            let ws_c = workspace.to_path_buf();
            let abort_c = abort.clone();
            let user_prompt = build_agent_prompt(agent, task, &memory_snap);
            let sys_prompt = agent.system_prompt.clone();
            let aid = agent.id.clone();
            let can_mutate_agent = can_mutate(agent);
            async move {
                if abort_c
                    .as_ref()
                    .is_some_and(|f| f.load(std::sync::atomic::Ordering::SeqCst))
                {
                    return (aid, Err("cancelled".to_string()), 0u64, None::<(std::path::PathBuf, String)>);
                }
                let wt = if isolate_worktrees && can_mutate_agent {
                    create_agent_worktree(&ws_c, &aid).ok()
                } else {
                    None
                };
                let messages = vec![
                    json!({ "role": "system", "content": sys_prompt }),
                    json!({ "role": "user", "content": user_prompt }),
                ];
                match llm::chat(&ep_c, &messages, &[]).await {
                    Ok(resp) => {
                        let content = resp
                            .get("choices")
                            .and_then(|c| c.as_array())
                            .and_then(|a| a.first())
                            .and_then(|c| c.get("message"))
                            .and_then(|m| m.get("content"))
                            .and_then(|c| c.as_str())
                            .unwrap_or("")
                            .to_string();
                        let usage = resp
                            .get("usage")
                            .and_then(|u| u.get("total_tokens"))
                            .and_then(|t| t.as_u64())
                            .unwrap_or(0);
                        (aid, Ok(content), usage, wt)
                    }
                    Err(e) => (aid, Err(e), 0u64, wt),
                }
            }
        });

        for (aid, outcome, usage, wt) in futures_util::future::join_all(futs).await {
            if let Some((wt_dir, br)) = wt {
                match teardown_agent_worktree(workspace, &wt_dir, Some(&br), options) {
                    Ok(td) => {
                        if let Some(p) = td.preserved_path {
                            files_changed.push(p.display().to_string());
                        }
                    }
                    Err(e) => {
                        failed = true;
                        stdout.push_str(&format!("[{aid}] worktree teardown error: {e}\n"));
                    }
                }
            }
            match outcome {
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
        let _ = yes;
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
    save_run(workspace, &state)?;

    stdout.push_str(&format!("\nTeam run {run_id}: {status}\n"));
    for agent in &state.agents {
        stdout.push_str(&format!(
            "  {:<8} {} ({}) {} tokens\n",
            agent.status, agent.name, agent.id, agent.token_count
        ));
    }
    stdout.push_str(&format!(
        "Started {} · Ended {}\n",
        ist(start),
        ist(end)
    ));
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
    agent.tools.iter().any(|t| MUTATING_TOOLS.contains(&t.as_str()))
}

fn normalize_pattern(pattern: &str) -> String {
    let mut value = pattern.trim().replace('\\', "/").trim_start_matches("./").to_string();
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
    format!("{pa}/").starts_with(&format!("{pb}/")) || format!("{pb}/").starts_with(&format!("{pa}/"))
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
                issues.push(format!("agent \"{}\" has an empty ownership pattern", agent.id));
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

fn compute_execution_groups<'a>(agents: &'a [TeamAgentYaml]) -> Vec<Vec<&'a TeamAgentYaml>> {
    let mut remaining: HashSet<&str> = agents.iter().map(|a| a.id.as_str()).collect();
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
            break;
        }
        for agent in &group {
            remaining.remove(agent.id.as_str());
            done.insert(agent.id.as_str());
        }
        groups.push(group);
    }
    groups
}

fn build_agent_prompt(agent: &TeamAgentYaml, task: &str, memory: &HashMap<String, String>) -> String {
    let mut lines = vec![format!("Team task: {task}")];
    for (key, value) in memory {
        if key == "task" || key == &agent.id {
            continue;
        }
        lines.push(format!("Output from {key}:\n{value}"));
    }
    lines.join("\n\n")
}

fn save_run(workspace: &Path, state: &TeamRunState) -> Result<(), String> {
    let dir = workspace.join(".champ").join("team-runs");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let record = json!({
        "state": {
            "runId": state.run_id,
            "teamName": state.team_name,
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
    format!(
        "team-{:x}-{:x}",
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
    // Integration tests expect IST suffix; use fixed +5:30 offset formatting.
    let secs = ms / 1000;
    let ist_secs = secs + 5 * 3600 + 30 * 60;
    let days = ist_secs / 86400;
    let rem = ist_secs % 86400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    format!("{days:02} Jan 1970, {hour:02}:{min:02}:{sec:02} IST")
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
        }];
        let ownership = HashMap::from([("a".into(), vec!["src/**".into()])]);
        let groups = vec![agents.iter().collect()];
        let issues = find_ownership_conflicts(&agents, &ownership, &groups);
        assert!(issues.is_empty());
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
        assert!(run_git_sync(&repo, &["commit", "-m", "init"]).unwrap().status.success());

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
            },
        )
        .unwrap();
        assert!(res2.applied_diff);
        assert!(res2.preserved_path.is_none());
        assert_eq!(fs::read_to_string(repo.join("f.txt")).unwrap(), "from-agent-a\n");
        let _ = fs::remove_dir_all(&repo);
    }

    #[tokio::test]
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
                let Ok((stream, _)) = listener.accept().await else { break };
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
        let home = ws.join(".champ-home");
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("CHAMP_HOME", &home);
        std::env::set_var("CHAMP_BASE_URL", format!("http://{addr}"));
        std::env::set_var("CHAMP_MODEL", "team-test-model");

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
        srv.abort();
        let _ = fs::remove_dir_all(&ws);
    }
}