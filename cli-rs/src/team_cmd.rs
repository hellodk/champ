use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::team_runner::{
    list_teams, resume_team_run, run_team_history, run_team_with_options, TeamRunOptions, EXIT_OK,
    EXIT_USAGE,
};

fn spawn_ctrl_c_abort() -> Arc<AtomicBool> {
    let abort = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&abort);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            flag.store(true, Ordering::SeqCst);
        }
    });
    abort
}

fn parse_team_options(argv: &[String]) -> TeamRunOptions {
    let no_worktree = argv.iter().any(|a| a == "--no-worktree");
    TeamRunOptions {
        apply_worktree_diff: !no_worktree
            && argv
                .iter()
                .any(|a| a == "--apply-worktree-diff" || a == "--worktree"),
        preserve_worktree: !no_worktree && argv.iter().any(|a| a == "--preserve-worktree"),
        no_worktree,
        force_read_only: false,
    }
}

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
    let positionals: Vec<&str> = argv
        .iter()
        .map(|s| s.as_str())
        .filter(|a| !a.starts_with('-'))
        .collect();
    let sub = positionals.get(1).copied();
    match sub {
        Some("list") => run_team_list(workspace),
        Some("history") => match run_team_history(workspace) {
            Ok(out) => (EXIT_OK, out, String::new()),
            Err(e) => (1, String::new(), format!("champ: {e}\n")),
        },
        Some("run") => {
            let team = match positionals.get(2).copied() {
                Some(t) if !t.is_empty() => t,
                _ => {
                    return (
                        EXIT_USAGE,
                        String::new(),
                        "champ: \"team run\" requires a team name\n".into(),
                    );
                }
            };
            let task = positionals
                .iter()
                .skip(3)
                .copied()
                .collect::<Vec<_>>()
                .join(" ");
            if task.trim().is_empty() {
                return (
                    EXIT_USAGE,
                    String::new(),
                    "champ: \"team run\" requires a task description\n".into(),
                );
            }
            let opts = parse_team_options(argv);
            let abort = spawn_ctrl_c_abort();
            match run_team_with_options(workspace, team, &task, yes, opts, Some(abort)).await {
                Ok(tuple) => tuple,
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        Some("resume") => {
            let run_id = positionals.get(2).copied().unwrap_or("");
            if !crate::session::is_valid_session_id(run_id) {
                return (
                    EXIT_USAGE,
                    String::new(),
                    "champ: \"team resume\" requires a valid run id\n".into(),
                );
            }
            let opts = parse_team_options(argv);
            let abort = spawn_ctrl_c_abort();
            match resume_team_run(workspace, run_id, yes, opts, Some(abort)).await {
                Ok(tuple) => tuple,
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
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
