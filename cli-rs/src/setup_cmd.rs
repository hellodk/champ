use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::time::Duration;

use serde_json::{json, Value};
use serde_yaml::Value as YamlValue;

use crate::config_cmd::{config_path, read_providers_document, write_providers_document};
use crate::local_profile::{ensure_local_defaults, local_profile_readme_hint, LOCAL_BASE_URL, LOCAL_MODEL};

#[derive(Debug, Clone)]
pub struct SetupSelection {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub api_key_env: Option<String>,
    pub embedding_model: Option<String>,
}

pub fn run_setup() -> (i32, String, String) {
    run_setup_with_args(&[])
}

pub fn run_setup_with_args(argv: &[String]) -> (i32, String, String) {
    let quick_yes = argv.iter().any(|a| a == "--yes" || a == "-y" || a == "--ollama");
    let non_interactive = quick_yes
        || argv.iter().any(|a| a == "--non-interactive")
        || (!argv.iter().any(|a| a == "--interactive") && !io::stdin().is_terminal());
    if non_interactive {
        return match ensure_local_defaults() {
            Ok(()) => {
                let mut msg = local_profile_readme_hint().to_string();
                if quick_yes {
                    msg.push_str(
                        "Quick setup: Ollama defaults written. Run `champ doctor` then `champ index --rebuild` when ready.\n",
                    );
                }
                (0, msg, String::new())
            }
            Err(e) => (1, String::new(), format!("champ: {e}\n")),
        };
    }

    match run_interactive_wizard() {
        Ok(msg) => (0, msg, String::new()),
        Err(e) => (1, String::new(), format!("champ setup: {e}\n")),
    }
}

fn prompt_line(label: &str, default: &str) -> Result<String, String> {
    let mut out = io::stdout();
    if default.is_empty() {
        write!(out, "{label}: ").map_err(|e| e.to_string())?;
    } else {
        write!(out, "{label} [{default}]: ").map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    let n = io::stdin().lock().read_line(&mut line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(default.to_string());
    }
    let t = line.trim();
    if t.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(t.to_string())
    }
}

fn default_for_provider(provider: &str) -> (&'static str, &'static str, &'static str, &'static str) {
    match provider {
        "anthropic" => (
            "https://api.anthropic.com",
            "claude-3-7-sonnet-latest",
            "ANTHROPIC_API_KEY",
            "",
        ),
        "gemini" => (
            "https://generativelanguage.googleapis.com",
            "gemini-2.5-flash",
            "GEMINI_API_KEY",
            "text-embedding-004",
        ),
        "openai-compatible" | "openai" => (
            "https://api.openai.com/v1",
            "gpt-4o-mini",
            "OPENAI_API_KEY",
            "text-embedding-3-small",
        ),
        _ => (LOCAL_BASE_URL, LOCAL_MODEL, "", "nomic-embed-text"),
    }
}

fn normalize_setup_provider(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" | "claude" => "anthropic".into(),
        "gemini" | "google" => "gemini".into(),
        "openai" | "openai-compatible" | "openaicompatible" => "openai-compatible".into(),
        _ => "ollama".into(),
    }
}

fn run_interactive_wizard() -> Result<String, String> {
    println!("Champ Setup Wizard (native)");
    println!("---------------------------");
    let raw_prov = prompt_line(
        "Provider (ollama | openai-compatible | anthropic | gemini)",
        "ollama",
    )?;
    let provider = normalize_setup_provider(&raw_prov);
    let (def_url, def_model, def_env, def_emb) = default_for_provider(&provider);
    let base_url = prompt_line("Base URL", def_url)?;
    let model = prompt_line("Default model", def_model)?;
    let env_name = prompt_line("API key env var name (blank if none)", def_env)?;
    let emb_model = prompt_line("Embedding model (blank to skip)", def_emb)?;

    let sel = SetupSelection {
        provider: provider.clone(),
        base_url: base_url.clone(),
        model: model.clone(),
        api_key_env: if env_name.trim().is_empty() {
            None
        } else {
            Some(env_name.trim().to_string())
        },
        embedding_model: if emb_model.trim().is_empty() {
            None
        } else {
            Some(emb_model.trim().to_string())
        },
    };

    let reachable = probe_endpoint(&sel.provider, &sel.base_url);
    apply_setup_selection(&sel)?;

    let mut summary = format!(
        "Saved provider `{}` ({}) -> `{}`.\n",
        sel.provider, sel.base_url, sel.model
    );
    if let Some(ref em) = sel.embedding_model {
        summary.push_str(&format!("Configured embedding model `{em}`.\n"));
    }
    if reachable {
        summary.push_str("Probe: endpoint reachable.\n");
    } else {
        summary.push_str("Probe: endpoint did not respond yet (config saved cleanly).\n");
    }
    summary.push_str(
        "Next: run `champ doctor` to verify LLM + embeddings, or `champ` to launch the TUI.\n",
    );
    Ok(summary)
}

