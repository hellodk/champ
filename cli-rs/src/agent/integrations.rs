use std::time::Duration;

use reqwest::Client;
use serde_json::Value;

const REQUEST_TIMEOUT_SECS: u64 = 15;

fn config_str(section: &str, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(crate::config_cmd::config_path()).ok()?;
    let doc: serde_yaml::Value = serde_yaml::from_str(&text).ok()?;
    doc.get("integrations")
        .and_then(|i| i.get(section))
        .and_then(|s| s.get(key))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn http_client() -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("http client init error: {e}"))
}

fn validate_atlassian_base_url(base: &str) -> Result<(), String> {
    let allow_http = std::env::var("CHAMP_ALLOW_INSECURE_HTTP")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let parsed = reqwest::Url::parse(base.trim())
        .map_err(|_| format!("invalid Atlassian base URL: {base}"))?;
    if parsed.scheme() != "https" && !(allow_http && parsed.scheme() == "http") {
        return Err("Atlassian base URL must use https://".into());
    }
    Ok(())
}

fn resolve_var(
    envs: &[&str],
    section: &str,
    cfg_key: &str,
    err_msg: &str,
) -> Result<String, String> {
    for name in envs {
        if let Ok(val) = std::env::var(name) {
            if !val.trim().is_empty() {
                return Ok(val);
            }
        }
    }
    config_str(section, cfg_key).ok_or_else(|| err_msg.to_string())
}

fn extract_adf_text(node: &Value, out: &mut String, limit: usize) {
    if out.len() >= limit {
        return;
    }
    if let Some(t) = node.get("text").and_then(|v| v.as_str()) {
        if !out.is_empty() && !out.ends_with([' ', '\n']) {
            out.push(' ');
        }
        out.push_str(t.trim());
    }
    if let Some(arr) = node.get("content").and_then(|v| v.as_array()) {
        for child in arr {
            if out.len() >= limit {
                break;
            }
            extract_adf_text(child, out, limit);
        }
    }
}

