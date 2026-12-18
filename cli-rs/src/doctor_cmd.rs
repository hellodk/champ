use std::path::Path;
use std::time::Duration;

use crate::config_cmd::{self, ConfigCommand};
use crate::index_cmd::{index_cache_path, read_index_manifest};
use crate::index_search::{embeddings_url, resolve_embedding_endpoint};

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
    match resolve_embedding_endpoint() {
        Ok(emb) => {
            let probe = probe_embedding_health(&emb.base_url, &emb.model, emb.api_key.as_deref());
            match probe {
                Ok(dim) => out.push_str(&format!(
                    "ok\tembeddings\t{} / {} (dim={dim})\n",
                    emb.base_url, emb.model
                )),
                Err(reason) => out.push_str(&format!(
                    "warn\tembeddings\t{} / {} — unreachable ({reason})\n",
                    emb.base_url, emb.model
                )),
            }
        }
        Err(msg) => {
            out.push_str(&format!("warn\tembeddings\tnot configured ({msg})\n"));
        }
    }
    let idx_path = index_cache_path(workspace);
    if let Some(m) = read_index_manifest(&idx_path) {
        out.push_str(&format!(
            "ok\tindex\t{} files, {} chunks ({})\n",
            m.files.len(),
            m.chunk_count,
            m.embedding_model_id
        ));
    } else {
        out.push_str("ok\tindex\tno workspace index built (run `champ index --rebuild`)\n");
    }
    if std::env::var("JIRA_API_TOKEN").is_ok() || std::env::var("ATLASSIAN_API_TOKEN").is_ok() {
        out.push_str("ok\tintegrations\tJira credentials present\n");
    } else {
        out.push_str("ok\tintegrations\tJira not configured (optional)\n");
    }
    (if ok { 0 } else { 1 }, out, String::new())
}

fn probe_embedding_health(
    base_url: &str,
    model: &str,
    api_key: Option<&str>,
) -> Result<usize, String> {
    let url = embeddings_url(base_url);
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.post(url).json(&serde_json::json!({
        "model": model,
        "input": "champ doctor probe"
    }));
    if let Some(k) = api_key {
        if !k.is_empty() {
            req = req.bearer_auth(k);
        }
    }
    let resp = req.send().map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let val: serde_json::Value = resp.json().map_err(|e| e.to_string())?;
    let dim = val
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|o| o.get("embedding"))
        .and_then(|e| e.as_array())
        .map(|a| a.len())
        .ok_or_else(|| "missing embedding vector".to_string())?;
    Ok(dim)
}
