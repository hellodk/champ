use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::{Command, Stdio};
use std::time::Instant;

use reqwest::Client;
use serde_json::{json, Value};

use crate::agent::providers::{
    detect_capabilities, fallback_env_var_for_keyring_id, read_os_keyring_secret, ProviderKind,
};
use crate::config_cmd::{read_providers_document, write_providers_document};
use crate::local_profile::LOCAL_BASE_URL;

const REQUEST_TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Default, Clone)]
struct ProviderFlags {
    provider: Option<String>,
    name: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    add_models: Vec<String>,
    remove_models: Vec<String>,
    api_key_env: Option<String>,
    api_key: Option<String>,
    clear_credential: bool,
    enabled: Option<bool>,
    endpoint: Option<String>,
    preference: Option<String>,
    max_attempts: Option<u32>,
    inference: bool,
    details: bool,
    allow_cloud: bool,
    workspace: bool,
    yes: bool,
}

fn split_flags_and_positionals(argv: &[String]) -> Result<(Vec<String>, ProviderFlags), String> {
    let mut positionals = Vec::new();
    let mut flags = ProviderFlags::default();
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        let (name, inline) = if arg.starts_with("--") {
            if let Some((k, v)) = arg.split_once('=') {
                (k, Some(v.to_string()))
            } else {
                (arg, None)
            }
        } else {
            (arg, None)
        };
        let take_val =
            |i: &mut usize, inline: Option<String>, flag: &str| -> Result<String, String> {
                if let Some(v) = inline {
                    return Ok(v);
                }
                let Some(next) = argv.get(*i + 1) else {
                    return Err(format!("missing value for {flag}"));
                };
                if next.starts_with('-') {
                    return Err(format!(
                        "missing value for {flag}: \"{next}\" looks like a flag"
                    ));
                }
                *i += 1;
                Ok(next.clone())
            };
        match name {
            "--provider" => flags.provider = Some(take_val(&mut i, inline, "--provider")?),
            "--name" => flags.name = Some(take_val(&mut i, inline, "--name")?),
            "--endpoint" => flags.endpoint = Some(take_val(&mut i, inline, "--endpoint")?),
            "--base-url" => flags.base_url = Some(take_val(&mut i, inline, "--base-url")?),
            "--model" => flags.model = Some(take_val(&mut i, inline, "--model")?),
            "--add-model" => flags
                .add_models
                .push(take_val(&mut i, inline, "--add-model")?),
            "--remove-model" => {
                flags
                    .remove_models
                    .push(take_val(&mut i, inline, "--remove-model")?)
            }
            "--api-key-env" => flags.api_key_env = Some(take_val(&mut i, inline, "--api-key-env")?),
            "--api-key" => flags.api_key = Some(take_val(&mut i, inline, "--api-key")?),
            "--preference" => {
                let p = take_val(&mut i, inline, "--preference")?;
                if !matches!(p.as_str(), "quality" | "balanced" | "fast") {
                    return Err(format!(
                        "--preference must be quality, balanced or fast, got \"{p}\""
                    ));
                }
                flags.preference = Some(p);
            }
            "--max-attempts" => {
                let v = take_val(&mut i, inline, "--max-attempts")?;
                match v.parse::<u32>() {
                    Ok(n) if (1..=3).contains(&n) => flags.max_attempts = Some(n),
                    _ => return Err(format!("--max-attempts must be 1-3, got \"{v}\"")),
                }
            }
            "--clear-credential" => flags.clear_credential = true,
            "--enabled" => {
                if let Some(v) = inline {
                    flags.enabled = Some(v == "true" || v == "1");
                } else {
                    flags.enabled = Some(true);
                }
            }
            "--disabled" => flags.enabled = Some(false),
            "--inference" => flags.inference = true,
            "--details" => flags.details = true,
            "--allow-cloud" => flags.allow_cloud = true,
            "--workspace" => flags.workspace = true,
            "--yes" | "-y" => flags.yes = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown option \"{other}\""));
            }
            _ => positionals.push(argv[i].clone()),
        }
        i += 1;
    }
    Ok((positionals, flags))
}

pub fn normalize_provider(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ollama" => Ok("ollama"),
        "openai-compatible" | "openai_compatible" | "openaicompatible" => Ok("openai-compatible"),
        "openai" => Ok("openai"),
        "anthropic" | "claude" => Ok("anthropic"),
        "gemini" | "google" => Ok("gemini"),
        "vllm" => Ok("vllm"),
        "llamacpp" | "llama.cpp" => Ok("llamacpp"),
        other => Err(format!(
            "unsupported provider \"{other}\" (expected ollama, openai-compatible, openai, anthropic, gemini, vllm, or llamacpp)"
        )),
    }
}

fn default_base_url(provider: &str) -> &'static str {
    match provider {
        "ollama" => LOCAL_BASE_URL,
        "openai" => "https://api.openai.com",
        "anthropic" => "https://api.anthropic.com",
        "gemini" => "https://generativelanguage.googleapis.com",
        "vllm" => "http://127.0.0.1:8000",
        "llamacpp" => "http://127.0.0.1:8080",
        _ => "",
    }
}

pub fn build_probe_url(base_url: &str, provider: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    match provider {
        "ollama" => {
            let base = trimmed.trim_end_matches("/v1");
            format!("{base}/api/tags")
        }
        "gemini" => {
            let base = trimmed.trim_end_matches("/v1beta");
            format!("{base}/v1beta/models")
        }
        _ => {
            let base = trimmed.trim_end_matches("/v1");
            format!("{base}/v1/models")
        }
    }
}

fn find_endpoint_index(endpoints: &[Value], id_or_name: &str) -> Option<usize> {
    let lower = id_or_name.to_lowercase();
    endpoints
        .iter()
        .position(|ep| ep.get("id").and_then(|v| v.as_str()) == Some(id_or_name))
        .or_else(|| {
            endpoints.iter().position(|ep| {
                ep.get("name")
                    .and_then(|v| v.as_str())
                    .is_some_and(|n| n.to_lowercase() == lower)
            })
        })
}

fn resolve_credential_secret(credential: &Value) -> Option<String> {
    let kind = credential.get("kind")?.as_str()?;
    match kind {
        "env" => credential
            .get("name")
            .or_else(|| credential.get("envVar"))
            .and_then(|v| v.as_str())
            .and_then(|name| std::env::var(name).ok())
            .filter(|s| !s.trim().is_empty()),
        "keyring" => credential
            .get("id")
            .and_then(|v| v.as_str())
            .and_then(read_os_keyring_secret),
        _ => None,
    }
}

pub fn store_secret_in_keyring_or_env_ref(id: &str, secret: &str) -> (Value, Option<String>) {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = secret;
    #[cfg(target_os = "linux")]
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
        if let Ok(mut child) = Command::new("secret-tool")
            .args([
                "store",
                "--label",
                &format!("Champ ({id})"),
                "service",
                "champ",
                "account",
                id,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(secret.as_bytes());
            }
            if child.wait().is_ok_and(|s| s.success()) {
                return (json!({ "kind": "keyring", "id": id }), None);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "add-generic-password -U -a {} -s \"champ\" -w {}\n",
            serde_json::json!(id),
            serde_json::json!(secret)
        );
        if let Ok(mut child) = Command::new("security")
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(script.as_bytes());
            }
            if child.wait().is_ok_and(|s| s.success()) {
                return (json!({ "kind": "keyring", "id": id }), None);
            }
        }
    }
    let env_name = fallback_env_var_for_keyring_id(id);
    (
        json!({ "kind": "env", "name": env_name }),
        Some(format!(
            "OS keyring unavailable; credential reference saved as env:{env_name} (export {env_name}=... before use)."
        )),
    )
}