fn strip_html_tags(input: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in input.chars() {
        if ch == '<' {
            in_tag = true;
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
            if out.len() >= limit {
                break;
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn is_jira_configured() -> bool {
    resolve_var(&["JIRA_BASE_URL", "ATLASSIAN_SITE"], "jira", "baseUrl", "").is_ok()
}

pub fn is_confluence_configured() -> bool {
    resolve_var(
        &["CONFLUENCE_BASE_URL", "ATLASSIAN_SITE"],
        "confluence",
        "baseUrl",
        "",
    )
    .is_ok()
}

pub async fn jira_search(jql: &str, max_results: u32) -> Result<String, String> {
    if jql.trim().is_empty() {
        return Err("jql query must not be empty".into());
    }
    let base = resolve_var(
        &["JIRA_BASE_URL", "ATLASSIAN_SITE"],
        "jira",
        "baseUrl",
        "set JIRA_BASE_URL or ATLASSIAN_SITE",
    )?;
    validate_atlassian_base_url(&base)?;
    let email = resolve_var(
        &["JIRA_EMAIL", "ATLASSIAN_EMAIL"],
        "jira",
        "email",
        "set JIRA_EMAIL or ATLASSIAN_EMAIL",
    )?;
    let token = resolve_var(
        &["JIRA_API_TOKEN", "ATLASSIAN_API_TOKEN"],
        "jira",
        "apiToken",
        "set JIRA_API_TOKEN or ATLASSIAN_API_TOKEN",
    )?;
    let clamped = max_results.clamp(1, 50);
    let url = format!(
        "{}/rest/api/3/search?jql={}&maxResults={}&fields=summary,status,description",
        base.trim_end_matches('/'),
        urlencoding(jql),
        clamped
    );
    let client = http_client()?;
    let resp = client
        .get(&url)
        .basic_auth(email, Some(token))
        .send()
        .await
        .map_err(|e| format!("Jira request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Jira HTTP {}", resp.status()));
    }
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    let issues = body
        .get("issues")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if issues.is_empty() {
        return Ok("No Jira issues matched.\n".into());
    }
    let mut lines = Vec::new();
    for issue in issues.iter().take(clamped as usize) {
        let key = issue.get("key").and_then(|v| v.as_str()).unwrap_or("?");
        let fields = issue.get("fields");
        let summary = fields
            .and_then(|f| f.get("summary"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let status = fields
            .and_then(|f| f.get("status"))
            .and_then(|s| s.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let mut excerpt = String::new();
        if let Some(desc) = fields.and_then(|f| f.get("description")) {
            if let Some(s) = desc.as_str() {
                excerpt = s.chars().take(160).collect();
            } else {
                extract_adf_text(desc, &mut excerpt, 160);
            }
        }
        if excerpt.is_empty() {
            lines.push(format!("{key}\t{status}\t{summary}"));
        } else {
            lines.push(format!("{key}\t{status}\t{summary}\t{excerpt}"));
        }
    }
    Ok(lines.join("\n") + "\n")
}

pub async fn confluence_search(cql: &str, limit: u32) -> Result<String, String> {
    if cql.trim().is_empty() {
        return Err("cql query must not be empty".into());
    }
    let base = resolve_var(
        &["CONFLUENCE_BASE_URL", "ATLASSIAN_SITE"],
        "confluence",
        "baseUrl",
        "set CONFLUENCE_BASE_URL or ATLASSIAN_SITE",
    )?;
    validate_atlassian_base_url(&base)?;
    let email = resolve_var(
        &["CONFLUENCE_EMAIL", "ATLASSIAN_EMAIL"],
        "confluence",
        "email",
        "set CONFLUENCE_EMAIL or ATLASSIAN_EMAIL",
    )?;
    let token = resolve_var(
        &["CONFLUENCE_API_TOKEN", "ATLASSIAN_API_TOKEN"],
        "confluence",
        "apiToken",
        "set CONFLUENCE_API_TOKEN or ATLASSIAN_API_TOKEN",
    )?;
    let clamped = limit.clamp(1, 50);
    let url = format!(
        "{}/wiki/rest/api/content/search?cql={}&limit={}&expand=body.view",
        base.trim_end_matches('/'),
        urlencoding(cql),
        clamped
    );
    let client = http_client()?;
    let resp = client
        .get(&url)
        .basic_auth(email, Some(token))
        .send()
        .await
        .map_err(|e| format!("Confluence request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Confluence HTTP {}", resp.status()));
    }
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    let results = body
        .get("results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if results.is_empty() {
        return Ok("No Confluence pages matched.\n".into());
    }
    let mut lines = Vec::new();
    for page in results.iter().take(clamped as usize) {
        let title = page.get("title").and_then(|v| v.as_str()).unwrap_or("?");
        let id = page.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let snippet = page
            .get("body")
            .and_then(|b| b.get("view"))
            .and_then(|v| v.get("value"))
            .and_then(|v| v.as_str())
            .map(|h| strip_html_tags(h, 160))
            .unwrap_or_default();
        if snippet.is_empty() {
            lines.push(format!("{id}\t{title}"));
        } else {
            lines.push(format!("{id}\t{title}\t{snippet}"));
        }
    }
    Ok(lines.join("\n") + "\n")
}

fn urlencoding(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_adf_and_html_safely() {
        let adf = json!({
            "type": "doc",
            "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Fix crash"}]}]
        });
        let mut buf = String::new();
        extract_adf_text(&adf, &mut buf, 100);
        assert_eq!(buf, "Fix crash");
        assert_eq!(
            strip_html_tags("<p>Hello <b>world</b></p>", 100),
            "Hello world"
        );
        assert_eq!(urlencoding("project = ABC"), "project%20%3D%20ABC");
    }
}
