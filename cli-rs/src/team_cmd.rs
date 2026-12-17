use std::fs;
use std::path::Path;

pub fn run_team_list(workspace: &Path) -> (i32, String, String) {
    let dir = workspace.join(".champ").join("teams");
    if !dir.is_dir() {
        return (0, "no teams (create .champ/teams/*.yaml)\n".into(), String::new());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("yaml")
            || p.extension().and_then(|e| e.to_str()) == Some("yml")
        {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                names.push(stem.to_string());
            }
        }
    }
    names.sort();
    if names.is_empty() {
        return (0, "no teams\n".into(), String::new());
    }
    (0, format!("{}\n", names.join("\n")), String::new())
}