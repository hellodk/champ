use std::path::Path;

use crate::config_cmd::{self, ConfigCommand};

pub fn run_doctor(workspace: &Path) -> (i32, String, String) {
    let mut out = String::from("Champ Doctor (native)\n===================\n");
    let mut ok = true;
    let (_, cfg_out, _) = config_cmd::run_config(workspace, ConfigCommand::Doctor);
    out.push_str(&cfg_out);
    if cfg_out.contains("FAIL") {
        ok = false;
    }
  let ep = crate::agent::llm::resolve_endpoint();
    match ep {
        Ok(e) => {
            out.push_str(&format!("ok\tllm\t{} / {}\n", e.base_url, e.model));
        }
        Err(msg) => {
            ok = false;
            out.push_str(&format!("FAIL\tllm\t{msg}\n"));
        }
    }
    if std::env::var("JIRA_API_TOKEN").is_ok() || std::env::var("ATLASSIAN_API_TOKEN").is_ok() {
        out.push_str("ok\tintegrations\tJira credentials present\n");
    } else {
        out.push_str("ok\tintegrations\tJira not configured (optional)\n");
    }
    (
        if ok { 0 } else { 1 },
        out,
        String::new(),
    )
}