fn probe_endpoint(provider: &str, base_url: &str) -> bool {
    let url = if provider == "ollama" {
        format!("{}/api/tags", base_url.trim_end_matches('/'))
    } else {
        base_url.trim_end_matches('/').to_string()
    };
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .ok()
        .and_then(|c| c.get(url).send().ok())
        .is_some()
}

pub fn apply_setup_selection(sel: &SetupSelection) -> Result<(), String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let mut doc: YamlValue = if existing.trim().is_empty() {
        YamlValue::Mapping(Default::default())
    } else {
        serde_yaml::from_str(&existing)
            .map_err(|e| format!("existing config.yaml is invalid YAML: {e}"))?
    };
    if let Some(map) = doc.as_mapping_mut() {
        map.insert(
            YamlValue::String("provider".into()),
            YamlValue::String(sel.provider.clone()),
        );
        if let Some(ref em) = sel.embedding_model {
            let mut idx_map = map
                .get(&YamlValue::String("indexing".into()))
                .and_then(|v| v.as_mapping())
                .cloned()
                .unwrap_or_default();
            idx_map.insert(YamlValue::String("enabled".into()), YamlValue::Bool(true));
            idx_map.insert(
                YamlValue::String("embeddingModel".into()),
                YamlValue::String(em.clone()),
            );
            map.insert(
                YamlValue::String("indexing".into()),
                YamlValue::Mapping(idx_map),
            );
        }
    }
    let body = serde_yaml::to_string(&doc).map_err(|e| e.to_string())?;
    crate::security::write_atomic_secure(&path, body.as_bytes(), true)?;

    let mut reg = read_providers_document().unwrap_or_else(|_| {
        json!({
            "version": 1,
            "endpoints": [],
            "assignments": {},
            "routingMode": "auto"
        })
    });
    let ep_id = format!("ep_{}", sel.provider.replace('-', "_"));
    let credential = sel
        .api_key_env
        .as_ref()
        .map(|name| json!({ "kind": "env", "name": name }))
        .unwrap_or(Value::Null);
    let ep_entry = json!({
        "id": ep_id,
        "name": format!("Setup ({})", sel.provider),
        "provider": sel.provider,
        "baseUrl": sel.base_url,
        "credential": credential,
        "enabled": true,
        "isDefault": true,
        "models": [{ "id": sel.model }]
    });
    if let Some(eps) = reg.get_mut("endpoints").and_then(|v| v.as_array_mut()) {
        for e in eps.iter_mut() {
            if let Some(obj) = e.as_object_mut() {
                obj.insert("isDefault".into(), json!(false));
            }
        }
        if let Some(pos) = eps
            .iter()
            .position(|e| e.get("id").and_then(|v| v.as_str()) == Some(ep_id.as_str()))
        {
            eps[pos] = ep_entry;
        } else {
            eps.push(ep_entry);
        }
    }
    if let Some(assign) = reg.get_mut("assignments").and_then(|v| v.as_object_mut()) {
        assign.insert(
            "default".into(),
            json!({ "endpointId": ep_id, "model": sel.model }),
        );
        if let Some(ref em) = sel.embedding_model {
            assign.insert(
                "embedding".into(),
                json!({ "endpointId": ep_id, "model": em }),
            );
        }
    }
    write_providers_document(&reg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_cmd::champ_home;

    #[test]
    fn non_interactive_setup_writes_defaults() {
        let _guard = crate::security::TEST_ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("champ-setup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("CHAMP_HOME", &dir);
        let (code, _, err) = run_setup_with_args(&["--non-interactive".into()]);
        assert_eq!(code, 0, "err: {err}");
        assert!(champ_home().join(".champ/providers.json").exists());
        std::env::remove_var("CHAMP_HOME");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_selection_persists_llm_and_embedding() {
        let _guard = crate::security::TEST_ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("champ-setup-sel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("CHAMP_HOME", &dir);
        apply_setup_selection(&SetupSelection {
            provider: "openai-compatible".into(),
            base_url: "https://api.example.com/v1".into(),
            model: "gpt-4o".into(),
            api_key_env: Some("MY_KEY".into()),
            embedding_model: Some("text-embedding-3-small".into()),
        })
        .unwrap();
        let reg = read_providers_document().unwrap();
        assert_eq!(reg["assignments"]["default"]["model"], "gpt-4o");
        assert_eq!(
            reg["assignments"]["embedding"]["model"],
            "text-embedding-3-small"
        );
        std::env::remove_var("CHAMP_HOME");
        let _ = fs::remove_dir_all(&dir);
    }
}
