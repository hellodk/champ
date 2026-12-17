use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Board {
    version: u32,
    tasks: Vec<BoardTask>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoardTask {
    id: String,
    title: String,
    description: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    assignee: Option<String>,
    created_at: String,
    updated_at: String,
}

fn board_path(workspace: &Path) -> PathBuf {
    if let Ok(p) = std::env::var("CHAMP_BOARD_FILE") {
        let t = p.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    workspace.join(".champ").join("board.json")
}

fn load(path: &Path) -> Result<Board, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Board {
                version: 1,
                tasks: vec![],
            });
        }
        Err(e) => return Err(e.to_string()),
    };
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn save(path: &Path, board: &Board) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let body = serde_json::to_string_pretty(board).map_err(|e| e.to_string())? + "\n";
    fs::write(&tmp, body).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn iso_now() -> String {
    format!("{}", now_ms())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn run_board(workspace: &Path, argv: &[String]) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("");
    let path = board_path(workspace);
    match sub {
        "list" => match load(&path) {
            Ok(board) => {
                let status_filter = argv.get(2).map(|s| s.as_str());
                let tasks: Vec<_> = board
                    .tasks
                    .iter()
                    .filter(|t| status_filter.is_none_or(|s| t.status == s))
                    .collect();
                if tasks.is_empty() {
                    return (0, "no tasks\n".into(), String::new());
                }
                let out = tasks
                    .iter()
                    .map(|t| {
                        let a = t.assignee.as_deref().unwrap_or("");
                        format!("{}\t{}\t{}\t{}", t.id, t.status, t.title, a)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n";
                (0, out, String::new())
            }
            Err(e) => (1, String::new(), format!("champ: {e}\n")),
        },
        "add" => {
            let title = argv.get(2).cloned().unwrap_or_default();
            if title.is_empty() {
                return (
                    2,
                    String::new(),
                    "champ: board add requires a title\n".into(),
                );
            }
            let desc = argv.get(3).cloned().unwrap_or_default();
            let mut board = match load(&path) {
                Ok(b) => b,
                Err(e) => return (1, String::new(), format!("champ: {e}\n")),
            };
            let id = format!("t_{}", board.tasks.len() + 1);
            let now = iso_now();
            board.tasks.push(BoardTask {
                id,
                title,
                description: desc,
                status: "todo".into(),
                assignee: None,
                created_at: now.clone(),
                updated_at: now,
            });
            match save(&path, &board) {
                Ok(()) => (0, "added task\n".into(), String::new()),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "move" => {
            let id = argv.get(2).cloned().unwrap_or_default();
            let status = argv.get(3).cloned().unwrap_or_default();
            if id.is_empty() || status.is_empty() {
                return (
                    2,
                    String::new(),
                    "champ: board move <id> <status>\n".into(),
                );
            }
            if !is_task_status(&status) {
                return (
                    2,
                    String::new(),
                    format!("champ: invalid status \"{status}\" (todo|in_progress|blocked|done)\n"),
                );
            }
            let mut board = match load(&path) {
                Ok(b) => b,
                Err(e) => return (1, String::new(), format!("champ: {e}\n")),
            };
            let Some(task) = board.tasks.iter_mut().find(|t| t.id == id) else {
                return (
                    1,
                    String::new(),
                    format!("champ: unknown task id {id}\n"),
                );
            };
            task.status = status;
            task.updated_at = iso_now();
            match save(&path, &board) {
                Ok(()) => (0, format!("moved {id}\n"), String::new()),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "assign" => {
            let id = argv.get(2).cloned().unwrap_or_default();
            let assignee = argv.get(3).cloned().unwrap_or_default();
            if id.is_empty() || assignee.is_empty() {
                return (
                    2,
                    String::new(),
                    "champ: board assign <id> <assignee>\n".into(),
                );
            }
            let mut board = match load(&path) {
                Ok(b) => b,
                Err(e) => return (1, String::new(), format!("champ: {e}\n")),
            };
            let Some(task) = board.tasks.iter_mut().find(|t| t.id == id) else {
                return (
                    1,
                    String::new(),
                    format!("champ: unknown task id {id}\n"),
                );
            };
            task.assignee = Some(assignee);
            task.updated_at = iso_now();
            match save(&path, &board) {
                Ok(()) => (0, format!("assigned {id}\n"), String::new()),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "remove" => {
            let id = argv.get(2).cloned().unwrap_or_default();
            if id.is_empty() {
                return (
                    2,
                    String::new(),
                    "champ: board remove <id>\n".into(),
                );
            }
            let mut board = match load(&path) {
                Ok(b) => b,
                Err(e) => return (1, String::new(), format!("champ: {e}\n")),
            };
            let before = board.tasks.len();
            board.tasks.retain(|t| t.id != id);
            if board.tasks.len() == before {
                return (
                    1,
                    String::new(),
                    format!("champ: unknown task id {id}\n"),
                );
            }
            match save(&path, &board) {
                Ok(()) => (0, format!("removed {id}\n"), String::new()),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        _ => (
            2,
            String::new(),
            "champ: board commands: list [status], add <title> [description], move <id> <status>, assign <id> <assignee>, remove <id>\n".into(),
        ),
    }
}

fn is_task_status(s: &str) -> bool {
    matches!(s, "todo" | "in_progress" | "blocked" | "done")
}