fn delete_keyring_secret(id: &str) {
    #[cfg(target_os = "linux")]
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
        let _ = Command::new("secret-tool")
            .args(["clear", "service", "champ", "account", id])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("security")
            .args(["delete-generic-password", "-a", id, "-s", "champ"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = id;
}

fn auth_headers_for_provider(provider: &str, secret: Option<&str>) -> Vec<(String, String)> {
    let Some(s) = secret.filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    match provider {
        "anthropic" | "claude" => vec![
            ("x-api-key".into(), s.to_string()),
            ("anthropic-version".into(), "2023-06-01".into()),
        ],
        "gemini" | "google" => vec![("x-goog-api-key".into(), s.to_string())],
        _ => vec![("Authorization".into(), format!("Bearer {s}"))],
    }
}

fn block_on<F>(fut: F) -> F::Output
where
    F: std::future::Future + Send,
    F::Output: Send,
{
    crate::runtime::block_on(fut)
}

async fn http_get_json_status(
    client: &Client,
    url: &str,
    headers: &[(String, String)],
) -> Result<(u16, Value), (Option<u16>, String)> {
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let res = req.send().await.map_err(|e| (None, e.to_string()))?;
    let status = res.status().as_u16();
    if !res.status().is_success() {
        return Err((Some(status), format!("HTTP {status}")));
    }
    let body = res
        .json::<Value>()
        .await
        .map_err(|e| (Some(status), e.to_string()))?;
    Ok((status, body))
}

pub fn parse_ollama_tags(payload: &Value) -> Vec<String> {
    let Some(models) = payload.get("models").and_then(|v| v.as_array()) else {
        return vec![];
    };
    let mut out = Vec::new();
    for raw in models {
        let id = raw
            .get("model")
            .or_else(|| raw.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if !id.is_empty() {
            out.push(id.to_string());
        }
    }
    out
}

pub fn parse_openai_models(payload: &Value) -> Vec<String> {
    let Some(data) = payload.get("data").and_then(|v| v.as_array()) else {
        return vec![];
    };
    data.iter()
        .filter_map(|raw| raw.get("id").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

pub fn parse_gemini_models(payload: &Value) -> Vec<String> {
    let Some(models) = payload.get("models").and_then(|v| v.as_array()) else {
        return vec![];
    };
    models
        .iter()
        .filter_map(|raw| raw.get("name").and_then(|v| v.as_str()))
        .map(|n| n.strip_prefix("models/").unwrap_or(n).trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

pub fn classify_discovered_model(provider: &str, model_id: &str) -> Value {
    let kind = ProviderKind::parse(provider);
    let caps = detect_capabilities(kind, model_id, None);
    let low = model_id.to_ascii_lowercase();
    let is_embed = low.contains("embed")
        || low.contains("bge-")
        || low.contains("e5-")
        || low.contains("nomic-embed")
        || low.contains("mxbai-embed");
    let chat = if is_embed { "no" } else { "yes" };
    let embeddings = if is_embed { "yes" } else { "no" };
    let tools = if is_embed {
        "no"
    } else if caps.supports_tools {
        "yes"
    } else {
        "no"
    };
    let images = if caps.supports_vision {
        "yes"
    } else {
        "unknown"
    };
    json!({
        "id": model_id,
        "contextWindow": caps.context_window,
        "capabilitySet": {
            "chat": chat,
            "tools": tools,
            "embeddings": embeddings,
            "images": images,
            "structuredOutput": "unknown"
        }
    })
}

fn reject_extra_positionals(
    positionals: &[String],
    max_len: usize,
    cmd: &str,
) -> Option<(i32, String, String)> {
    if positionals.len() > max_len {
        Some((
            2,
            String::new(),
            format!(
                "champ: unexpected arguments for \"{cmd}\": {}\n",
                positionals[max_len..].join(" ")
            ),
        ))
    } else {
        None
    }
}

pub fn run_provider(argv: &[String]) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("");
    match sub {
        "list" => run_provider_list_args(argv),
        "add" => run_provider_add(argv),
        "edit" => run_provider_edit(argv),
        "remove" => run_provider_remove(argv),
        "test" => run_provider_test(argv),
        "discover" => run_provider_discover_args(argv),
        "onboard" => run_provider_onboard(argv),
        "" => (
            2,
            String::new(),
            "champ: missing subcommand for \"provider\" (expected: list, add, edit, remove, onboard, test, discover)\n"
                .into(),
        ),
        other => (
            2,
            String::new(),
            format!("champ: unknown provider subcommand \"{other}\"\n"),
        ),
    }
}

fn run_provider_list_args(argv: &[String]) -> (i32, String, String) {
    let (positionals, _) = match split_flags_and_positionals(argv) {
        Ok(v) => v,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    if let Some(err) = reject_extra_positionals(&positionals, 2, "provider list") {
        return err;
    }
    run_provider_list()
}

pub fn run_provider_list() -> (i32, String, String) {
    match read_providers_document() {
        Ok(doc) => {
            let endpoints = doc
                .get("endpoints")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if endpoints.is_empty() {
                return (
                    0,
                    "No endpoints configured. Run \"champ setup\" for local Ollama defaults.\n"
                        .into(),
                    String::new(),
                );
            }
            let mut out = String::new();
            for ep in endpoints {
                out.push_str(&format_endpoint_line(&ep, ""));
                out.push('\n');
            }
            (0, out, String::new())
        }
        Err(e) => (1, String::new(), format!("champ: {e}\n")),
    }
}

fn format_endpoint_line(ep: &Value, extra_flags: &str) -> String {
    let id = ep.get("id").and_then(|v| v.as_str()).unwrap_or("?");
    let name = ep.get("name").and_then(|v| v.as_str()).unwrap_or("?");
    let provider = ep.get("provider").and_then(|v| v.as_str()).unwrap_or("?");
    let base = ep
        .get("baseUrl")
        .and_then(|v| v.as_str())
        .unwrap_or("(default)");
    let mut flag_parts: Vec<&str> = Vec::new();
    if ep.get("isDefault").and_then(|v| v.as_bool()) == Some(true) {
        flag_parts.push("default");
    }
    if ep.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
        flag_parts.push("disabled");
    } else if ep.get("enabled").is_some() {
        flag_parts.push("enabled");
    }
    if !extra_flags.is_empty() {
        flag_parts.push(extra_flags);
    }
    let flags = flag_parts.join(",");
    let models_list: Vec<&str> = ep
        .get("models")
        .and_then(|m| m.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(|v| v.as_str()).or_else(|| m.as_str()))
                .collect()
        })
        .unwrap_or_default();
    if models_list.is_empty() {
        format!("{id}\t{name}\t{provider}\t{base}\t{flags}")
    } else {
        format!(
            "{id}\t{name}\t{provider}\t{base}\t{flags}\tmodels={}",
            models_list.join(",")
        )
    }
}

fn run_provider_add(argv: &[String]) -> (i32, String, String) {
    let (positionals, flags) = match split_flags_and_positionals(argv) {
        Ok(v) => v,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    let id = match positionals.get(2) {
        Some(s) if !s.is_empty() => s.clone(),
        _ => {
            return (
                2,
                String::new(),
                "champ: missing endpoint id for \"provider add\"\n".into(),
            );
        }
    };
    if positionals.len() > 3 {
        return (
            2,
            String::new(),
            format!(
                "champ: unexpected arguments for \"provider add\": {}\n",
                positionals[3..].join(" ")
            ),
        );
    }

    let provider = match flags
        .provider
        .as_deref()
        .map(normalize_provider)
        .transpose()
    {
        Ok(Some(p)) => p.to_string(),
        Ok(None) => "ollama".into(),
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };

    let base_url = flags
        .base_url
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_base_url(&provider).to_string());

    if provider == "openai-compatible" && base_url.is_empty() {
        return (
            2,
            String::new(),
            "champ: --base-url is required for openai-compatible providers\n".into(),
        );
    }

    let name = flags
        .name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| id.clone());

    let mut doc = match read_providers_document() {
        Ok(d) => d,
        Err(e) => return (1, String::new(), format!("champ: {e}\n")),
    };
    let endpoints = doc
        .as_object_mut()
        .and_then(|o| o.get_mut("endpoints"))
        .and_then(|v| v.as_array_mut());
    let Some(endpoints) = endpoints else {
        return (
            1,
            String::new(),
            "champ: invalid providers.json: missing endpoints array\n".into(),
        );
    };

    if endpoints
        .iter()
        .any(|e| e.get("id").and_then(|v| v.as_str()) == Some(id.as_str()))
    {
        return (
            1,
            String::new(),
            format!(
                "champ: endpoint \"{id}\" already exists; use `champ provider edit {id}` to modify it\n"
            ),
        );
    }

    let mut warnings = String::new();
    let credential = if let Some(env) = flags
        .api_key_env
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        json!({ "kind": "env", "name": env.trim() })
    } else if let Some(secret) = flags.api_key.as_deref().filter(|s| !s.trim().is_empty()) {
        let (cred, warn) = store_secret_in_keyring_or_env_ref(&id, secret.trim());
        if let Some(w) = warn {
            warnings.push_str(&format!("champ: {w}\n"));
        }
        cred
    } else {
        Value::Null
    };

    let mut models: Vec<Value> = Vec::new();
    if let Some(m) = flags.model.as_deref().filter(|m| !m.trim().is_empty()) {
        models.push(classify_discovered_model(&provider, m.trim()));
    }
    for m in &flags.add_models {
        let t = m.trim();
        if !t.is_empty()
            && !models
                .iter()
                .any(|x| x.get("id").and_then(|v| v.as_str()) == Some(t))
        {
            models.push(classify_discovered_model(&provider, t));
        }
    }

    let is_default = endpoints.is_empty();
    let endpoint = json!({
        "id": id,
        "name": name,
        "provider": provider,
        "baseUrl": base_url,
        "credential": credential,
        "enabled": flags.enabled.unwrap_or(true),
        "isDefault": is_default,
        "models": models,
    });
    endpoints.push(endpoint);

    if is_default {
        if let Some(assignments) = doc
            .as_object_mut()
            .and_then(|o| o.get_mut("assignments"))
            .and_then(|v| v.as_object_mut())
        {
            let model = flags
                .model
                .as_deref()
                .filter(|m| !m.is_empty())
                .or_else(|| flags.add_models.first().map(|s| s.as_str()))
                .unwrap_or("");
            assignments.insert(
                "default".into(),
                json!({ "endpointId": id, "model": model }),
            );
        }
    }

    match write_providers_document(&doc) {
        Ok(()) => (0, format!("Added endpoint {id}.\n"), warnings),
        Err(e) => (1, String::new(), format!("champ: {e}\n")),
    }
}

fn keyring_credential_id(credential: Option<&Value>) -> Option<String> {
    let cred = credential?;
    if cred.get("kind").and_then(|v| v.as_str()) != Some("keyring") {
        return None;
    }
    cred.get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn next_credential_id(ep_id: &str, existing_id: Option<&str>) -> String {
    let Some(old_id) = existing_id else {
        return ep_id.to_string();
    };
    loop {
        let candidate = format!("{ep_id}-{}", crate::security::random_hex(4));
        if candidate != old_id {
            return candidate;
        }
    }
}

fn run_provider_edit(argv: &[String]) -> (i32, String, String) {
    let (positionals, flags) = match split_flags_and_positionals(argv) {
        Ok(v) => v,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    let id = match positionals.get(2) {
        Some(s) if !s.is_empty() => s.clone(),
        _ => {
            return (
                2,
                String::new(),
                "champ: missing endpoint id for \"provider edit\"\n".into(),
            );
        }
    };
    if let Some(err) = reject_extra_positionals(&positionals, 3, "provider edit") {
        return err;
    }
    let mut doc = match read_providers_document() {
        Ok(d) => d,
        Err(e) => return (1, String::new(), format!("champ: {e}\n")),
    };
    let Some(endpoints) = doc
        .as_object_mut()
        .and_then(|o| o.get_mut("endpoints"))
        .and_then(|v| v.as_array_mut())
    else {
        return (
            1,
            String::new(),
            "champ: invalid providers.json: missing endpoints array\n".into(),
        );
    };
    let Some(idx) = find_endpoint_index(endpoints, &id) else {
        return (
            1,
            String::new(),
            format!("champ: endpoint \"{id}\" not found\n"),
        );
    };

    let ep = &mut endpoints[idx];
    let ep_id = ep
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or(&id)
        .to_string();

    if let Some(ref p_raw) = flags.provider {
        match normalize_provider(p_raw) {
            Ok(p) => {
                if let Some(obj) = ep.as_object_mut() {
                    obj.insert("provider".into(), json!(p));
                }
            }
            Err(e) => return (2, String::new(), format!("champ: {e}\n")),
        }
    }
    let effective_provider = ep
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("openai-compatible")
        .to_string();

    let mut warnings = String::new();
    let mut pending_keyring_delete: Option<String> = None;
    let mut created_keyring_id: Option<String> = None;
    if let Some(obj) = ep.as_object_mut() {
        if let Some(ref name) = flags.name {
            if !name.trim().is_empty() {
                obj.insert("name".into(), json!(name.trim()));
            }
        }
        if let Some(ref base_url) = flags.base_url {
            if !base_url.trim().is_empty() {
                obj.insert("baseUrl".into(), json!(base_url.trim()));
            }
        }
        if let Some(en) = flags.enabled {
            obj.insert("enabled".into(), json!(en));
        }
        if flags.clear_credential {
            pending_keyring_delete = keyring_credential_id(obj.get("credential"));
            obj.insert("credential".into(), Value::Null);
        } else if let Some(ref env) = flags.api_key_env {
            if !env.trim().is_empty() {
                obj.insert(
                    "credential".into(),
                    json!({ "kind": "env", "name": env.trim() }),
                );
            }
        } else if let Some(ref secret) = flags.api_key {
            if !secret.trim().is_empty() {
                let old_id = keyring_credential_id(obj.get("credential"));
                let new_id = next_credential_id(&ep_id, old_id.as_deref());
                let (cred, warn) = store_secret_in_keyring_or_env_ref(&new_id, secret.trim());
                if let Some(w) = warn {
                    warnings.push_str(&format!("champ: {w}\n"));
                }
                created_keyring_id = keyring_credential_id(Some(&cred));
                pending_keyring_delete = old_id;
                obj.insert("credential".into(), cred);
            }
        }

        let mut models = obj
            .get("models")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if let Some(ref m) = flags.model {
            let t = m.trim();
            if !t.is_empty() {
                models = vec![classify_discovered_model(&effective_provider, t)];
            }
        }
        for rem in &flags.remove_models {
            let rem_t = rem.trim();
            models.retain(|entry| {
                entry
                    .get("id")
                    .and_then(|v| v.as_str())
                    .or_else(|| entry.as_str())
                    != Some(rem_t)
            });
        }
        for add in &flags.add_models {
            let add_t = add.trim();
            if !add_t.is_empty()
                && !models.iter().any(|entry| {
                    entry
                        .get("id")
                        .and_then(|v| v.as_str())
                        .or_else(|| entry.as_str())
                        == Some(add_t)
                })
            {
                models.push(classify_discovered_model(&effective_provider, add_t));
            }
        }
        obj.insert("models".into(), Value::Array(models));
    }

    match write_providers_document(&doc) {
        Ok(()) => {
            if let Some(old_id) = pending_keyring_delete {
                if created_keyring_id.as_deref() != Some(old_id.as_str()) {
                    delete_keyring_secret(&old_id);
                }
            }
            (0, format!("Updated endpoint {ep_id}.\n"), warnings)
        }
        Err(e) => {
            if let Some(new_id) = created_keyring_id {
                delete_keyring_secret(&new_id);
            }
            (1, String::new(), format!("champ: {e}\n"))
        }
    }
}

fn run_provider_remove(argv: &[String]) -> (i32, String, String) {
    let (positionals, _) = match split_flags_and_positionals(argv) {
        Ok(v) => v,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    let id = match positionals.get(2) {
        Some(s) if !s.is_empty() => s.clone(),
        _ => {
            return (
                2,
                String::new(),
                "champ: missing endpoint id for \"provider remove\"\n".into(),
            );
        }
    };
    if let Some(err) = reject_extra_positionals(&positionals, 3, "provider remove") {
        return err;
    }
    let mut doc = match read_providers_document() {
        Ok(d) => d,
        Err(e) => return (1, String::new(), format!("champ: {e}\n")),
    };
    let idx = {
        let Some(endpoints) = doc.get("endpoints").and_then(|v| v.as_array()) else {
            return (
                1,
                String::new(),
                "champ: invalid providers.json: missing endpoints array\n".into(),
            );
        };
        match find_endpoint_index(endpoints, &id) {
            Some(i) => i,
            None => {
                return (
                    1,
                    String::new(),
                    format!("champ: endpoint \"{id}\" not found\n"),
                );
            }
        }
    };

    let Some(endpoints) = doc.get_mut("endpoints").and_then(|v| v.as_array_mut()) else {
        return (
            1,
            String::new(),
            "champ: invalid providers.json: missing endpoints array\n".into(),
        );
    };
    let removed = endpoints.remove(idx);
    let removed_id = removed
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or(&id)
        .to_string();
    let removed_name = removed
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(&removed_id)
        .to_string();
    let pending_keyring_delete = removed
        .get("credential")
        .and_then(|c| c.get("id"))
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let mut cleared_tasks: Vec<String> = Vec::new();
    if let Some(assign) = doc.get_mut("assignments").and_then(|v| v.as_object_mut()) {
        let keys: Vec<String> = assign
            .iter()
            .filter_map(|(k, v)| {
                if v.get("endpointId").and_then(|e| e.as_str()) == Some(removed_id.as_str()) {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect();
        for k in keys {
            assign.remove(&k);
            cleared_tasks.push(k);
        }
    }
    if let Some(pools) = doc.get_mut("pools").and_then(|v| v.as_array_mut()) {
        for pool in pools.iter_mut() {
            if let Some(ep_ids) = pool.get_mut("endpointIds").and_then(|v| v.as_array_mut()) {
                ep_ids.retain(|v| v.as_str() != Some(removed_id.as_str()));
            }
        }
    }
    if let Some(sel) = doc.get_mut("selection").and_then(|v| v.as_object_mut()) {
        if sel
            .get("pinned")
            .and_then(|p| p.get("endpointId"))
            .and_then(|v| v.as_str())
            == Some(removed_id.as_str())
        {
            sel.insert("pinned".into(), Value::Null);
        }
        if sel
            .get("scope")
            .and_then(|s| s.get("endpointId"))
            .and_then(|v| v.as_str())
            == Some(removed_id.as_str())
        {
            sel.insert(
                "scope".into(),
                json!({ "kind": "global", "allowCloud": false }),
            );
        }
    }

    match write_providers_document(&doc) {
        Ok(()) => {
            if let Some(cred_id) = pending_keyring_delete {
                delete_keyring_secret(&cred_id);
            }
            let note = if cleared_tasks.is_empty() {
                String::new()
            } else {
                format!(" Cleared assignments: {}.", cleared_tasks.join(", "))
            };
            (
                0,
                format!("Removed endpoint {removed_id} ({removed_name}).{note}\n"),
                String::new(),
            )
        }
        Err(e) => (1, String::new(), format!("champ: {e}\n")),
    }
}

fn run_provider_test(argv: &[String]) -> (i32, String, String) {
    let (positionals, flags) = match split_flags_and_positionals(argv) {
        Ok(v) => v,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    let id = match positionals.get(2) {
        Some(s) if !s.is_empty() => s.as_str(),
        _ => {
            return (
                2,
                String::new(),
                "champ: missing endpoint id for \"provider test\"\n".into(),
            );
        }
    };
    if let Some(err) = reject_extra_positionals(&positionals, 3, "provider test") {
        return err;
    }

    let doc = match read_providers_document() {
        Ok(d) => d,
        Err(e) => return (1, String::new(), format!("champ: {e}\n")),
    };
    let endpoints = doc
        .get("endpoints")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let Some(ep) = find_endpoint_index(&endpoints, id).and_then(|idx| endpoints.get(idx)) else {
        return (
            1,
            String::new(),
            format!("champ: endpoint \"{id}\" not found\n"),
        );
    };

    let provider = ep.get("provider").and_then(|v| v.as_str()).unwrap_or("");
    if normalize_provider(provider).is_err() {
        return (
            1,
            String::new(),
            format!("champ: provider type \"{provider}\" is not supported for test\n"),
        );
    }

    let secret = ep
        .get("credential")
        .filter(|c| !c.is_null())
        .and_then(resolve_credential_secret);

    let result = block_on(test_endpoint(
        ep,
        secret.as_deref(),
        flags.inference,
        flags.model.as_deref(),
    ));
    let ep_id = ep.get("id").and_then(|v| v.as_str()).unwrap_or(id);
    let ep_name = ep.get("name").and_then(|v| v.as_str()).unwrap_or(id);
    let phase = if flags.inference {
        "inference"
    } else {
        "connectivity+auth"
    };

    if !result.ok {
        return (
            1,
            String::new(),
            format!(
                "champ: test failed [{phase}] for {ep_id} ({ep_name}): {}\n",
                result.error.unwrap_or_else(|| "unreachable".into())
            ),
        );
    }
    let detail = result
        .detail
        .as_deref()
        .map(|d| format!(" — {d}"))
        .unwrap_or_default();
    (
        0,
        format!(
            "OK {ep_id} ({ep_name}) [{phase}] latency={}ms{detail}\n",
            result.latency_ms.unwrap_or(0)
        ),
        String::new(),
    )
}

#[derive(Debug)]
struct TestOutcome {
    ok: bool,
    latency_ms: Option<u64>,
    detail: Option<String>,
    error: Option<String>,
}

async fn test_endpoint(
    ep: &Value,
    secret: Option<&str>,
    inference: bool,
    model_override: Option<&str>,
) -> TestOutcome {
    let provider = ep.get("provider").and_then(|v| v.as_str()).unwrap_or("");
    let norm_prov = normalize_provider(provider).unwrap_or("openai-compatible");
    let base_url = ep
        .get("baseUrl")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_base_url(norm_prov));
    let client = match crate::tls::apply_tls_and_proxy(
        Client::builder().timeout(std::time::Duration::from_millis(REQUEST_TIMEOUT_MS)),
    )
    .and_then(|b| b.build().map_err(|e| e.to_string()))
    {
        Ok(c) => c,
        Err(e) => {
            return TestOutcome {
                ok: false,
                latency_ms: None,
                detail: None,
                error: Some(format!("TLS/proxy client error: {e}")),
            };
        }
    };
    let headers = auth_headers_for_provider(norm_prov, secret);
    let started = Instant::now();

    if inference {
        let model = model_override
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                ep.get("models")
                    .and_then(|m| m.as_array())
                    .and_then(|a| a.first())
                    .and_then(|m| m.get("id").and_then(|v| v.as_str()).or_else(|| m.as_str()))
            })
            .unwrap_or("");
        if model.is_empty() {
            return TestOutcome {
                ok: false,
                latency_ms: None,
                detail: None,
                error: Some("no model configured for inference smoke test".into()),
            };
        }
        let (url, body) = build_inference_request(norm_prov, base_url, model);
        let mut req = client
            .post(&url)
            .header("content-type", "application/json")
            .json(&body);
        for (k, v) in &headers {
            req = req.header(k, v);
        }
        return match req.send().await {
            Ok(res) => {
                let latency_ms = started.elapsed().as_millis() as u64;
                if res.status().is_success() {
                    TestOutcome {
                        ok: true,
                        latency_ms: Some(latency_ms),
                        detail: Some(format!("inference ok ({model})")),
                        error: None,
                    }
                } else {
                    TestOutcome {
                        ok: false,
                        latency_ms: Some(latency_ms),
                        detail: None,
                        error: Some(format!("HTTP {}", res.status())),
                    }
                }
            }
            Err(e) => TestOutcome {
                ok: false,
                latency_ms: None,
                detail: None,
                error: Some(e.to_string()),
            },
        };
    }

    let url = build_probe_url(base_url, norm_prov);
    match http_get_json_status(&client, &url, &headers).await {
        Ok((_, payload)) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            let count = match norm_prov {
                "ollama" => parse_ollama_tags(&payload).len(),
                "gemini" => parse_gemini_models(&payload).len(),
                _ => parse_openai_models(&payload).len(),
            };
            let detail = if count > 0 {
                format!("{count} model(s)")
            } else {
                "reachable".into()
            };
            TestOutcome {
                ok: true,
                latency_ms: Some(latency_ms),
                detail: Some(detail),
                error: None,
            }
        }
        Err((_, e)) => TestOutcome {
            ok: false,
            latency_ms: Some(started.elapsed().as_millis() as u64),
            detail: None,
            error: Some(e),
        },
    }
}

fn build_inference_request(provider: &str, base_url: &str, model: &str) -> (String, Value) {
    let trimmed = base_url.trim().trim_end_matches('/');
    match provider {
        "ollama" => {
            let base = trimmed.trim_end_matches("/v1");
            (
                format!("{base}/api/generate"),
                json!({
                    "model": model,
                    "prompt": "ping",
                    "stream": false,
                    "options": { "num_predict": 1 }
                }),
            )
        }
        "anthropic" => {
            let base = trimmed.trim_end_matches("/v1");
            (
                format!("{base}/v1/messages"),
                json!({
                    "model": model,
                    "max_tokens": 1,
                    "messages": [{ "role": "user", "content": "ping" }]
                }),
            )
        }
        "gemini" => {
            let base = trimmed.trim_end_matches("/v1beta");
            (
                format!("{base}/v1beta/models/{model}:generateContent"),
                json!({
                    "contents": [{ "parts": [{ "text": "ping" }] }],
                    "generationConfig": { "maxOutputTokens": 1 }
                }),
            )
        }
        _ => {
            let base = trimmed.trim_end_matches("/v1");
            (
                format!("{base}/v1/chat/completions"),
                json!({
                    "model": model,
                    "max_tokens": 1,
                    "stream": false,
                    "messages": [{ "role": "user", "content": "ping" }]
                }),
            )
        }
    }
}

#[derive(Debug, Clone)]
struct DiscoveredTarget {
    label: String,
    provider: &'static str,
    base_url: String,
}

const DISCOVER_TARGETS: &[(&str, &str, &str)] = &[
    ("ollama-local", "ollama", "http://127.0.0.1:11434"),
    ("ollama-localhost", "ollama", "http://localhost:11434"),
    ("lmstudio", "openai-compatible", "http://127.0.0.1:1234/v1"),
    ("vllm", "vllm", "http://127.0.0.1:8000/v1"),
    ("local-openai", "llamacpp", "http://127.0.0.1:8080/v1"),
];

fn run_provider_discover_args(argv: &[String]) -> (i32, String, String) {
    let (positionals, _) = match split_flags_and_positionals(argv) {
        Ok(v) => v,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    if let Some(err) = reject_extra_positionals(&positionals, 3, "provider discover") {
        return err;
    }
    if let Some(id) = positionals.get(2).filter(|s| !s.is_empty()) {
        return discover_registered_endpoint(id);
    }
    run_provider_discover()
}

fn discover_models_for_endpoint(ep: &Value) -> Result<Vec<Value>, String> {
    let provider = ep
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("openai-compatible");
    let norm_prov = normalize_provider(provider).unwrap_or("openai-compatible");
    let base_url = ep
        .get("baseUrl")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_base_url(norm_prov));
    let secret = ep
        .get("credential")
        .filter(|c| !c.is_null())
        .and_then(resolve_credential_secret);
    let headers = auth_headers_for_provider(norm_prov, secret.as_deref());
    let url = build_probe_url(base_url, norm_prov);
    let client = crate::tls::apply_tls_and_proxy(
        Client::builder().timeout(std::time::Duration::from_millis(REQUEST_TIMEOUT_MS)),
    )
    .and_then(|b| b.build().map_err(|e| e.to_string()))?;
    let (_, payload) =
        block_on(http_get_json_status(&client, &url, &headers)).map_err(|(_, e)| e)?;
    let ids = match norm_prov {
        "ollama" => parse_ollama_tags(&payload),
        "gemini" => parse_gemini_models(&payload),
        _ => parse_openai_models(&payload),
    };
    Ok(ids
        .into_iter()
        .map(|id| classify_discovered_model(norm_prov, &id))
        .collect())
}

pub fn discover_registered_endpoint(id: &str) -> (i32, String, String) {
    let mut doc = match read_providers_document() {
        Ok(d) => d,
        Err(e) => return (1, String::new(), format!("champ: {e}\n")),
    };
    let idx = {
        let Some(endpoints) = doc.get("endpoints").and_then(|v| v.as_array()) else {
            return (
                1,
                String::new(),
                "champ: invalid providers.json: missing endpoints array\n".into(),
            );
        };
        match find_endpoint_index(endpoints, id) {
            Some(i) => i,
            None => {
                return (
                    1,
                    String::new(),
                    format!("champ: endpoint \"{id}\" not found\n"),
                );
            }
        }
    };
    let ep_clone = doc["endpoints"][idx].clone();
    let ep_id = ep_clone
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or(id)
        .to_string();
    let ep_name = ep_clone
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(&ep_id)
        .to_string();
    let models = match discover_models_for_endpoint(&ep_clone) {
        Ok(m) => m,
        Err(e) => {
            return (
                1,
                String::new(),
                format!("champ: discover failed for {ep_id} ({ep_name}): {e}\n"),
            );
        }
    };
    if let Some(obj) = doc["endpoints"][idx].as_object_mut() {
        obj.insert("models".into(), Value::Array(models.clone()));
    }
    if let Err(e) = write_providers_document(&doc) {
        return (1, String::new(), format!("champ: {e}\n"));
    }
    if models.is_empty() {
        return (
            0,
            String::new(),
            format!("Warning: no models discovered for {ep_id} ({ep_name}).\n"),
        );
    }
    let mut out = String::new();
    for m in &models {
        if let Some(mid) = m.get("id").and_then(|v| v.as_str()) {
            out.push_str(&format!("{ep_id}/{mid}\n"));
        }
    }
    (0, out, String::new())
}

fn run_provider_discover() -> (i32, String, String) {
    let targets: Vec<DiscoveredTarget> = DISCOVER_TARGETS
        .iter()
        .map(|(label, provider, base)| DiscoveredTarget {
            label: (*label).into(),
            provider,
            base_url: (*base).into(),
        })
        .collect();

    let rows = block_on(probe_discover_targets(targets));
    if rows.is_empty() {
        return (
            0,
            "No local inference endpoints discovered.\n".into(),
            String::new(),
        );
    }
    let mut out = String::new();
    for row in rows {
        out.push_str(&row);
        out.push('\n');
    }
    (0, out, String::new())
}

async fn probe_discover_targets(targets: Vec<DiscoveredTarget>) -> Vec<String> {
    let client = match crate::tls::apply_tls_and_proxy(
        Client::builder().timeout(std::time::Duration::from_millis(REQUEST_TIMEOUT_MS)),
    )
    .and_then(|b| b.build().map_err(|e| e.to_string()))
    {
        Ok(c) => c,
        Err(e) => return vec![format!("TLS/proxy client error: {e}")],
    };
    let mut rows = Vec::new();
    for t in targets {
        let url = build_probe_url(&t.base_url, t.provider);
        let started = Instant::now();
        let outcome = http_get_json_status(&client, &url, &[]).await;
        let latency_ms = started.elapsed().as_millis();
        if let Ok((_, payload)) = outcome {
            let model_ids = if t.provider == "ollama" {
                parse_ollama_tags(&payload)
            } else {
                parse_openai_models(&payload)
            };
            let flags = format!("reachable,{}models,{}ms", model_ids.len(), latency_ms);
            let ep = json!({
                "id": format!("discover:{}", t.label),
                "name": format!("Discovered ({})", t.label),
                "provider": t.provider,
                "baseUrl": t.base_url,
                "enabled": true,
            });
            rows.push(format_endpoint_line(&ep, &flags));
        }
    }
    rows
}

#[derive(Debug, Clone)]
pub struct ProbeCandidateResult {
    pub protocol: &'static str,
    pub models: Vec<Value>,
    pub auth_required: bool,
    pub error: Option<String>,
}

pub fn onboarding_url_candidates(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("endpoint URL cannot be empty".into());
    }
    let has_explicit_scheme = trimmed.contains("://")
        || (!trimmed.starts_with('[') && {
            let authority = trimmed.split(['/', '?', '#']).next().unwrap_or(trimmed);
            if let Some((_, after_colon)) = authority.split_once(':') {
                after_colon.is_empty() || !after_colon.chars().all(|c| c.is_ascii_digit())
            } else {
                false
            }
        });
    let candidates = if has_explicit_scheme {
        vec![trimmed.to_string()]
    } else {
        let http_candidate = format!("http://{trimmed}");
        let probe =
            reqwest::Url::parse(&http_candidate).map_err(|_| "invalid endpoint URL".to_string())?;
        let probe_host = probe
            .host_str()
            .ok_or_else(|| "endpoint URL missing host".to_string())?
            .to_ascii_lowercase();
        let https_candidate = format!("https://{trimmed}");
        if is_private_or_loopback_host(&probe_host) {
            if matches!(probe.port(), Some(443 | 8443)) {
                vec![https_candidate, http_candidate]
            } else {
                vec![http_candidate, https_candidate]
            }
        } else {
            vec![https_candidate]
        }
    };
    let parsed =
        reqwest::Url::parse(&candidates[0]).map_err(|_| "invalid endpoint URL".to_string())?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err("endpoint URL must use http or https".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "endpoint URL missing host".to_string())?
        .to_ascii_lowercase();
    let clean_host = host.trim_matches(|c| c == '[' || c == ']');
    let is_disallowed_ip = clean_host
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| match ip {
            std::net::IpAddr::V4(v4) => v4.is_link_local() || v4.is_unspecified(),
            std::net::IpAddr::V6(v6) => {
                if let Some(v4) = v6.to_ipv4_mapped() {
                    v4.is_link_local() || v4.is_unspecified()
                } else {
                    v6.is_unspecified() || (v6.segments()[0] & 0xffc0) == 0xfe80
                }
            }
        });
    if clean_host == "metadata"
        || clean_host == "metadata.google.internal"
        || clean_host == "0.0.0.0"
        || clean_host.starts_with("169.254.")
        || is_disallowed_ip
    {
        return Err("metadata, unspecified, and link-local addresses are not allowed".into());
    }
    Ok(candidates)
}

pub fn validate_onboarding_url(raw: &str) -> Result<String, String> {
    let mut candidates = onboarding_url_candidates(raw)?;
    Ok(candidates.remove(0))
}

pub fn is_plain_http_public_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "http" {
        return false;
    }
    parsed
        .host_str()
        .is_some_and(|h| !is_private_or_loopback_host(h))
}

fn is_cgnat_v4(v4: std::net::Ipv4Addr) -> bool {
    let octets = v4.octets();
    octets[0] == 100 && (octets[1] & 0xc0) == 0x40
}

fn is_private_or_loopback_host(host: &str) -> bool {
    let clean = host
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    if let Ok(ip) = clean.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || is_cgnat_v4(v4),
            std::net::IpAddr::V6(v6) => {
                if let Some(v4) = v6.to_ipv4_mapped() {
                    v4.is_loopback() || v4.is_private() || is_cgnat_v4(v4)
                } else {
                    v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00
                }
            }
        };
    }
    clean == "localhost"
        || !clean.contains('.')
        || clean.ends_with(".localhost")
        || clean.ends_with(".local")
        || clean.ends_with(".lan")
        || clean.ends_with(".internal")
        || clean.ends_with(".svc")
        || clean.ends_with(".cluster.local")
        || clean.ends_with(".home")
}

