use reqwest::Client;
use serde_json::Value;

pub async fn jira_search(jql: &str, max_results: u32) -> Result<String, String> {
    let base = std::env::var("JIRA_BASE_URL")
        .or_else(|_| std::env::var("ATLASSIAN_SITE"))
        .map_err(|_| "set JIRA_BASE_URL or ATLASSIAN_SITE".to_string())?;
    let email = std::env::var("JIRA_EMAIL")
        .or_else(|_| std::env::var("ATLASSIAN_EMAIL"))
        .map_err(|_| "set JIRA_EMAIL".to_string())?;
    let token = std::env::var("JIRA_API_TOKEN")
        .or_else(|_| std::env::var("ATLASSIAN_API_TOKEN"))
        .map_err(|_| "set JIRA_API_TOKEN".to_string())?;
    let url = format!(
        "{}/rest/api/3/search?jql={}&maxResults={}",
        base.trim_end_matches('/'),
        urlencoding(jql),
        max_results
    );
    let client = Client::new();
    let resp = client
        .get(&url)
        .basic_auth(email, Some(token))
        .send()
        .await
        .map_err(|e| e.to_string())?;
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
    for issue in issues.iter().take(max_results as usize) {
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
        lines.push(format!("{key}\t{status}\t{summary}"));
    }
    Ok(lines.join("\n") + "\n")
}

pub async fn confluence_search(cql: &str, limit: u32) -> Result<String, String> {
    let base = std::env::var("CONFLUENCE_BASE_URL")
        .or_else(|_| std::env::var("ATLASSIAN_SITE"))
        .map_err(|_| "set CONFLUENCE_BASE_URL".to_string())?;
    let email = std::env::var("CONFLUENCE_EMAIL")
        .or_else(|_| std::env::var("ATLASSIAN_EMAIL"))
        .map_err(|_| "set CONFLUENCE_EMAIL".to_string())?;
    let token = std::env::var("CONFLUENCE_API_TOKEN")
        .or_else(|_| std::env::var("ATLASSIAN_API_TOKEN"))
        .map_err(|_| "set CONFLUENCE_API_TOKEN".to_string())?;
    let url = format!(
        "{}/wiki/rest/api/content/search?cql={}&limit={}",
        base.trim_end_matches('/'),
        urlencoding(cql),
        limit
    );
    let client = Client::new();
    let resp = client
        .get(&url)
        .basic_auth(email, Some(token))
        .send()
        .await
        .map_err(|e| e.to_string())?;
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
    for page in results.iter().take(limit as usize) {
        let title = page.get("title").and_then(|v| v.as_str()).unwrap_or("?");
        let id = page.get("id").and_then(|v| v.as_str()).unwrap_or("");
        lines.push(format!("{id}\t{title}"));
    }
    Ok(lines.join("\n") + "\n")
}

fn urlencoding(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.~".contains(c) {
                c.to_string()
            } else {
                format!("%{:02X}", c as u8)
            }
        })
        .collect()
}