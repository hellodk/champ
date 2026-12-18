use std::fs;
use std::path::Path;

use crate::team_runner::{
    list_teams, run_team, run_team_history, EXIT_OK, EXIT_USAGE,
};

pub fn run_team_list(workspace: &Path) -> (i32, String, String) {
    match list_teams(workspace) {
        Ok(teams) => {
            if teams.is_empty() {
                return (
                    EXIT_OK,
                    format!(
                        "No teams found in {}\n",
                        workspace.join(".champ").join("teams").display()
                    ),
                    String::new(),
                );
            }
            let mut out = String::new();
            for team in teams {
                out.push_str(&format!(
                    "{:<28} {:>2} agents  {}\n",
                    team.name, team.agents, team.description
                ));
            }
            (EXIT_OK, out, String::new())
        }
        Err(e) => (1, String::new(), format!("champ: {e}\n")),
    }
}

pub async fn run_team_command(
    workspace: &Path,
    argv: &[String],
    yes: bool,
) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str());
    match sub {
        Some("list") => run_team_list(workspace),
        Some("history") => match run_team_history(workspace) {
            Ok(out) => (EXIT_OK, out, String::new()),
            Err(e) => (1, String::new(), format!("champ: {e}\n")),
        },
        Some("run") => {
            let team = match argv.get(2).map(|s| s.as_str()) {
                Some(t) if !t.is_empty() => t,
                _ => {
                    return (
                        EXIT_USAGE,
                        String::new(),
                        "champ: \"team run\" requires a team name\n".into(),
                    );
                }
            };
            let task = argv.get(3).cloned().unwrap_or_default();
            if task.trim().is_empty() {
                return (
                    EXIT_USAGE,
                    String::new(),
                    "champ: \"team run\" requires a task description\n".into(),
                );
            }
            match run_team(workspace, team, &task, yes).await {
                Ok(tuple) => tuple,
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        Some("resume") => {
            let run_id = argv.get(2).map(|s| s.as_str()).unwrap_or("");
            if !crate::session::is_valid_session_id(run_id) {
                return (
                    EXIT_USAGE,
                    String::new(),
                    "champ: \"team resume\" requires a valid run id\n".into(),
                );
            }
            let path = workspace
                .join(".champ")
                .join("team-runs")
                .join(format!("{run_id}.json"));
            if !path.is_file() {
                return (
                    EXIT_USAGE,
                    String::new(),
                    format!("champ: no team run \"{run_id}\" found\n"),
                );
            }
            let text = match fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) => return (1, String::new(), format!("champ: {e}\n")),
            };
            let record: serde_json::Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => return (1, String::new(), format!("champ: {e}\n")),
            };
            let team_name = record
                .pointer("/state/teamName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if team_name.is_empty() {
                return (
                    EXIT_USAGE,
                    String::new(),
                    format!("champ: run \"{run_id}\" has no team name\n"),
                );
            }
            let task = format!("resume team run {run_id}");
            run_team(workspace, team_name, &task, yes).await.unwrap_or((
                1,
                String::new(),
                "champ: team resume failed\n".into(),
            ))
        }
        other => (
            EXIT_USAGE,
            String::new(),
            format!(
                "champ: unknown team subcommand \"{}\" (expected: list, run, history, resume)\n",
                other.unwrap_or("")
            ),
        ),
    }
}