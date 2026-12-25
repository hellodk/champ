use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};

use serde_json::{json, Value};
use serde_yaml::Value as YamlValue;

use crate::config_cmd::{config_path, read_providers_document, write_providers_document};
use crate::local_profile::{
    ensure_local_defaults, local_profile_readme_hint, LOCAL_BASE_URL, LOCAL_MODEL,
};
use crate::provider_cmd::{
    classify_discovered_model, normalize_provider, probe_endpoint_smart, probe_onboarding_url,
    store_secret_in_keyring_or_env_ref,
};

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
    for arg in argv.iter().skip(1) {
        if !matches!(
            arg.as_str(),
            "--yes" | "-y" | "--ollama" | "--non-interactive" | "--interactive"
        ) {
            return (
                2,
                String::new(),
                format!("champ setup: unexpected argument \"{arg}\"\n"),
            );
        }
    }
    let quick_yes = argv
        .iter()
        .any(|a| a == "--yes" || a == "-y" || a == "--ollama");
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
    let n = io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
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

fn default_for_provider(
    provider: &str,
) -> (&'static str, &'static str, &'static str, &'static str) {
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
        "vllm" => (
            "http://127.0.0.1:8000",
            "Qwen/Qwen2.5-Coder-7B-Instruct",
            "",
            "",
        ),
        "llamacpp" => ("http://127.0.0.1:8080", "qwen2.5-coder", "", ""),
        _ => (LOCAL_BASE_URL, LOCAL_MODEL, "", "nomic-embed-text"),
    }
}

fn run_interactive_wizard() -> Result<String, String> {
    println!("Champ Setup Wizard (Smart Endpoint-First)");
    println!("-----------------------------------------");
    let raw_url = prompt_line("Endpoint URL", LOCAL_BASE_URL)?;
    let (base_url, mut probe) = probe_onboarding_url(&raw_url, None, None)?;
    let mut api_key_env: Option<String> = None;
    let mut raw_secret: Option<String> = None;

    if probe.auth_required {
        let cred_in = prompt_line(
            "Endpoint requires auth (401/403). Enter API key or env:VAR_NAME",
            "",
        )?;
        if let Some(var) = cred_in.strip_prefix("env:") {
            let v = var.trim();
            if !v.is_empty() {
                api_key_env = Some(v.to_string());
                let secret = std::env::var(v).ok();
                probe = probe_endpoint_smart(&base_url, Some(probe.protocol), secret.as_deref());
            }
        } else if !cred_in.trim().is_empty() {
            raw_secret = Some(cred_in.trim().to_string());
            probe = probe_endpoint_smart(&base_url, Some(probe.protocol), raw_secret.as_deref());
        }
    }

    let (provider, model, embedding_model, reachable) = if !probe.models.is_empty() {
        let prov = probe.protocol.to_string();
        println!("Detected {prov} with {} model(s):", probe.models.len());
        println!("  [0] Auto (SmartRoute)");
        for (i, m) in probe.models.iter().enumerate() {
            let mid = m.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            println!("  [{}] {}", i + 1, mid);
        }
        let pick = prompt_line("Select model [0 for Auto]", "0")?;
        let best_chat = probe
            .models
            .iter()
            .find(|m| {
                m.get("capabilitySet")
                    .and_then(|c| c.get("chat"))
                    .and_then(|v| v.as_str())
                    == Some("yes")
            })
            .or_else(|| probe.models.first())
            .and_then(|m| m.get("id").and_then(|v| v.as_str()))
            .unwrap_or(LOCAL_MODEL)
            .to_string();
        let chosen = if pick == "0" || pick.eq_ignore_ascii_case("auto") {
            best_chat
        } else if let Ok(n) = pick.parse::<usize>() {
            probe
                .models
                .get(n.saturating_sub(1))
                .and_then(|m| m.get("id").and_then(|v| v.as_str()))
                .map(str::to_string)
                .unwrap_or(best_chat)
        } else {
            pick
        };
        let detected_embed = probe
            .models
            .iter()
            .find(|m| {
                m.get("capabilitySet")
                    .and_then(|c| c.get("embeddings"))
                    .and_then(|v| v.as_str())
                    == Some("yes")
            })
            .and_then(|m| m.get("id").and_then(|v| v.as_str()))
            .map(str::to_string);
        let emb_in = prompt_line(
            "Embedding model (blank to skip)",
            detected_embed.as_deref().unwrap_or(""),
        )?;
        let emb = if emb_in.trim().is_empty() {
            None
        } else {
            Some(emb_in.trim().to_string())
        };
        (prov, chosen, emb, true)
    } else {
        let raw_prov = prompt_line(
            "Endpoint unreachable; provider (ollama | openai-compatible | openai | anthropic | gemini | vllm | llamacpp)",
            probe.protocol,
        )?;
        let provider = normalize_provider(&raw_prov)?.to_string();
        let (_, def_model, def_env, def_emb) = default_for_provider(&provider);
        let model = prompt_line("Default model", def_model)?;
        if api_key_env.is_none() && raw_secret.is_none() {
            let env_name = prompt_line("API key env var name (blank if none)", def_env)?;
            if !env_name.trim().is_empty() {
                api_key_env = Some(env_name.trim().to_string());
            }
        }
        let emb_model = prompt_line("Embedding model (blank to skip)", def_emb)?;
        let emb = if emb_model.trim().is_empty() {
            None
        } else {
            Some(emb_model.trim().to_string())
        };
        (provider, model, emb, false)
    };

    let sel = SetupSelection {
        provider: provider.clone(),
        base_url: base_url.clone(),
        model: model.clone(),
        api_key_env,
        embedding_model,
    };

    apply_setup_selection_with_secret(&sel, raw_secret.as_deref())?;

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

pub fn apply_setup_selection(sel: &SetupSelection) -> Result<(), String> {
    apply_setup_selection_with_secret(sel, None)
}

fn apply_setup_selection_with_secret(
    sel: &SetupSelection,
    raw_secret: Option<&str>,
) -> Result<(), String> {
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
                .get(YamlValue::String("indexing".into()))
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
    let credential = if let Some(name) = sel.api_key_env.as_deref() {
        json!({ "kind": "env", "name": name })
    } else if let Some(secret) = raw_secret.filter(|s| !s.trim().is_empty()) {
        let (cred, _) = store_secret_in_keyring_or_env_ref(&ep_id, secret.trim());
        cred
    } else {
        Value::Null
    };
    let ep_entry = json!({
        "id": ep_id,
        "name": format!("Setup ({})", sel.provider),
        "provider": sel.provider,
        "baseUrl": sel.base_url,
        "credential": credential,
        "enabled": true,
        "isDefault": true,
        "models": [classify_discovered_model(&sel.provider, &sel.model)]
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
