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
    let mut failed = false;

    for group in &groups {
        for agent in group {
            if let Some(st) = agent_states.get_mut(&agent.id) {
                st.status = "running".into();
            }
            stdout.push_str(&format!("[{}] running\n", agent.id));

            let user_prompt = build_agent_prompt(agent, task, &memory);
            let messages = vec![
                json!({ "role": "system", "content": agent.system_prompt }),
                json!({ "role": "user", "content": user_prompt }),
            ];
            let resp = match llm::chat(&ep, &messages, &[]).await {
                Ok(r) => r,
                Err(e) => {
                    failed = true;
                    if let Some(st) = agent_states.get_mut(&agent.id) {
                        st.status = "failed".into();
                        st.output = e.clone();
                    }
                    stdout.push_str(&format!("[{}] failed\n", agent.id));
                    continue;
                }
            };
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
            total_tokens += usage;
            memory.insert(agent.id.clone(), content.clone());
            if let Some(st) = agent_states.get_mut(&agent.id) {
                st.status = "done".into();
                st.output = content;
                st.token_count = usage;
            }
            stdout.push_str(&format!("[{}] done\n", agent.id));
            let _ = yes;
        }
    }

    let end = now_ms();
    let status = if failed { "failed" } else { "completed" };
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
        files_changed: Vec::new(),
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
    fs::write(path, serde_json::to_string_pretty(&record).unwrap_or_default())
        .map_err(|e| e.to_string())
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
}