fn probe_order_for_url(url: &str, explicit_provider: Option<&str>) -> Vec<&'static str> {
    if let Some(p) = explicit_provider {
        if let Ok(norm) = normalize_provider(p) {
            return vec![norm];
        }
    }
    let low = url.to_ascii_lowercase();
    if low.contains("anthropic") {
        return vec!["anthropic"];
    }
    if low.contains("generativelanguage") {
        return vec!["gemini"];
    }
    if low.contains("/v1") {
        return vec!["openai-compatible", "ollama"];
    }
    vec!["ollama", "openai-compatible"]
}

pub fn probe_endpoint_smart(
    base_url: &str,
    explicit_provider: Option<&str>,
    secret: Option<&str>,
) -> ProbeCandidateResult {
    let order = probe_order_for_url(base_url, explicit_provider);
    let client = match crate::tls::apply_tls_and_proxy(
        Client::builder().timeout(std::time::Duration::from_millis(REQUEST_TIMEOUT_MS)),
    )
    .and_then(|b| b.build().map_err(|e| e.to_string()))
    {
        Ok(c) => c,
        Err(e) => {
            return ProbeCandidateResult {
                protocol: order[0],
                models: Vec::new(),
                auth_required: false,
                error: Some(format!("TLS/proxy client error: {e}")),
            };
        }
    };
    let mut saw_auth = false;
    let mut auth_proto = order[0];
    let mut errors = Vec::new();

    for proto in order {
        let probe_url = build_probe_url(base_url, proto);
        let headers = auth_headers_for_provider(proto, secret);
        match block_on(http_get_json_status(&client, &probe_url, &headers)) {
            Ok((_, payload)) => {
                let ids = match proto {
                    "ollama" => parse_ollama_tags(&payload),
                    "gemini" => parse_gemini_models(&payload),
                    _ => parse_openai_models(&payload),
                };
                if !ids.is_empty() {
                    let classified: Vec<Value> = ids
                        .into_iter()
                        .map(|id| classify_discovered_model(proto, &id))
                        .collect();
                    return ProbeCandidateResult {
                        protocol: proto,
                        models: classified,
                        auth_required: false,
                        error: None,
                    };
                }
                errors.push(format!("{proto}: no models returned"));
            }
            Err((Some(401 | 403), msg)) => {
                saw_auth = true;
                auth_proto = proto;
                errors.push(format!("{proto}: {msg}"));
            }
            Err((_, msg)) => {
                errors.push(format!("{proto}: {msg}"));
            }
        }
    }

    ProbeCandidateResult {
        protocol: auth_proto,
        models: Vec::new(),
        auth_required: saw_auth,
        error: Some(errors.join("; ")),
    }
}

