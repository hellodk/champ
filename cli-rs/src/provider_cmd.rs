use std::time::Instant;

use reqwest::Client;
use serde_json::{json, Value};

use crate::config_cmd::{read_providers_document, write_providers_document};
use crate::local_profile::LOCAL_BASE_URL;

const REQUEST_TIMEOUT_MS: u64 = 5_000;

#[derive(Debug, Default, Clone)]
struct ProviderFlags {
    provider: Option<String>,
    name: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    api_key_env: Option<String>,
    inference: bool,
}

fn split_flags_and_positionals(argv: &[String]) -> (Vec<String>, ProviderFlags) {
    let mut positionals = Vec::new();
    let mut flags = ProviderFlags::default();
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].as_str();
        let take = |i: &mut usize| -> Option<String> {
            *i += 1;
            argv.get(*i).cloned()
        };
        match arg {
            "--provider" => flags.provider = take(&mut i),
            "--name" => flags.name = take(&mut i),
            "--base-url" => flags.base_url = take(&mut i),
            "--model" => flags.model = take(&mut i),
            "--api-key-env" => flags.api_key_env = take(&mut i),
            "--inference" => flags.inference = true,
            other if other.starts_with("--provider=") => {
                flags.provider = Some(other.trim_start_matches("--provider=").into());
            }
            other if other.starts_with("--name=") => {
                flags.name = Some(other.trim_start_matches("--name=").into());
            }
            other if other.starts_with("--base-url=") => {
                flags.base_url = Some(other.trim_start_matches("--base-url=").into());
            }
            other if other.starts_with("--model=") => {
                flags.model = Some(other.trim_start_matches("--model=").into());
            }
            other if other.starts_with("--api-key-env=") => {
                flags.api_key_env = Some(other.trim_start_matches("--api-key-env=").into());
            }
            _ if arg.starts_with('-') => {
                // ignore unknown flags for forward compatibility
            }
            _ => positionals.push(argv[i].clone()),
        }
        i += 1;
    }
    (positionals, flags)
}

fn normalize_provider(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_lowercase().as_str() {
        "ollama" => Ok("ollama"),
        "openai-compatible" | "openai_compatible" | "openaicompatible" => Ok("openai-compatible"),
        other => Err(format!(
            "unsupported provider \"{other}\" (expected ollama or openai-compatible)"
        )),
    }
}

fn default_base_url(provider: &str) -> &'static str {
    match provider {
        "ollama" => LOCAL_BASE_URL,
        _ => "",
    }
}

pub fn build_probe_url(base_url: &str, provider: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let endpoint = match provider {
        "ollama" => "/api/tags",
        _ => "/models",
    };
    if provider == "ollama" {
        let base = trimmed.trim_end_matches("/v1");
        return format!("{base}{endpoint}");
    }
    let base = trimmed.trim_end_matches("/v1");
    format!("{base}/v1{endpoint}")
}

fn find_endpoint_index(endpoints: &[Value], id_or_name: &str) -> Option<usize> {
    let lower = id_or_name.to_lowercase();
    endpoints.iter().position(|ep| {
        ep.get("id").and_then(|v| v.as_str()) == Some(id_or_name)
            || ep.get("name")
                .and_then(|v| v.as_str())
                .is_some_and(|n| n.to_lowercase() == lower)
    })
}

fn resolve_credential_secret(credential: &Value) -> Option<String> {
    let kind = credential.get("kind")?.as_str()?;
    match kind {
        "env" => credential
            .get("name")
            .and_then(|v| v.as_str())
            .and_then(|name| std::env::var(name).ok()),
        _ => None,
    }
}

fn auth_headers(secret: Option<&str>) -> Vec<(String, String)> {
    secret
        .filter(|s| !s.is_empty())
        .map(|s| vec![("Authorization".into(), format!("Bearer {s}"))])
        .unwrap_or_default()
}

fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(fut)
}

