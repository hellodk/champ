use reqwest::Client;
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct LlmEndpoint {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
}

pub async fn chat(
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
) -> Result<Value, String> {
    let url = format!(
        "{}/v1/chat/completions",
        ep.base_url.trim_end_matches('/')
    );
    let client = Client::new();
    let mut req = client.post(&url).json(&json!({
        "model": ep.model,
        "messages": messages,
        "tools": tools,
        "stream": false
    }));
    if let Some(key) = &ep.api_key {
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("LLM HTTP {status}: {body}"));
    }
    resp.json().await.map_err(|e| e.to_string())
}

pub fn update_default_model(model: &str) -> Result<LlmEndpoint, String> {
    let mut reg = crate::config_cmd::read_providers_document()?;
    let assignments = reg
        .as_object_mut()
        .and_then(|o| o.get_mut("assignments"))
        .and_then(|a| a.as_object_mut())
        .ok_or_else(|| "providers.json missing assignments".to_string())?;
    let default = assignments
        .get_mut("default")
        .and_then(|d| d.as_object_mut())
        .ok_or_else(|| "no default assignment in providers.json".to_string())?;
    default.insert("model".into(), json!(model));
    crate::config_cmd::write_providers_document(&reg)?;
    resolve_endpoint()
}

pub fn resolve_endpoint() -> Result<LlmEndpoint, String> {
    if let (Ok(url), Ok(model)) = (
        std::env::var("CHAMP_BASE_URL"),
        std::env::var("CHAMP_MODEL"),
    ) {
        return Ok(LlmEndpoint {
            base_url: url,
            model,
            api_key: std::env::var("CHAMP_API_KEY").ok(),
        });
    }
    let reg = crate::config_cmd::read_providers_document()?;
    let base = reg
        .get("assignments")
        .and_then(|a| a.get("default"))
        .and_then(|d| d.get("endpointId"))
        .and_then(|id| id.as_str())
        .and_then(|id| {
            reg.get("endpoints")?
                .as_array()?
                .iter()
                .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id))
        })
        .ok_or_else(|| "no default endpoint; run champ setup".to_string())?;
    let base_url = base
        .get("baseUrl")
        .and_then(|v| v.as_str())
        .unwrap_or("http://127.0.0.1:11434")
        .to_string();
    let model = reg
        .get("assignments")
        .and_then(|a| a.get("default"))
        .and_then(|d| d.get("model"))
        .and_then(|m| m.as_str())
        .unwrap_or("llama3.2")
        .to_string();
    Ok(LlmEndpoint {
        base_url,
        model,
        api_key: std::env::var("CHAMP_API_KEY").ok(),
    })
}