pub fn probe_onboarding_url(
    raw: &str,
    explicit_provider: Option<&str>,
    secret: Option<&str>,
) -> Result<(String, ProbeCandidateResult), String> {
    let candidates = onboarding_url_candidates(raw)?;
    let trimmed = raw.trim();
    let omitted_scheme = !trimmed.contains("://");
    let mut first_error: Option<ProbeCandidateResult> = None;

    for candidate in &candidates {
        let probe = probe_endpoint_smart(candidate, explicit_provider, secret);
        if !probe.models.is_empty() || probe.auth_required {
            return Ok((candidate.clone(), probe));
        }
        if first_error.is_none() {
            first_error = Some(probe);
        }
    }

    let primary = candidates[0].clone();
    let mut result = first_error.unwrap_or(ProbeCandidateResult {
        protocol: "openai-compatible",
        models: Vec::new(),
        auth_required: false,
        error: Some("no models discovered".into()),
    });
    if primary.starts_with("https://") {
        let base_err = result
            .error
            .unwrap_or_else(|| "no models discovered".into());
        let hint = if omitted_scheme && candidates.len() == 1 {
            format!(
                "{base_err} (if this is a plain-HTTP test endpoint, enter http://{trimmed} explicitly)"
            )
        } else {
            let http_alt = primary.replacen("https://", "http://", 1);
            format!("{base_err} (if this server uses plain HTTP, try {http_alt})")
        };
        result.error = Some(hint);
    }
    Ok((primary, result))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedOnboardingEndpoint {
    pub endpoint_id: String,
    pub name: String,
    pub protocol: String,
    pub base_url: String,
    pub selected_model: String,
    pub selected_desc: String,
    pub model_ids: Vec<String>,
}

pub fn pick_best_chat_model(classified_models: &[Value]) -> String {
    let is_yes = |m: &Value, key: &str| {
        m.get("capabilitySet")
            .and_then(|cs| cs.get(key))
            .and_then(|c| c.as_str())
            == Some("yes")
    };
    classified_models
        .iter()
        .find(|m| is_yes(m, "chat") && is_yes(m, "tools"))
        .or_else(|| classified_models.iter().find(|m| is_yes(m, "chat")))
        .or_else(|| classified_models.first())
        .and_then(|m| m.get("id").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string()
}

pub fn is_embed_only_model_value(m: &Value) -> bool {
    let is_yes = |key: &str| {
        m.get("capabilitySet")
            .and_then(|cs| cs.get(key))
            .and_then(|c| c.as_str())
            == Some("yes")
    };
    is_yes("embeddings") && !is_yes("chat") && !is_yes("tools")
}

/// Persist an already-probed endpoint and model selection to `providers.json`.
pub fn save_onboarded_endpoint(
    ep_id: &str,
    base_url: &str,
    protocol: &str,
    endpoint_name: Option<&str>,
    credential: Value,
    classified_models: &[Value],
    selected_model: Option<&str>,
) -> Result<SavedOnboardingEndpoint, String> {
    if classified_models.is_empty() {
        return Err("no models discovered for endpoint".into());
    }
    let model_ids: Vec<String> = classified_models
        .iter()
        .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(str::to_string))
        .collect();
    let best_chat_model = pick_best_chat_model(classified_models);
    let best_embed_model = classified_models
        .iter()
        .find(|m| {
            m.get("capabilitySet")
                .and_then(|cs| cs.get("embeddings"))
                .and_then(|c| c.as_str())
                == Some("yes")
        })
        .and_then(|m| m.get("id").and_then(|v| v.as_str()))
        .map(str::to_string);

    let chosen_specific = selected_model
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));

    if let Some(specific) = chosen_specific {
        if let Some(meta) = classified_models
            .iter()
            .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(specific))
        {
            if is_embed_only_model_value(meta) {
                return Err(format!(
                    "model '{specific}' is embeddings-only and cannot be selected as the primary chat model"
                ));
            }
        }
    }

    let mut doc = read_providers_document()?;
    let name = endpoint_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{protocol} endpoint"));
    let is_first = doc
        .get("endpoints")
        .and_then(|v| v.as_array())
        .is_none_or(|a| a.is_empty());

    let endpoint = json!({
        "id": ep_id,
        "name": name,
        "provider": protocol,
        "baseUrl": base_url,
        "credential": credential,
        "enabled": true,
        "isDefault": is_first,
        "models": classified_models,
    });
    if let Some(eps) = doc.get_mut("endpoints").and_then(|v| v.as_array_mut()) {
        eps.push(endpoint);
    }

    let (active_model, selected_desc) = match chosen_specific {
        None => {
            doc["routingMode"] = json!("auto");
            doc["selection"] = json!({
                "scope": { "kind": "endpoint", "endpointId": ep_id },
                "preference": "balanced",
                "pinned": null
            });
            if is_first && !best_chat_model.is_empty() {
                if let Some(assign) = doc.get_mut("assignments").and_then(|v| v.as_object_mut()) {
                    assign.insert(
                        "default".into(),
                        json!({ "endpointId": ep_id, "model": best_chat_model }),
                    );
                }
            }
            (
                best_chat_model.clone(),
                format!("Auto (best: {best_chat_model})"),
            )
        }
        Some(model_id) => {
            if let Some(assign) = doc.get_mut("assignments").and_then(|v| v.as_object_mut()) {
                assign.insert(
                    "default".into(),
                    json!({ "endpointId": ep_id, "model": model_id }),
                );
            }
            (model_id.to_string(), model_id.to_string())
        }
    };

    if let Some(ref em) = best_embed_model {
        if let Some(assign) = doc.get_mut("assignments").and_then(|v| v.as_object_mut()) {
            assign
                .entry("embedding".to_string())
                .or_insert_with(|| json!({ "endpointId": ep_id, "model": em }));
        }
    }

    write_providers_document(&doc)?;

    Ok(SavedOnboardingEndpoint {
        endpoint_id: ep_id.to_string(),
        name,
        protocol: protocol.to_string(),
        base_url: base_url.to_string(),
        selected_model: active_model,
        selected_desc,
        model_ids,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn onboard_endpoint_flow(
    url: &str,
    endpoint_name: Option<&str>,
    explicit_provider: Option<&str>,
    api_key: Option<&str>,
    api_key_env: Option<&str>,
    model_choice: Option<&str>,
    yes: bool,
    mut reader: Option<&mut dyn BufRead>,
    mut writer: Option<&mut dyn Write>,
) -> (i32, String, String) {
    let ep_id = format!("ep_{}", crate::security::random_hex(4));
    let mut active_env_name = api_key_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut active_raw_key = api_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let initial_secret = active_raw_key.clone().or_else(|| {
        active_env_name
            .as_deref()
            .and_then(|v| std::env::var(v).ok())
            .filter(|s| !s.trim().is_empty())
    });

    let (base_url, mut probe) =
        match probe_onboarding_url(url, explicit_provider, initial_secret.as_deref()) {
            Ok(res) => res,
            Err(e) => return (2, String::new(), format!("champ: {e}\n")),
        };
    let mut warnings = String::new();

    if probe.auth_required && initial_secret.is_none() {
        if let Some(rdr) = reader.as_deref_mut() {
            if let Some(w) = writer.as_deref_mut() {
                let _ = write!(
                    w,
                    "Endpoint requires authentication (HTTP 401/403). Enter API key or env:VAR_NAME: "
                );
                let _ = w.flush();
            }
            let mut input = String::new();
            if rdr.read_line(&mut input).is_ok() {
                let trimmed = input.trim();
                if let Some(env_var) = trimmed.strip_prefix("env:") {
                    let var = env_var.trim();
                    if !var.is_empty() {
                        active_env_name = Some(var.to_string());
                    }
                } else if !trimmed.is_empty() {
                    active_raw_key = Some(trimmed.to_string());
                }
            }
            let retry_secret = active_raw_key.clone().or_else(|| {
                active_env_name
                    .as_deref()
                    .and_then(|v| std::env::var(v).ok())
                    .filter(|s| !s.trim().is_empty())
            });
            if retry_secret.is_some() {
                probe = probe_endpoint_smart(
                    &base_url,
                    explicit_provider.or(Some(probe.protocol)),
                    retry_secret.as_deref(),
                );
            }
        } else if !yes {
            return (
                1,
                String::new(),
                "champ: endpoint requires authentication (HTTP 401/403); pass --api-key-env <VAR> or --api-key <KEY>\n".into(),
            );
        }
    }

    if probe.models.is_empty() {
        return (
            1,
            String::new(),
            format!(
                "champ: onboarding failed for {base_url}: {}\n",
                probe.error.unwrap_or_else(|| "no models discovered".into())
            ),
        );
    }

    let credential = if let Some(ref env_var) = active_env_name {
        json!({ "kind": "env", "name": env_var })
    } else if let Some(ref secret) = active_raw_key {
        let (cred, warn) = store_secret_in_keyring_or_env_ref(&ep_id, secret);
        if let Some(w) = warn {
            warnings.push_str(&format!("champ: {w}\n"));
        }
        cred
    } else {
        Value::Null
    };

    let model_ids: Vec<String> = probe
        .models
        .iter()
        .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(str::to_string))
        .collect();
    let best_chat_model = pick_best_chat_model(&probe.models);

    let selected_choice: Option<String> =
        if let Some(m) = model_choice.filter(|s| !s.trim().is_empty()) {
            if m.eq_ignore_ascii_case("auto") {
                None
            } else {
                Some(m.trim().to_string())
            }
        } else if yes {
            None
        } else if let Some(rdr) = reader {
            if let Some(w) = writer {
                let _ = writeln!(w, "Discovered {} model(s):", model_ids.len());
                let _ = writeln!(w, "  [0] Auto (SmartRoute)");
                for (i, m) in probe.models.iter().enumerate() {
                    let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                    let chat = m
                        .get("capabilitySet")
                        .and_then(|c| c.get("chat"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let tools = m
                        .get("capabilitySet")
                        .and_then(|c| c.get("tools"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let emb = m
                        .get("capabilitySet")
                        .and_then(|c| c.get("embeddings"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("?");
                    let _ = writeln!(
                        w,
                        "  [{}] {} (chat={}, tools={}, embed={})",
                        i + 1,
                        id,
                        chat,
                        tools,
                        emb
                    );
                }
                let _ = write!(w, "Select model [0 for Auto]: ");
                let _ = w.flush();
            }
            let mut choice = String::new();
            if rdr.read_line(&mut choice).is_ok() {
                let t = choice.trim();
                if t.is_empty() || t == "0" || t.eq_ignore_ascii_case("auto") {
                    None
                } else if let Ok(num) = t.parse::<usize>() {
                    if (1..=model_ids.len()).contains(&num) {
                        Some(model_ids[num - 1].clone())
                    } else {
                        Some(best_chat_model.clone())
                    }
                } else {
                    Some(t.to_string())
                }
            } else {
                None
            }
        } else {
            None
        };

    let saved = match save_onboarded_endpoint(
        &ep_id,
        &base_url,
        probe.protocol,
        endpoint_name,
        credential,
        &probe.models,
        selected_choice.as_deref(),
    ) {
        Ok(s) => s,
        Err(e) => return (1, String::new(), format!("champ: {e}\n")),
    };

    let mut out = format!(
        "Detected {}; saved {} ({}) with {} model(s); selected {}.\n",
        saved.protocol,
        saved.endpoint_id,
        saved.name,
        saved.model_ids.len(),
        saved.selected_desc
    );
    for mid in &saved.model_ids {
        out.push_str(&format!("{}/{mid}\n", saved.endpoint_id));
    }
    (0, out, warnings)
}

fn run_provider_onboard(argv: &[String]) -> (i32, String, String) {
    let (positionals, flags) = match split_flags_and_positionals(argv) {
        Ok(v) => v,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    if let Some(err) = reject_extra_positionals(&positionals, 3, "provider onboard") {
        return err;
    }
    let url = positionals
        .get(2)
        .cloned()
        .or_else(|| flags.base_url.clone())
        .unwrap_or_default();
    if url.trim().is_empty() {
        return (
            2,
            String::new(),
            "champ: missing URL for \"provider onboard\"\n".into(),
        );
    }
    let name = flags.endpoint.as_deref().or(flags.name.as_deref());
    let interactive = !flags.yes && io::stdin().is_terminal();
    if interactive {
        let stdin = io::stdin();
        let mut reader = stdin.lock();
        let mut stderr = io::stderr();
        onboard_endpoint_flow(
            &url,
            name,
            flags.provider.as_deref(),
            flags.api_key.as_deref(),
            flags.api_key_env.as_deref(),
            flags.model.as_deref(),
            flags.yes,
            Some(&mut reader),
            Some(&mut stderr),
        )
    } else {
        onboard_endpoint_flow(
            &url,
            name,
            flags.provider.as_deref(),
            flags.api_key.as_deref(),
            flags.api_key_env.as_deref(),
            flags.model.as_deref(),
            flags.yes,
            None,
            None,
        )
    }
}

pub fn run_models(argv: &[String]) -> (i32, String, String) {
    let (positionals, flags) = match split_flags_and_positionals(argv) {
        Ok(v) => v,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    let sub = positionals.get(1).map(|s| s.as_str());
    let force_refresh = match sub {
        None => false,
        Some("refresh") if positionals.len() == 2 => true,
        Some(other) => {
            return (
                2,
                String::new(),
                format!("champ: unknown models subcommand \"{other}\"\n"),
            );
        }
    };

    let mut doc = match read_providers_document() {
        Ok(d) => d,
        Err(e) => return (1, String::new(), format!("champ: {e}\n")),
    };
    let endpoints = doc
        .get("endpoints")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let target_indices: Vec<usize> = if let Some(ref ep_filter) = flags.endpoint {
        match find_endpoint_index(&endpoints, ep_filter) {
            Some(idx) => vec![idx],
            None => {
                return (
                    1,
                    String::new(),
                    format!("champ: endpoint \"{ep_filter}\" not found\n"),
                );
            }
        }
    } else {
        endpoints
            .iter()
            .enumerate()
            .filter(|(_, ep)| ep.get("enabled").and_then(|v| v.as_bool()) != Some(false))
            .map(|(idx, _)| idx)
            .collect()
    };

    if target_indices.is_empty() {
        return (
            0,
            String::new(),
            "Warning: no enabled endpoints configured. Run \"champ setup\" first.\n".into(),
        );
    }

    let mut out = String::new();
    let mut err = String::new();

    if flags.details {
        let sel = doc.get("selection");
        let scope_kind = sel
            .and_then(|s| s.get("scope"))
            .and_then(|sc| sc.get("kind"))
            .and_then(|v| v.as_str())
            .unwrap_or("endpoint");
        let pref = sel
            .and_then(|s| s.get("preference"))
            .and_then(|v| v.as_str())
            .unwrap_or("balanced");
        let pinned = sel
            .and_then(|s| s.get("pinned"))
            .and_then(|p| p.as_object())
            .and_then(|p| {
                Some(format!(
                    "{}/{}",
                    p.get("endpointId")?.as_str()?,
                    p.get("modelId")?.as_str()?
                ))
            })
            .unwrap_or_else(|| "no".into());
        out.push_str(&format!(
            "Selection: scope={scope_kind} pinned={pinned} preference={pref}\n"
        ));
        if let Some(pools) = doc.get("pools").and_then(|v| v.as_array()) {
            for pool in pools {
                let pid = pool.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                let ids: Vec<&str> = pool
                    .get("endpointIds")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
                    .unwrap_or_default();
                out.push_str(&format!(
                    "Pool: {pid} endpoints={}\n",
                    if ids.is_empty() {
                        "none".into()
                    } else {
                        ids.join(",")
                    }
                ));
            }
        }
    }

    let mut dirty = false;
    for idx in target_indices {
        let ep = doc["endpoints"][idx].clone();
        let ep_id = ep.get("id").and_then(|v| v.as_str()).unwrap_or("?");
        let ep_name = ep.get("name").and_then(|v| v.as_str()).unwrap_or(ep_id);
        let existing_models = ep
            .get("models")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let models = if force_refresh || existing_models.is_empty() {
            match discover_models_for_endpoint(&ep) {
                Ok(discovered) => {
                    if let Some(obj) = doc["endpoints"][idx].as_object_mut() {
                        obj.insert("models".into(), Value::Array(discovered.clone()));
                    }
                    dirty = true;
                    discovered
                }
                Err(_) => existing_models,
            }
        } else {
            existing_models
        };
        if models.is_empty() {
            err.push_str(&format!(
                "Warning: no models available for {ep_id} ({ep_name}); endpoint may be unreachable.\n"
            ));
            continue;
        }
        for m in models {
            let mid = m
                .get("id")
                .and_then(|v| v.as_str())
                .or_else(|| m.as_str())
                .unwrap_or("");
            if mid.is_empty() {
                continue;
            }
            if !flags.details {
                out.push_str(&format!("{ep_id}/{mid}\n"));
            } else {
                let ctx = m
                    .get("contextWindow")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "not-probed".into());
                let chat = m
                    .get("capabilitySet")
                    .and_then(|c| c.get("chat"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let tools = m
                    .get("capabilitySet")
                    .and_then(|c| c.get("tools"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let emb = m
                    .get("capabilitySet")
                    .and_then(|c| c.get("embeddings"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                out.push_str(&format!(
                    "{ep_id}/{mid}\tname={ep_name}\tctx={ctx}\tchat={chat},tools={tools},embed={emb}\n"
                ));
            }
        }
    }
    if dirty {
        let _ = write_providers_document(&doc);
    }
    (0, out, err)
}

fn split_endpoint_and_model(spec: &str) -> Result<(&str, &str), String> {
    let Some((ep, model)) = spec.split_once('/') else {
        return Err("expected <endpoint-id>/<model> (e.g. ep_1234/qwen2.5-coder)".into());
    };
    let ep = ep.trim();
    let model = model.trim();
    if ep.is_empty() || model.is_empty() {
        return Err("expected <endpoint-id>/<model> (e.g. ep_1234/qwen2.5-coder)".into());
    }
    Ok((ep, model))
}

pub fn run_model(workspace: &Path, argv: &[String]) -> (i32, String, String) {
    let (positionals, flags) = match split_flags_and_positionals(argv) {
        Ok(v) => v,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    let sub = positionals.get(1).map(|s| s.as_str()).unwrap_or("");
    let mut doc = match read_providers_document() {
        Ok(d) => d,
        Err(e) => return (1, String::new(), format!("champ: {e}\n")),
    };
    let endpoints = doc
        .get("endpoints")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    match sub {
        "use" => {
            if let Some(err) = reject_extra_positionals(&positionals, 3, "model use") {
                return err;
            }
            let Some(spec) = positionals.get(2) else {
                return (
                    2,
                    String::new(),
                    "champ: missing <endpoint-id>/<model> for \"model use\"\n".into(),
                );
            };
            let (ep_ref, model) = match split_endpoint_and_model(spec) {
                Ok(v) => v,
                Err(e) => return (2, String::new(), format!("champ: {e}\n")),
            };
            let Some(idx) = find_endpoint_index(&endpoints, ep_ref) else {
                return (
                    1,
                    String::new(),
                    format!("champ: endpoint \"{ep_ref}\" not found\n"),
                );
            };
            let target_id = endpoints[idx]
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or(ep_ref)
                .to_string();
            if flags.workspace {
                let target_path = workspace.join(".champ").join("provider.json");
                let body = json!({ "endpoint": target_id, "model": model });
                let text = serde_json::to_string_pretty(&body).unwrap_or_default() + "\n";
                return match crate::security::write_atomic_secure(
                    &target_path,
                    text.as_bytes(),
                    false,
                ) {
                    Ok(()) => (
                        0,
                        format!(
                            "Saved workspace reference {target_id}/{model} to {}\n",
                            target_path.display()
                        ),
                        String::new(),
                    ),
                    Err(e) => (1, String::new(), format!("champ: {e}\n")),
                };
            }
            if doc.get("assignments").and_then(|v| v.as_object()).is_none() {
                doc["assignments"] = json!({});
            }
            doc["assignments"]["default"] = json!({ "endpointId": target_id, "model": model });
            match write_providers_document(&doc) {
                Ok(()) => (
                    0,
                    format!("Default model set to {target_id}/{model}\n"),
                    String::new(),
                ),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "assign" => {
            if let Some(err) = reject_extra_positionals(&positionals, 4, "model assign") {
                return err;
            }
            let task = positionals.get(2).map(|s| s.as_str()).unwrap_or("");
            if !matches!(
                task,
                "default" | "coding" | "chat" | "completion" | "embedding"
            ) {
                return (
                    2,
                    String::new(),
                    "champ: expected task name for \"model assign\": default, coding, chat, completion, or embedding\n".into(),
                );
            }
            let Some(spec) = positionals.get(3) else {
                return (
                    2,
                    String::new(),
                    "champ: missing <endpoint-id>/<model> for \"model assign\"\n".into(),
                );
            };
            let (ep_ref, model) = match split_endpoint_and_model(spec) {
                Ok(v) => v,
                Err(e) => return (2, String::new(), format!("champ: {e}\n")),
            };
            let Some(idx) = find_endpoint_index(&endpoints, ep_ref) else {
                return (
                    1,
                    String::new(),
                    format!("champ: endpoint \"{ep_ref}\" not found\n"),
                );
            };
            let target_id = endpoints[idx]
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or(ep_ref)
                .to_string();
            if doc.get("assignments").and_then(|v| v.as_object()).is_none() {
                doc["assignments"] = json!({});
            }
            doc["assignments"][task] = json!({ "endpointId": target_id, "model": model });
            match write_providers_document(&doc) {
                Ok(()) => (
                    0,
                    format!("Task \"{task}\" assigned to {target_id}/{model}\n"),
                    String::new(),
                ),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "smart" => {
            if let Some(err) = reject_extra_positionals(&positionals, 2, "model smart") {
                return err;
            }
            let cur_sel = doc.get("selection").cloned().unwrap_or_else(|| json!({}));
            let scope = cur_sel.get("scope").cloned().unwrap_or_else(|| {
                if let Some(ep_id) = endpoints
                    .iter()
                    .find(|e| {
                        e.get("enabled").and_then(|v| v.as_bool()) != Some(false)
                            && e.get("isDefault").and_then(|v| v.as_bool()) == Some(true)
                    })
                    .or_else(|| {
                        endpoints
                            .iter()
                            .find(|e| e.get("enabled").and_then(|v| v.as_bool()) != Some(false))
                    })
                    .and_then(|e| e.get("id").and_then(|v| v.as_str()))
                {
                    json!({ "kind": "endpoint", "endpointId": ep_id })
                } else {
                    json!({ "kind": "global", "allowCloud": false })
                }
            });
            let pref = flags
                .preference
                .as_deref()
                .or_else(|| cur_sel.get("preference").and_then(|v| v.as_str()))
                .unwrap_or("balanced")
                .to_string();
            let mut next_sel = json!({
                "scope": scope,
                "preference": pref,
                "pinned": null
            });
            if let Some(failover) = cur_sel.get("failover") {
                next_sel["failover"] = failover.clone();
            }
            let scope_kind = next_sel["scope"]["kind"].as_str().unwrap_or("global").to_string();
            doc["routingMode"] = json!("auto");
            doc["selection"] = next_sel;
            match write_providers_document(&doc) {
                Ok(()) => (
                    0,
                    format!("SmartRoute enabled in {scope_kind} scope with {pref} preference.\n"),
                    String::new(),
                ),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "scope" => {
            let scope_kind = positionals.get(2).map(|s| s.as_str()).unwrap_or("");
            let scope_val = match scope_kind {
                "endpoint" => {
                    if let Some(err) =
                        reject_extra_positionals(&positionals, 4, "model scope endpoint")
                    {
                        return err;
                    }
                    let Some(id) = positionals.get(3) else {
                        return (
                            2,
                            String::new(),
                            "champ: missing id for \"model scope endpoint\"\n".into(),
                        );
                    };
                    let Some(idx) = find_endpoint_index(&endpoints, id) else {
                        return (
                            1,
                            String::new(),
                            format!("champ: endpoint \"{id}\" not found\n"),
                        );
                    };
                    let target_id = endpoints[idx]
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or(id);
                    json!({ "kind": "endpoint", "endpointId": target_id })
                }
                "pool" => {
                    if let Some(err) = reject_extra_positionals(&positionals, 4, "model scope pool")
                    {
                        return err;
                    }
                    let Some(id) = positionals.get(3) else {
                        return (
                            2,
                            String::new(),
                            "champ: missing id for \"model scope pool\"\n".into(),
                        );
                    };
                    let pools = doc
                        .get("pools")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let Some(pool) = pools.iter().find(|p| {
                        p.get("id").and_then(|v| v.as_str()) == Some(id.as_str())
                            || p.get("name").and_then(|v| v.as_str()) == Some(id.as_str())
                    }) else {
                        return (
                            1,
                            String::new(),
                            format!("champ: endpoint pool \"{id}\" not found\n"),
                        );
                    };
                    let pool_id = pool.get("id").and_then(|v| v.as_str()).unwrap_or(id);
                    json!({ "kind": "pool", "poolId": pool_id })
                }
                "global" => {
                    if let Some(err) =
                        reject_extra_positionals(&positionals, 3, "model scope global")
                    {
                        return err;
                    }
                    json!({ "kind": "global", "allowCloud": flags.allow_cloud })
                }
                _ => {
                    return (
                        2,
                        String::new(),
                        "champ: expected scope for \"model scope\": endpoint, pool or global\n"
                            .into(),
                    );
                }
            };
            let cur_sel = doc.get("selection").cloned().unwrap_or_else(|| json!({}));
            let pref = flags
                .preference
                .as_deref()
                .or_else(|| cur_sel.get("preference").and_then(|v| v.as_str()))
                .unwrap_or("balanced")
                .to_string();
            let mut next_sel = json!({
                "scope": scope_val,
                "preference": pref,
                "pinned": null
            });
            if let Some(failover) = cur_sel.get("failover") {
                next_sel["failover"] = failover.clone();
            }
            doc["selection"] = next_sel;
            match write_providers_document(&doc) {
                Ok(()) => (
                    0,
                    format!("Routing scope set to {scope_kind} (preference={pref}).\n"),
                    String::new(),
                ),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "pool" => {
            let action = positionals.get(2).map(|s| s.as_str()).unwrap_or("");
            match action {
                "add" => {
                    if let Some(err) = reject_extra_positionals(&positionals, 5, "model pool add") {
                        return err;
                    }
                    let Some(pool_name) = positionals.get(3).filter(|s| !s.is_empty()) else {
                        return (
                            2,
                            String::new(),
                            "champ: expected \"model pool add <name> <endpoint-id,...>\"\n".into(),
                        );
                    };
                    let Some(ids_raw) = positionals.get(4).filter(|s| !s.is_empty()) else {
                        return (
                            2,
                            String::new(),
                            "champ: expected \"model pool add <name> <endpoint-id,...>\"\n".into(),
                        );
                    };
                    let mut ep_ids = Vec::new();
                    for raw_id in ids_raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        let Some(idx) = find_endpoint_index(&endpoints, raw_id) else {
                            return (
                                1,
                                String::new(),
                                format!("champ: endpoint \"{raw_id}\" not found\n"),
                            );
                        };
                        let eid = endpoints[idx]
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or(raw_id)
                            .to_string();
                        ep_ids.push(eid);
                    }
                    let pool_id = format!("pool_{}", crate::security::random_hex(4));
                    let mut routing = serde_json::Map::new();
                    if let Some(ref pref) = flags.preference {
                        routing.insert("preference".into(), json!(pref));
                    }
                    if flags.allow_cloud {
                        routing.insert("allowCloud".into(), json!(true));
                    }
                    let mut pool_obj = json!({
                        "id": pool_id,
                        "name": pool_name,
                        "endpointIds": ep_ids,
                    });
                    if !routing.is_empty() {
                        pool_obj["routing"] = Value::Object(routing);
                    }
                    if doc.get("pools").and_then(|v| v.as_array()).is_none() {
                        doc["pools"] = json!([]);
                    }
                    let Some(pools) = doc.get_mut("pools").and_then(|v| v.as_array_mut()) else {
                        return (
                            1,
                            String::new(),
                            "champ: invalid providers.json: pools is not an array\n".into(),
                        );
                    };
                    pools.push(pool_obj);
                    let count = ep_ids.len();
                    match write_providers_document(&doc) {
                        Ok(()) => (
                            0,
                            format!(
                                "Pool {pool_id} ({pool_name}) created with {count} endpoint(s).\n"
                            ),
                            String::new(),
                        ),
                        Err(e) => (1, String::new(), format!("champ: {e}\n")),
                    }
                }
                "remove" => {
                    if let Some(err) =
                        reject_extra_positionals(&positionals, 4, "model pool remove")
                    {
                        return err;
                    }
                    let Some(id) = positionals.get(3).filter(|s| !s.is_empty()) else {
                        return (
                            2,
                            String::new(),
                            "champ: missing id for \"model pool remove\"\n".into(),
                        );
                    };
                    let Some(pools) = doc.get_mut("pools").and_then(|v| v.as_array_mut()) else {
                        return (1, String::new(), format!("champ: pool \"{id}\" not found\n"));
                    };
                    let before = pools.len();
                    pools.retain(|p| {
                        p.get("id").and_then(|v| v.as_str()) != Some(id.as_str())
                            && p.get("name").and_then(|v| v.as_str()) != Some(id.as_str())
                    });
                    if pools.len() == before {
                        return (1, String::new(), format!("champ: pool \"{id}\" not found\n"));
                    }
                    match write_providers_document(&doc) {
                        Ok(()) => (0, format!("Pool {id} removed.\n"), String::new()),
                        Err(e) => (1, String::new(), format!("champ: {e}\n")),
                    }
                }
                _ => (
                    2,
                    String::new(),
                    format!("champ: unknown model pool action \"{action}\"\n"),
                ),
            }
        }
        "failover" => {
            if let Some(err) = reject_extra_positionals(&positionals, 3, "model failover") {
                return err;
            }
            let mode = positionals.get(2).map(|s| s.as_str()).unwrap_or("");
            if mode != "on" && mode != "off" {
                return (
                    2,
                    String::new(),
                    "champ: expected \"model failover <on|off>\"\n".into(),
                );
            }
            let enabled = mode == "on";
            let cur_sel = doc.get("selection").cloned().unwrap_or_else(|| json!({}));
            let scope = cur_sel.get("scope").cloned().unwrap_or_else(|| {
                json!({ "kind": "global", "allowCloud": false })
            });
            let pref = cur_sel
                .get("preference")
                .and_then(|v| v.as_str())
                .unwrap_or("balanced");
            let mut next_sel = json!({
                "scope": scope,
                "preference": pref,
                "pinned": cur_sel.get("pinned").cloned().unwrap_or(Value::Null),
            });
            let attempts = flags
                .max_attempts
                .or_else(|| {
                    cur_sel
                        .get("failover")
                        .and_then(|f| f.get("maxAttempts"))
                        .and_then(|v| v.as_u64())
                        .map(|n| n as u32)
                })
                .unwrap_or(1);
            if enabled {
                next_sel["failover"] = json!({ "enabled": true, "maxAttempts": attempts });
            }
            doc["selection"] = next_sel;
            match write_providers_document(&doc) {
                Ok(()) => (
                    0,
                    if enabled {
                        format!("Safe failover enabled (max {attempts} retry attempt(s)).\n")
                    } else {
                        "Safe failover disabled.\n".into()
                    },
                    String::new(),
                ),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "add" => {
            if let Some(err) = reject_extra_positionals(&positionals, 3, "model add") {
                return err;
            }
            let Some(spec) = positionals.get(2) else {
                return (
                    2,
                    String::new(),
                    "champ: missing <endpoint-id>/<model> for \"model add\"\n".into(),
                );
            };
            let (ep_ref, model) = match split_endpoint_and_model(spec) {
                Ok(v) => v,
                Err(e) => return (2, String::new(), format!("champ: {e}\n")),
            };
            match add_model_to_endpoint(ep_ref, model) {
                Ok(entry) => {
                    let id = entry.get("id").and_then(|v| v.as_str()).unwrap_or(model);
                    (
                        0,
                        format!("Added model {ep_ref}/{id}.\n"),
                        String::new(),
                    )
                }
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "edit" | "rename" => {
            if let Some(err) = reject_extra_positionals(&positionals, 4, "model edit") {
                return err;
            }
            let Some(spec) = positionals.get(2) else {
                return (
                    2,
                    String::new(),
                    "champ: missing <endpoint-id>/<old-model> for \"model edit\"\n".into(),
                );
            };
            let Some(new_model) = positionals.get(3) else {
                return (
                    2,
                    String::new(),
                    "champ: missing <new-model> for \"model edit\"\n".into(),
                );
            };
            let (ep_ref, old_model) = match split_endpoint_and_model(spec) {
                Ok(v) => v,
                Err(e) => return (2, String::new(), format!("champ: {e}\n")),
            };
            match edit_model_in_endpoint(ep_ref, old_model, new_model) {
                Ok(entry) => {
                    let id = entry
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or(new_model);
                    (
                        0,
                        format!("Updated model {ep_ref}/{old_model} -> {id}.\n"),
                        String::new(),
                    )
                }
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        "remove" | "rm" => {
            if let Some(err) = reject_extra_positionals(&positionals, 3, "model remove") {
                return err;
            }
            let Some(spec) = positionals.get(2) else {
                return (
                    2,
                    String::new(),
                    "champ: missing <endpoint-id>/<model> for \"model remove\"\n".into(),
                );
            };
            let (ep_ref, model) = match split_endpoint_and_model(spec) {
                Ok(v) => v,
                Err(e) => return (2, String::new(), format!("champ: {e}\n")),
            };
            match remove_model_from_endpoint(ep_ref, model) {
                Ok(()) => (
                    0,
                    format!("Removed model {ep_ref}/{model}.\n"),
                    String::new(),
                ),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        other => (
            2,
            String::new(),
            format!(
                "champ: unknown model subcommand \"{other}\" (expected: use, assign, smart, scope, pool, failover, add, edit, remove)\n"
            ),
        ),
    }
}

/// Summary row for a model inside an endpoint's catalogue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointModelEntry {
    pub id: String,
    pub caps: Vec<String>,
    pub context_window: Option<u64>,
    pub is_active: bool,
}

const MAX_MODEL_ID_LEN: usize = 256;

/// Validate a model identifier before adding or renaming it in config.
pub fn validate_model_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Model identifier cannot be empty.".into());
    }
    if trimmed.len() > MAX_MODEL_ID_LEN {
        return Err(format!(
            "Model identifier exceeds maximum length of {MAX_MODEL_ID_LEN} characters."
        ));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Model identifier cannot contain whitespace or control characters.".into());
    }
    if trimmed.starts_with('/') || trimmed.ends_with('/') {
        return Err("Model identifier cannot start or end with '/'.".into());
    }
    Ok(trimmed.to_string())
}

fn entry_model_id(entry: &Value) -> Option<&str> {
    entry
        .get("id")
        .and_then(|v| v.as_str())
        .or_else(|| entry.as_str())
}

fn active_assignment_roles_for(doc: &Value, endpoint_id: &str, model_id: &str) -> Vec<String> {
    let mut roles = Vec::new();
    if let Some(assignments) = doc.get("assignments").and_then(|v| v.as_object()) {
        for (role, target) in assignments {
            let ep = target.get("endpointId").and_then(|v| v.as_str());
            let m = target.get("model").and_then(|v| v.as_str());
            if ep == Some(endpoint_id) && m == Some(model_id) {
                roles.push(role.clone());
            }
        }
    }
    roles.sort();
    roles
}

/// List models configured on a given endpoint along with capabilities and active status.
pub fn list_endpoint_models(endpoint_id: &str) -> Result<Vec<EndpointModelEntry>, String> {
    let doc = read_providers_document()?;
    let endpoints = doc
        .get("endpoints")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "invalid providers.json: missing endpoints array".to_string())?;
    let idx = find_endpoint_index(endpoints, endpoint_id)
        .ok_or_else(|| format!("endpoint \"{endpoint_id}\" not found"))?;
    let ep = &endpoints[idx];
    let resolved_id = ep.get("id").and_then(|v| v.as_str()).unwrap_or(endpoint_id);
    let models = ep
        .get("models")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::with_capacity(models.len());
    for entry in models {
        let Some(id) = entry_model_id(&entry).map(|s| s.to_string()) else {
            continue;
        };
        let caps = entry
            .get("capabilities")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| c.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let context_window = entry
            .get("contextWindow")
            .or_else(|| entry.get("context_window"))
            .and_then(|v| v.as_u64());
        let is_active = !active_assignment_roles_for(&doc, resolved_id, &id).is_empty();
        out.push(EndpointModelEntry {
            id,
            caps,
            context_window,
            is_active,
        });
    }
    Ok(out)
}

/// Add a validated model identifier to an endpoint without altering unrelated settings.
pub fn add_model_to_endpoint(endpoint_id: &str, raw_model_id: &str) -> Result<Value, String> {
    let model_id = validate_model_id(raw_model_id)?;
    let mut doc = read_providers_document()?;
    let endpoints = doc
        .as_object_mut()
        .and_then(|o| o.get_mut("endpoints"))
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "invalid providers.json: missing endpoints array".to_string())?;
    let idx = find_endpoint_index(endpoints, endpoint_id)
        .ok_or_else(|| format!("endpoint \"{endpoint_id}\" not found"))?;
    let ep_obj = endpoints[idx]
        .as_object_mut()
        .ok_or_else(|| "invalid endpoint entry".to_string())?;
    let provider = ep_obj
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("openai-compatible")
        .to_string();
    let mut models = ep_obj
        .get("models")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if models
        .iter()
        .any(|m| entry_model_id(m).is_some_and(|id| id == model_id))
    {
        return Err(format!(
            "Model \"{model_id}\" already exists on endpoint \"{endpoint_id}\"."
        ));
    }
    let classified = classify_discovered_model(&provider, &model_id);
    models.push(classified.clone());
    ep_obj.insert("models".into(), Value::Array(models));
    write_providers_document(&doc)?;
    Ok(classified)
}

/// Rename/replace a model identifier inside an endpoint, updating any active
/// assignments that point to it and preserving unrelated endpoint settings.
pub fn edit_model_in_endpoint(
    endpoint_id: &str,
    old_model_id: &str,
    raw_new_model_id: &str,
) -> Result<Value, String> {
    let new_model_id = validate_model_id(raw_new_model_id)?;
    let old_trimmed = old_model_id.trim();
    if old_trimmed.is_empty() {
        return Err("Current model identifier cannot be empty.".into());
    }
    let mut doc = read_providers_document()?;
    let (resolved_ep_id, updated_entry) = {
        let endpoints = doc
            .as_object_mut()
            .and_then(|o| o.get_mut("endpoints"))
            .and_then(|v| v.as_array_mut())
            .ok_or_else(|| "invalid providers.json: missing endpoints array".to_string())?;
        let idx = find_endpoint_index(endpoints, endpoint_id)
            .ok_or_else(|| format!("endpoint \"{endpoint_id}\" not found"))?;
        let ep_obj = endpoints[idx]
            .as_object_mut()
            .ok_or_else(|| "invalid endpoint entry".to_string())?;
        let resolved_id = ep_obj
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or(endpoint_id)
            .to_string();
        let provider = ep_obj
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("openai-compatible")
            .to_string();
        let mut models = ep_obj
            .get("models")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let Some(pos) = models
            .iter()
            .position(|m| entry_model_id(m) == Some(old_trimmed))
        else {
            return Err(format!(
                "Model \"{old_trimmed}\" not found on endpoint \"{resolved_id}\"."
            ));
        };
        if new_model_id != old_trimmed
            && models
                .iter()
                .enumerate()
                .any(|(i, m)| i != pos && entry_model_id(m) == Some(new_model_id.as_str()))
        {
            return Err(format!(
                "Model \"{new_model_id}\" already exists on endpoint \"{resolved_id}\"."
            ));
        }
        let replacement = if let Some(obj) = models[pos].as_object() {
            let mut next = obj.clone();
            next.insert("id".into(), json!(new_model_id));
            Value::Object(next)
        } else {
            classify_discovered_model(&provider, &new_model_id)
        };
        models[pos] = replacement.clone();
        ep_obj.insert("models".into(), Value::Array(models));
        (resolved_id, replacement)
    };

    // Keep any task assignments pointing at the renamed model consistent.
    if new_model_id != old_trimmed {
        if let Some(assignments) = doc.get_mut("assignments").and_then(|v| v.as_object_mut()) {
            for target in assignments.values_mut() {
                let ep_match = target.get("endpointId").and_then(|v| v.as_str())
                    == Some(resolved_ep_id.as_str());
                let model_match = target.get("model").and_then(|v| v.as_str()) == Some(old_trimmed);
                if ep_match && model_match {
                    if let Some(obj) = target.as_object_mut() {
                        obj.insert("model".into(), json!(new_model_id));
                    }
                }
            }
        }
    }

    write_providers_document(&doc)?;
    Ok(updated_entry)
}

/// Update the capability metadata tags (e.g. `chat, tools, vision`) for a model
/// entry inside an endpoint without altering unrelated fields or provider adapters.
pub fn update_model_capabilities_in_endpoint(
    endpoint_id: &str,
    model_id: &str,
    raw_caps: &str,
) -> Result<Value, String> {
    let target = model_id.trim();
    if target.is_empty() {
        return Err("Model identifier cannot be empty.".into());
    }
    let mut caps: Vec<String> = Vec::new();
    for part in raw_caps.split(',') {
        let tag = part.trim().to_ascii_lowercase();
        if tag.is_empty() {
            continue;
        }
        if !tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!(
                "Invalid capability tag \"{tag}\": use letters, digits, '-' or '_'."
            ));
        }
        if !caps.contains(&tag) {
            caps.push(tag);
        }
    }

    let mut doc = read_providers_document()?;
    let updated = {
        let endpoints = doc
            .as_object_mut()
            .and_then(|o| o.get_mut("endpoints"))
            .and_then(|v| v.as_array_mut())
            .ok_or_else(|| "invalid providers.json: missing endpoints array".to_string())?;
        let idx = find_endpoint_index(endpoints, endpoint_id)
            .ok_or_else(|| format!("endpoint \"{endpoint_id}\" not found"))?;
        let ep_obj = endpoints[idx]
            .as_object_mut()
            .ok_or_else(|| "invalid endpoint entry".to_string())?;
        let resolved_id = ep_obj
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or(endpoint_id)
            .to_string();
        let mut models = ep_obj
            .get("models")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let Some(pos) = models.iter().position(|m| entry_model_id(m) == Some(target)) else {
            return Err(format!(
                "Model \"{target}\" not found on endpoint \"{resolved_id}\"."
            ));
        };
        let mut next = models[pos]
            .as_object()
            .cloned()
            .unwrap_or_else(|| serde_json::Map::from_iter([("id".into(), json!(target))]));
        next.insert(
            "capabilities".into(),
            Value::Array(caps.into_iter().map(Value::String).collect()),
        );
        let updated_val = Value::Object(next);
        models[pos] = updated_val.clone();
        ep_obj.insert("models".into(), Value::Array(models));
        updated_val
    };

    write_providers_document(&doc)?;
    Ok(updated)
}

/// Update or clear the `contextWindow` metadata for a model entry inside an
/// endpoint without altering unrelated fields or provider adapters.
pub fn update_model_context_window_in_endpoint(
    endpoint_id: &str,
    model_id: &str,
    raw_value: &str,
) -> Result<Option<u64>, String> {
    let target = model_id.trim();
    if target.is_empty() {
        return Err("Model identifier cannot be empty.".into());
    }
    let trimmed = raw_value.trim();
    let parsed: Option<u64> = if trimmed.is_empty() {
        None
    } else {
        let n = trimmed
            .parse::<u64>()
            .map_err(|_| "Context window must be a positive integer (or empty to clear).".to_string())?;
        if n == 0 {
            return Err("Context window must be greater than 0 (or empty to clear).".into());
        }
        Some(n)
    };

    let mut doc = read_providers_document()?;
    {
        let endpoints = doc
            .as_object_mut()
            .and_then(|o| o.get_mut("endpoints"))
            .and_then(|v| v.as_array_mut())
            .ok_or_else(|| "invalid providers.json: missing endpoints array".to_string())?;
        let idx = find_endpoint_index(endpoints, endpoint_id)
            .ok_or_else(|| format!("endpoint \"{endpoint_id}\" not found"))?;
        let ep_obj = endpoints[idx]
            .as_object_mut()
            .ok_or_else(|| "invalid endpoint entry".to_string())?;
        let resolved_id = ep_obj
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or(endpoint_id)
            .to_string();
        let mut models = ep_obj
            .get("models")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let Some(pos) = models.iter().position(|m| entry_model_id(m) == Some(target)) else {
            return Err(format!(
                "Model \"{target}\" not found on endpoint \"{resolved_id}\"."
            ));
        };
        let mut next = models[pos]
            .as_object()
            .cloned()
            .unwrap_or_else(|| serde_json::Map::from_iter([("id".into(), json!(target))]));
        match parsed {
            Some(n) => {
                next.remove("context_window");
                next.insert("contextWindow".into(), json!(n));
            }
            None => {
                next.remove("contextWindow");
                next.remove("context_window");
            }
        }
        models[pos] = Value::Object(next);
        ep_obj.insert("models".into(), Value::Array(models));
    }

    write_providers_document(&doc)?;
    Ok(parsed)
}

/// Verify whether a model identifier is advertised by the endpoint using the
/// existing discovery flow (no provider adapter changes).
pub fn verify_model_on_endpoint(endpoint_id: &str, raw_model_id: &str) -> Result<bool, String> {
    let model_id = validate_model_id(raw_model_id)?;
    let doc = read_providers_document()?;
    let endpoints = doc
        .get("endpoints")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "invalid providers.json: missing endpoints array".to_string())?;
    let idx = find_endpoint_index(endpoints, endpoint_id)
        .ok_or_else(|| format!("endpoint \"{endpoint_id}\" not found"))?;
    let discovered = discover_models_for_endpoint(&endpoints[idx])?;
    Ok(discovered
        .iter()
        .any(|m| entry_model_id(m).is_some_and(|id| id == model_id)))
}

/// Remove a model from an endpoint. Refuses to remove a model that is currently
/// assigned as active so the user can select a replacement first.
pub fn remove_model_from_endpoint(endpoint_id: &str, model_id: &str) -> Result<(), String> {
    let target = model_id.trim();
    if target.is_empty() {
        return Err("Model identifier cannot be empty.".into());
    }
    let mut doc = read_providers_document()?;
    let endpoints = doc
        .get("endpoints")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "invalid providers.json: missing endpoints array".to_string())?;
    let idx = find_endpoint_index(endpoints, endpoint_id)
        .ok_or_else(|| format!("endpoint \"{endpoint_id}\" not found"))?;
    let resolved_id = endpoints[idx]
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or(endpoint_id)
        .to_string();

    let active_roles = active_assignment_roles_for(&doc, &resolved_id, target);
    if !active_roles.is_empty() {
        return Err(format!(
            "Cannot remove active model \"{target}\" (used by: {}). Select a replacement model first with `champ model use` or the TUI model picker.",
            active_roles.join(", ")
        ));
    }

    let ep_obj = doc
        .as_object_mut()
        .and_then(|o| o.get_mut("endpoints"))
        .and_then(|v| v.as_array_mut())
        .and_then(|arr| arr.get_mut(idx))
        .and_then(|v| v.as_object_mut())
        .ok_or_else(|| "invalid endpoint entry".to_string())?;
    let mut models = ep_obj
        .get("models")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let before = models.len();
    models.retain(|m| entry_model_id(m) != Some(target));
    if models.len() == before {
        return Err(format!(
            "Model \"{target}\" not found on endpoint \"{resolved_id}\"."
        ));
    }
    ep_obj.insert("models".into(), Value::Array(models));
    write_providers_document(&doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn build_probe_url_matches_ts() {
        assert_eq!(
            build_probe_url("http://127.0.0.1:11434", "ollama"),
            "http://127.0.0.1:11434/api/tags"
        );
        assert_eq!(
            build_probe_url("http://127.0.0.1:11434/v1", "ollama"),
            "http://127.0.0.1:11434/api/tags"
        );
        assert_eq!(
            build_probe_url("http://localhost:8000", "openai-compatible"),
            "http://localhost:8000/v1/models"
        );
        assert_eq!(
            build_probe_url("http://localhost:8000/v1", "openai-compatible"),
            "http://localhost:8000/v1/models"
        );
        assert_eq!(
            build_probe_url("https://generativelanguage.googleapis.com", "gemini"),
            "https://generativelanguage.googleapis.com/v1beta/models"
        );
    }

    #[test]
    fn parse_model_lists() {
        let ollama = json!({ "models": [{ "model": "llama3" }, { "name": "mixtral" }] });
        assert_eq!(
            parse_ollama_tags(&ollama),
            vec!["llama3".to_string(), "mixtral".to_string()]
        );
        let openai = json!({ "data": [{ "id": "gpt-4" }, { "id": "gpt-3.5" }] });
        assert_eq!(
            parse_openai_models(&openai),
            vec!["gpt-4".to_string(), "gpt-3.5".to_string()]
        );
        let gemini = json!({ "models": [{ "name": "models/gemini-2.5-flash" }] });
        assert_eq!(
            parse_gemini_models(&gemini),
            vec!["gemini-2.5-flash".to_string()]
        );
    }

    struct EnvVarsRestore {
        champ_home: Option<String>,
        champ_config: Option<String>,
    }

    impl Drop for EnvVarsRestore {
        fn drop(&mut self) {
            if let Some(v) = &self.champ_home {
                std::env::set_var("CHAMP_HOME", v);
            } else {
                std::env::remove_var("CHAMP_HOME");
            }
            if let Some(v) = &self.champ_config {
                std::env::set_var("CHAMP_CONFIG", v);
            } else {
                std::env::remove_var("CHAMP_CONFIG");
            }
        }
    }

    #[test]
    fn provider_add_writes_registry_and_rejects_duplicate() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!(
            "champ-rs-provider-{}-{}",
            "add",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&home);
        let champ_dir = home.join(".champ");
        fs::create_dir_all(&champ_dir).unwrap();
        fs::write(
            champ_dir.join("providers.json"),
            r#"{"version":1,"endpoints":[],"assignments":{},"routingMode":"auto"}"#,
        )
        .unwrap();
        let _restore = EnvVarsRestore {
            champ_home: std::env::var("CHAMP_HOME").ok(),
            champ_config: std::env::var("CHAMP_CONFIG").ok(),
        };
        std::env::set_var("CHAMP_HOME", &home);
        std::env::remove_var("CHAMP_CONFIG");

        let argv = vec![
            "provider".into(),
            "add".into(),
            "ep_test".into(),
            "--provider".into(),
            "ollama".into(),
            "--name".into(),
            "Test Ollama".into(),
            "--base-url".into(),
            LOCAL_BASE_URL.into(),
            "--model".into(),
            "llama3".into(),
        ];
        let (code, out, err) = run_provider_add(&argv);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("Added endpoint ep_test"));

        // Duplicate id must error cleanly without overwriting
        let (dup_code, _, dup_err) = run_provider_add(&argv);
        assert_ne!(dup_code, 0);
        assert!(dup_err.contains("already exists"));

        let doc = read_providers_document().unwrap();
        let ep = doc
            .get("endpoints")
            .and_then(|e| e.as_array())
            .and_then(|a| a.first())
            .unwrap();
        assert_eq!(ep.get("id").and_then(|v| v.as_str()), Some("ep_test"));
        assert_eq!(ep.get("provider").and_then(|v| v.as_str()), Some("ollama"));

        let (code, list_out, _) = run_provider_list();
        assert_eq!(code, 0);
        assert!(list_out.contains("ep_test\tTest Ollama\tollama"));
        assert!(list_out.contains("models=llama3"));

        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn run_provider_routes_list() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home =
            std::env::temp_dir().join(format!("champ-rs-provider-list-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(".champ")).unwrap();
        let _restore = EnvVarsRestore {
            champ_home: std::env::var("CHAMP_HOME").ok(),
            champ_config: std::env::var("CHAMP_CONFIG").ok(),
        };
        std::env::set_var("CHAMP_HOME", &home);
        std::env::remove_var("CHAMP_CONFIG");

        let argv = vec!["provider".into(), "list".into()];
        let (code, _, err) = run_provider(&argv);
        assert_eq!(code, 0, "{err}");

        let (bad_code, _, bad_err) =
            run_provider(&["provider".into(), "list".into(), "extra".into()]);
        assert_eq!(bad_code, 2);
        assert!(bad_err.contains("unexpected arguments"));

        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn run_provider_rejects_unknown_subcommand() {
        let argv = vec!["provider".into(), "nope".into()];
        let (code, _, err) = run_provider(&argv);
        assert_eq!(code, 2);
        assert!(err.contains("unknown provider subcommand"));
    }

    #[test]
    fn unknown_flags_are_rejected_strictly() {
        let err = split_flags_and_positionals(&[
            "provider".into(),
            "add".into(),
            "ep1".into(),
            "--bogus".into(),
        ])
        .unwrap_err();
        assert!(err.contains("unknown option"));
    }

    #[test]
    fn validate_onboarding_url_rejects_disallowed_targets_and_allows_explicit_http_testing_urls() {
        assert!(validate_onboarding_url("http://[::ffff:a9fe:a9fe]/v1").is_err());
        assert!(validate_onboarding_url("http://169.254.169.254/latest").is_err());
        assert!(validate_onboarding_url("http://metadata.google.internal/v1").is_err());
        assert!(validate_onboarding_url("http://0.0.0.0:11434").is_err());
        assert!(validate_onboarding_url("http://127.0.0.1:11434").is_ok());
        assert!(validate_onboarding_url("http://[::1]:11434").is_ok());
        assert!(validate_onboarding_url("http://192.168.1.50:11434").is_ok());
        assert!(validate_onboarding_url("http://staging-llm.example.com:8000").is_ok());
        assert!(validate_onboarding_url("https://api.openai.com/v1").is_ok());
        assert!(is_plain_http_public_url(
            "http://staging-llm.example.com:8000"
        ));
        assert!(!is_plain_http_public_url("http://127.0.0.1:11434"));
        assert!(!is_plain_http_public_url("http://gpu-box:11434"));
        assert!(!is_plain_http_public_url("http://100.64.1.10:11434"));
        assert!(!is_plain_http_public_url("https://api.openai.com/v1"));
    }

    #[test]
    fn validate_onboarding_url_auto_prepends_scheme_when_missing() {
        assert_eq!(
            onboarding_url_candidates("127.0.0.1:11434").unwrap(),
            vec!["http://127.0.0.1:11434", "https://127.0.0.1:11434"]
        );
        assert_eq!(
            onboarding_url_candidates("localhost:11434").unwrap(),
            vec!["http://localhost:11434", "https://localhost:11434"]
        );
        assert_eq!(
            onboarding_url_candidates("[::1]:11434").unwrap(),
            vec!["http://[::1]:11434", "https://[::1]:11434"]
        );
        assert_eq!(
            onboarding_url_candidates("192.168.1.50:11434").unwrap(),
            vec!["http://192.168.1.50:11434", "https://192.168.1.50:11434"]
        );
        assert_eq!(
            onboarding_url_candidates("100.64.1.10:11434").unwrap(),
            vec!["http://100.64.1.10:11434", "https://100.64.1.10:11434"]
        );
        assert_eq!(
            onboarding_url_candidates("gpu-box:11434").unwrap(),
            vec!["http://gpu-box:11434", "https://gpu-box:11434"]
        );
        assert_eq!(
            onboarding_url_candidates("ollama.prod.svc:11434").unwrap(),
            vec![
                "http://ollama.prod.svc:11434",
                "https://ollama.prod.svc:11434"
            ]
        );
        assert_eq!(
            onboarding_url_candidates("192.168.1.50:443/v1").unwrap(),
            vec!["https://192.168.1.50:443/v1", "http://192.168.1.50:443/v1"]
        );
        assert_eq!(
            onboarding_url_candidates("192.168.1.50:8443/v1").unwrap(),
            vec![
                "https://192.168.1.50:8443/v1",
                "http://192.168.1.50:8443/v1"
            ]
        );
        assert_eq!(
            onboarding_url_candidates("api.openai.com/v1").unwrap(),
            vec!["https://api.openai.com/v1"]
        );
        assert_eq!(
            validate_onboarding_url("127.0.0.1:11434").unwrap(),
            "http://127.0.0.1:11434"
        );
        assert!(validate_onboarding_url("ftp://127.0.0.1:11434").is_err());
        assert!(validate_onboarding_url("169.254.169.254/latest").is_err());
        assert!(validate_onboarding_url("0.0.0.0:11434").is_err());
        assert!(validate_onboarding_url("file:/etc/passwd").is_err());
    }

    #[test]
    fn keyring_credential_id_only_matches_non_empty_keyring_entries() {
        assert_eq!(keyring_credential_id(None), None);
        assert_eq!(
            keyring_credential_id(Some(&json!({ "kind": "env", "name": "OPENAI_API_KEY" }))),
            None
        );
        assert_eq!(
            keyring_credential_id(Some(&json!({ "kind": "keyring", "id": "" }))),
            None
        );
        assert_eq!(
            keyring_credential_id(Some(&json!({ "kind": "keyring", "id": "ep_old" }))),
            Some("ep_old".to_string())
        );
    }

    #[test]
    fn next_credential_id_rotates_away_from_existing_id() {
        assert_eq!(next_credential_id("ep_test", None), "ep_test");
        let rotated = next_credential_id("ep_test", Some("ep_test"));
        assert_ne!(rotated, "ep_test");
        assert!(rotated.starts_with("ep_test-"));

        let rotated_again = next_credential_id("ep_test", Some(&rotated));
        assert_ne!(rotated_again, rotated);
        assert!(rotated_again.starts_with("ep_test-"));
    }

    #[test]
    fn provider_edit_rotates_keyring_credential_under_new_id() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home =
            std::env::temp_dir().join(format!("champ-rs-provider-rotate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(".champ")).unwrap();
        let _restore = EnvVarsRestore {
            champ_home: std::env::var("CHAMP_HOME").ok(),
            champ_config: std::env::var("CHAMP_CONFIG").ok(),
        };
        std::env::set_var("CHAMP_HOME", &home);
        std::env::remove_var("CHAMP_CONFIG");

        let reg = json!({
            "version": 1,
            "endpoints": [
                {
                    "id": "ep_rot",
                    "name": "Rotate Test",
                    "provider": "openai",
                    "baseUrl": "https://api.openai.com",
                    "credential": { "kind": "keyring", "id": "ep_rot" },
                    "enabled": true,
                    "models": []
                }
            ],
            "assignments": {},
            "pools": []
        });
        fs::write(
            home.join(".champ/providers.json"),
            serde_json::to_string_pretty(&reg).unwrap(),
        )
        .unwrap();

        let (code, _, err) = run_provider_edit(&[
            "provider".into(),
            "edit".into(),
            "ep_rot".into(),
            "--api-key".into(),
            "sk-new-secret-value".into(),
        ]);
        assert_eq!(code, 0, "{err}");

        let doc = read_providers_document().unwrap();
        let cred = &doc["endpoints"][0]["credential"];
        match cred.get("kind").and_then(|v| v.as_str()) {
            Some("keyring") => {
                let new_id = cred.get("id").and_then(|v| v.as_str()).unwrap();
                assert_ne!(new_id, "ep_rot");
                assert!(new_id.starts_with("ep_rot-"));
            }
            Some("env") => {
                let name = cred.get("name").and_then(|v| v.as_str()).unwrap();
                assert_ne!(name, "CHAMP_SECRET_EP_ROT");
                assert!(name.starts_with("CHAMP_SECRET_EP_ROT_"));
            }
            other => panic!("unexpected credential kind: {other:?}"),
        }

        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn validate_model_id_rejects_empty_whitespace_control_and_long_ids() {
        assert!(validate_model_id("").is_err());
        assert!(validate_model_id("   ").is_err());
        assert!(validate_model_id("bad model").is_err());
        assert!(validate_model_id("bad\nmodel").is_err());
        assert!(validate_model_id("/leading").is_err());
        assert!(validate_model_id("trailing/").is_err());
        assert!(validate_model_id(&"a".repeat(MAX_MODEL_ID_LEN + 1)).is_err());
        assert_eq!(
            validate_model_id("  qwen2.5-coder:7b  ").unwrap(),
            "qwen2.5-coder:7b"
        );
    }

    #[test]
    fn model_catalogue_add_edit_remove_and_active_guard() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("champ-rs-model-crud-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(".champ")).unwrap();
        let _restore = EnvVarsRestore {
            champ_home: std::env::var("CHAMP_HOME").ok(),
            champ_config: std::env::var("CHAMP_CONFIG").ok(),
        };
        std::env::set_var("CHAMP_HOME", &home);
        std::env::remove_var("CHAMP_CONFIG");

        let reg = json!({
            "version": 1,
            "endpoints": [
                {
                    "id": "ep_local",
                    "name": "Local Ollama",
                    "provider": "ollama",
                    "baseUrl": "http://127.0.0.1:11434",
                    "enabled": true,
                    "customField": "keep-me",
                    "models": [
                        { "id": "llama3.2", "capabilities": ["chat"] }
                    ]
                }
            ],
            "assignments": {
                "default": { "endpointId": "ep_local", "model": "llama3.2" }
            },
            "pools": []
        });
        fs::write(
            home.join(".champ/providers.json"),
            serde_json::to_string_pretty(&reg).unwrap(),
        )
        .unwrap();

        // Add model and reject duplicate.
        add_model_to_endpoint("ep_local", "qwen2.5-coder:7b").unwrap();
        assert!(add_model_to_endpoint("ep_local", "qwen2.5-coder:7b").is_err());

        // Active-model removal is guarded with a clear recovery hint.
        let remove_active_err = remove_model_from_endpoint("ep_local", "llama3.2").unwrap_err();
        assert!(remove_active_err.contains("active model"));
        assert!(remove_active_err.contains("replacement"));

        // Renaming active model updates assignment atomically.
        edit_model_in_endpoint("ep_local", "llama3.2", "llama3.2:latest").unwrap();
        let doc = read_providers_document().unwrap();
        assert_eq!(doc["endpoints"][0]["customField"], "keep-me");
        assert_eq!(doc["assignments"]["default"]["model"], "llama3.2:latest");

        // Switch active model, then remove old one succeeds and persists.
        let (code, _, err) = run_model(
            &home,
            &[
                "model".into(),
                "use".into(),
                "ep_local/qwen2.5-coder:7b".into(),
            ],
        );
        assert_eq!(code, 0, "{err}");
        remove_model_from_endpoint("ep_local", "llama3.2:latest").unwrap();

        let listed = list_endpoint_models("ep_local").unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "qwen2.5-coder:7b");
        assert!(listed[0].is_active);

        // Capability metadata can be edited and normalized without touching other fields.
        update_model_capabilities_in_endpoint("ep_local", "qwen2.5-coder:7b", "Chat, Tools, chat")
            .unwrap();
        let listed_after_caps = list_endpoint_models("ep_local").unwrap();
        assert_eq!(listed_after_caps[0].caps, vec!["chat", "tools"]);
        let doc_after_caps = read_providers_document().unwrap();
        assert_eq!(doc_after_caps["endpoints"][0]["customField"], "keep-me");
        assert!(
            update_model_capabilities_in_endpoint("ep_local", "qwen2.5-coder:7b", "bad cap!")
                .is_err()
        );

        // Context window metadata can be set, validated, and cleared, and removes stale snake_case key.
        {
            let mut raw = read_providers_document().unwrap();
            raw["endpoints"][0]["models"][0]["context_window"] = json!(16384);
            write_providers_document(&raw).unwrap();
        }
        assert_eq!(
            update_model_context_window_in_endpoint("ep_local", "qwen2.5-coder:7b", "32768")
                .unwrap(),
            Some(32768)
        );
        let doc_ctx = read_providers_document().unwrap();
        assert!(doc_ctx["endpoints"][0]["models"][0].get("context_window").is_none());
        assert_eq!(doc_ctx["endpoints"][0]["models"][0]["contextWindow"], 32768);
        assert_eq!(
            list_endpoint_models("ep_local").unwrap()[0].context_window,
            Some(32768)
        );
        assert!(
            update_model_context_window_in_endpoint("ep_local", "qwen2.5-coder:7b", "0").is_err()
        );
        assert!(
            update_model_context_window_in_endpoint("ep_local", "qwen2.5-coder:7b", "abc").is_err()
        );
        assert_eq!(
            update_model_context_window_in_endpoint("ep_local", "qwen2.5-coder:7b", "").unwrap(),
            None
        );
        assert_eq!(
            list_endpoint_models("ep_local").unwrap()[0].context_window,
            None
        );

        let _ = fs::remove_dir_all(home);
    }
}