async fn http_get_json(
    client: &Client,
    url: &str,
    headers: &[(String, String)],
) -> Result<(u16, Value), String> {
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let res = req
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = res.status().as_u16();
    if !res.status().is_success() {
        return Err(format!("HTTP {status}"));
    }
    let body = res.json::<Value>().await.map_err(|e| e.to_string())?;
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

pub fn run_provider(argv: &[String]) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("");
    match sub {
        "list" => run_provider_list(),
        "add" => run_provider_add(argv),
        "test" => run_provider_test(argv),
        "discover" => run_provider_discover(),
        "" => (
            2,
            String::new(),
            "champ: missing subcommand for \"provider\" (expected: list, add, test, discover)\n"
                .into(),
        ),
        other => (
            2,
            String::new(),
            format!("champ: unknown provider subcommand \"{other}\"\n"),
        ),
    }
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
    format!("{id}\t{name}\t{provider}\t{base}\t{flags}")
}

fn run_provider_add(argv: &[String]) -> (i32, String, String) {
    let (positionals, flags) = split_flags_and_positionals(argv);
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
        .unwrap_or_else(|| {
            let d = default_base_url(&provider);
            if d.is_empty() {
                String::new()
            } else {
                d.to_string()
            }
        });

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

    let credential = match flags.api_key_env.as_deref() {
        Some(env) if !env.trim().is_empty() => json!({ "kind": "env", "name": env.trim() }),
        _ => Value::Null,
    };

    let models: Vec<Value> = flags
        .model
        .as_ref()
        .filter(|m| !m.trim().is_empty())
        .map(|m| vec![json!({ "id": m.trim() })])
        .unwrap_or_default();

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

    if let Some(idx) = find_endpoint_index(endpoints, &id) {
        let ep = &mut endpoints[idx];
        if let Some(obj) = ep.as_object_mut() {
            obj.insert("name".into(), json!(name));
            obj.insert("provider".into(), json!(provider));
            obj.insert("baseUrl".into(), json!(base_url));
            if !credential.is_null() {
                obj.insert("credential".into(), credential);
            }
            if !models.is_empty() {
                obj.insert("models".into(), Value::Array(models));
            }
            if obj.get("enabled").is_none() {
                obj.insert("enabled".into(), json!(true));
            }
        }
        match write_providers_document(&doc) {
            Ok(()) => (
                0,
                format!("Updated endpoint {id}.\n"),
                String::new(),
            ),
            Err(e) => (1, String::new(), format!("champ: {e}\n")),
        }
    } else {
        let is_default = endpoints.is_empty();
        let endpoint = json!({
            "id": id,
            "name": name,
            "provider": provider,
            "baseUrl": base_url,
            "credential": credential,
            "enabled": true,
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
                    .unwrap_or("");
                assignments.insert(
                    "default".into(),
                    json!({ "endpointId": id, "model": model }),
                );
            }
        }

        match write_providers_document(&doc) {
            Ok(()) => (0, format!("Added endpoint {id}.\n"), String::new()),
            Err(e) => (1, String::new(), format!("champ: {e}\n")),
        }
    }
}

fn run_provider_test(argv: &[String]) -> (i32, String, String) {
    let (positionals, flags) = split_flags_and_positionals(argv);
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

    let doc = match read_providers_document() {
        Ok(d) => d,
        Err(e) => return (1, String::new(), format!("champ: {e}\n")),
    };
    let endpoints = doc
        .get("endpoints")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let Some(ep) = find_endpoint_index(&endpoints, id)
        .and_then(|idx| endpoints.get(idx))
    else {
        return (
            1,
            String::new(),
            format!("champ: endpoint \"{id}\" not found\n"),
        );
    };

    let provider = ep.get("provider").and_then(|v| v.as_str()).unwrap_or("");
    if provider != "ollama" && provider != "openai-compatible" {
        return (
            1,
            String::new(),
            format!("champ: provider type \"{provider}\" is not supported for test in Rust CLI\n"),
        );
    }

    let secret = ep
        .get("credential")
        .and_then(|c| if c.is_null() { None } else { Some(c) })
        .and_then(resolve_credential_secret);

    let result = block_on(test_endpoint(ep, secret.as_deref(), flags.inference));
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

async fn test_endpoint(ep: &Value, secret: Option<&str>, inference: bool) -> TestOutcome {
    let provider = ep.get("provider").and_then(|v| v.as_str()).unwrap_or("");
    let base_url = ep
        .get("baseUrl")
        .and_then(|v| v.as_str())
        .unwrap_or(LOCAL_BASE_URL);
    let client = Client::builder()
        .timeout(std::time::Duration::from_millis(REQUEST_TIMEOUT_MS))
        .build()
        .unwrap_or_else(|_| Client::new());
    let headers = auth_headers(secret);
    let started = Instant::now();

    if inference {
        let model = ep
            .get("models")
            .and_then(|m| m.as_array())
            .and_then(|a| a.first())
            .and_then(|m| m.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if model.is_empty() {
            return TestOutcome {
                ok: false,
                latency_ms: None,
                detail: None,
                error: Some("no model configured for inference smoke test".into()),
            };
        }
        let (url, body) = build_inference_request(provider, base_url, model);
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

    let url = build_probe_url(base_url, provider);
    match http_get_json(&client, &url, &headers).await {
        Ok((_, payload)) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            let count = if provider == "ollama" {
                parse_ollama_tags(&payload).len()
            } else {
                parse_openai_models(&payload).len()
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
        Err(e) => TestOutcome {
            ok: false,
            latency_ms: Some(started.elapsed().as_millis() as u64),
            detail: None,
            error: Some(e),
        },
    }
}

fn build_inference_request(
    provider: &str,
    base_url: &str,
    model: &str,
) -> (String, Value) {
    let trimmed = base_url.trim().trim_end_matches('/');
    if provider == "ollama" {
        let base = trimmed.trim_end_matches("/v1");
        return (
            format!("{base}/api/generate"),
            json!({
                "model": model,
                "prompt": "ping",
                "stream": false,
                "options": { "num_predict": 1 }
            }),
        );
    }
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
    ("vllm", "openai-compatible", "http://127.0.0.1:8000/v1"),
    ("local-openai", "openai-compatible", "http://127.0.0.1:8080/v1"),
];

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
    let client = Client::builder()
        .timeout(std::time::Duration::from_millis(REQUEST_TIMEOUT_MS))
        .build()
        .unwrap_or_else(|_| Client::new());
    let mut rows = Vec::new();
    for t in targets {
        let url = build_probe_url(&t.base_url, t.provider);
        let started = Instant::now();
        let outcome = http_get_json(&client, &url, &[]).await;
        let latency_ms = started.elapsed().as_millis();
        match outcome {
            Ok((_, payload)) => {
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
            Err(_) => {}
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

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
    fn provider_add_writes_registry() {
        let _guard = ENV_LOCK.lock().unwrap();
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

        let doc = read_providers_document().unwrap();
        let ep = doc
            .get("endpoints")
            .and_then(|e| e.as_array())
            .and_then(|a| a.first())
            .unwrap();
        assert_eq!(ep.get("id").and_then(|v| v.as_str()), Some("ep_test"));
        assert_eq!(
            ep.get("provider").and_then(|v| v.as_str()),
            Some("ollama")
        );

        let (code, list_out, _) = run_provider_list();
        assert_eq!(code, 0);
        assert!(list_out.contains("ep_test\tTest Ollama\tollama"));

        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn run_provider_routes_list() {
        let argv = vec!["provider".into(), "list".into()];
        let (code, _, err) = run_provider(&argv);
        assert_eq!(code, 0, "{err}");
    }

    #[test]
    fn run_provider_rejects_unknown_subcommand() {
        let argv = vec!["provider".into(), "nope".into()];
        let (code, _, err) = run_provider(&argv);
        assert_eq!(code, 2);
        assert!(err.contains("unknown provider subcommand"));
    }
}