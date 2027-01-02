//! OAuth 2.0 PKCE (RFC 7636) and Device Authorization Grant (RFC 8628) helpers.
//!
//! Tokens are never serialized into plaintext workspace config; callers persist
//! `OAuthTokenSet` exclusively through the OS keyring / credential store.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{ChampError, ChampResult};

/// Cryptographically random PKCE verifier + S256 challenge pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
    pub method: &'static str,
}

/// Persisted OAuth token bundle (stored in OS keyring, never in `config.yaml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthTokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_secs: u64,
    pub scope: Option<String>,
}

impl OAuthTokenSet {
    /// Returns true if the token is expired or within the 60-second refresh buffer.
    pub fn needs_refresh(&self, now_secs: u64) -> bool {
        now_secs.saturating_add(60) >= self.expires_at_secs
    }
}

/// Generate a high-entropy RFC 7636 PKCE verifier and S256 challenge using OS CSPRNG.
pub fn generate_pkce_pair() -> ChampResult<PkcePair> {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw)
        .map_err(|e| ChampError::internal(format!("CSPRNG failed for PKCE verifier: {e}")))?;
    let verifier = base64url_no_pad(&raw);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = base64url_no_pad(&digest);
    Ok(PkcePair {
        verifier,
        challenge,
        method: "S256",
    })
}

/// Generate a random CSRF `state` token for OAuth authorization redirects.
pub fn generate_oauth_state() -> ChampResult<String> {
    let mut raw = [0u8; 24];
    getrandom::fill(&mut raw)
        .map_err(|e| ChampError::internal(format!("CSPRNG failed for OAuth state: {e}")))?;
    Ok(base64url_no_pad(&raw))
}

/// RFC 4648 URL-safe base64 encoding without `=` padding.
fn base64url_no_pad(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        }
    }
    out
}

/// Build a standard OAuth 2.0 Authorization Code + PKCE URL.
pub fn build_authorize_url(
    authorize_endpoint: &str,
    client_id: &str,
    redirect_uri: &str,
    scope: &str,
    state: &str,
    pkce: &PkcePair,
) -> String {
    format!(
        "{}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method={}",
        authorize_endpoint.trim_end_matches('?'),
        url_encode_param(client_id),
        url_encode_param(redirect_uri),
        url_encode_param(scope),
        url_encode_param(state),
        url_encode_param(&pkce.challenge),
        pkce.method,
    )
}

/// Extract and validate `code` and `state` from an HTTP GET callback request line.
pub fn parse_oauth_callback_query(query: &str, expected_state: &str) -> ChampResult<String> {
    let mut code: Option<String> = None;
    let mut state: Option<String> = None;
    let mut error: Option<String> = None;

    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        match k {
            "code" => code = Some(v.to_string()),
            "state" => state = Some(v.to_string()),
            "error" => error = Some(v.to_string()),
            _ => {}
        }
    }

    if let Some(err) = error {
        return Err(ChampError::provider(
            "oauth",
            format!("authorization denied: {err}"),
            false,
            None,
        ));
    }
    if state.as_deref() != Some(expected_state) {
        return Err(ChampError::validation("state", "OAuth CSRF state mismatch"));
    }
    code.filter(|c| !c.is_empty())
        .ok_or_else(|| ChampError::validation("code", "missing authorization code in callback"))
}

/// Bind an ephemeral localhost callback listener (`127.0.0.1:0`) and await a single OAuth redirect.
pub async fn await_loopback_callback(
    listener: tokio::net::TcpListener,
    expected_state: String,
    timeout: std::time::Duration,
) -> ChampResult<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut stream, _) = tokio::time::timeout(timeout, listener.accept())
        .await
        .map_err(|_| ChampError::timeout("oauth_loopback_callback", timeout.as_millis() as u64))?
        .map_err(|e| ChampError::io("accept oauth loopback", e))?;

    let mut buf = [0u8; 4096];
    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| ChampError::io("read oauth callback", e))?;
    let req_text = String::from_utf8_lossy(&buf[..n]);
    let first_line = req_text.lines().next().unwrap_or("");
    let path_and_query = first_line.split_whitespace().nth(1).unwrap_or("");
    let query = path_and_query.split_once('?').map(|(_, q)| q).unwrap_or("");

    let result = parse_oauth_callback_query(query, &expected_state);
    let (status_line, body) = match &result {
        Ok(_) => (
            "HTTP/1.1 200 OK",
            "<html><body><h2>Champ authentication complete.</h2><p>You may close this tab.</p></body></html>",
        ),
        Err(_) => (
            "HTTP/1.1 400 Bad Request",
            "<html><body><h2>Champ authentication failed.</h2><p>Return to your terminal for details.</p></body></html>",
        ),
    };
    let resp = format!(
        "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    result
}

/// OAuth 2.0 client configuration for authorization code exchange and token refresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthClientConfig {
    pub token_endpoint: String,
    pub client_id: String,
    pub redirect_uri: String,
    #[serde(default)]
    pub client_secret: Option<String>,
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parse_oauth_token_response(body: &serde_json::Value) -> ChampResult<OAuthTokenSet> {
    let access_token = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            ChampError::provider("oauth", "token response missing access_token", false, None)
        })?
        .to_string();
    let refresh_token = body
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let expires_in = body
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    Ok(OAuthTokenSet {
        access_token,
        refresh_token,
        expires_at_secs: now_unix_secs().saturating_add(expires_in),
        scope,
    })
}

/// Exchange an OAuth 2.0 authorization code + PKCE verifier for an `OAuthTokenSet`.
pub async fn exchange_authorization_code(
    cfg: &OAuthClientConfig,
    code: &str,
    verifier: &str,
) -> ChampResult<OAuthTokenSet> {
    let client = crate::tls::apply_tls_and_proxy(
        reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)),
    )
    .map_err(|e| ChampError::provider("oauth", e, false, None))?
    .build()
    .map_err(|e| ChampError::provider("oauth", e.to_string(), false, None))?;
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", cfg.redirect_uri.as_str()),
        ("client_id", cfg.client_id.as_str()),
        ("code_verifier", verifier),
    ];
    if let Some(ref secret) = cfg.client_secret {
        if !secret.is_empty() {
            form.push(("client_secret", secret.as_str()));
        }
    }
    let resp = client
        .post(&cfg.token_endpoint)
        .header("Accept", "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|e| ChampError::provider("oauth", e.to_string(), true, None))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(ChampError::provider(
            "oauth",
            format!(
                "token exchange failed (HTTP {status}): {}",
                crate::security::scrub_secrets_in_text(&text)
            ),
            status.is_server_error() || status.as_u16() == 429,
            Some(status.as_u16()),
        ));
    }
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        ChampError::provider("oauth", format!("invalid token JSON: {e}"), false, None)
    })?;
    parse_oauth_token_response(&json)
}

/// Refresh an expired or expiring `OAuthTokenSet` using its refresh token.
pub async fn refresh_access_token(
    cfg: &OAuthClientConfig,
    refresh_token: &str,
) -> ChampResult<OAuthTokenSet> {
    let client = crate::tls::apply_tls_and_proxy(
        reqwest::Client::builder().timeout(std::time::Duration::from_secs(30)),
    )
    .map_err(|e| ChampError::provider("oauth", e, false, None))?
    .build()
    .map_err(|e| ChampError::provider("oauth", e.to_string(), false, None))?;
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", cfg.client_id.as_str()),
    ];
    if let Some(ref secret) = cfg.client_secret {
        if !secret.is_empty() {
            form.push(("client_secret", secret.as_str()));
        }
    }
    let resp = client
        .post(&cfg.token_endpoint)
        .header("Accept", "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|e| ChampError::provider("oauth", e.to_string(), true, None))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(ChampError::provider(
            "oauth",
            format!(
                "token refresh failed (HTTP {status}): {}",
                crate::security::scrub_secrets_in_text(&text)
            ),
            status.is_server_error() || status.as_u16() == 429,
            Some(status.as_u16()),
        ));
    }
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        ChampError::provider("oauth", format!("invalid token JSON: {e}"), false, None)
    })?;
    let mut tok = parse_oauth_token_response(&json)?;
    if tok.refresh_token.is_none() {
        tok.refresh_token = Some(refresh_token.to_string());
    }
    Ok(tok)
}

fn url_encode_param(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_pair_generates_valid_s256_challenge() {
        let pair = generate_pkce_pair().unwrap();
        assert_eq!(pair.method, "S256");
        assert_eq!(pair.verifier.len(), 43);
        assert_eq!(pair.challenge.len(), 43);
        assert!(!pair.verifier.contains('='));
        assert!(!pair.challenge.contains('='));

        let expected = base64url_no_pad(&Sha256::digest(pair.verifier.as_bytes()));
        assert_eq!(pair.challenge, expected);
    }

    #[test]
    fn token_expiry_respects_refresh_buffer() {
        let tok = OAuthTokenSet {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_at_secs: 1_000,
            scope: None,
        };
        assert!(!tok.needs_refresh(900));
        assert!(tok.needs_refresh(940));
        assert!(tok.needs_refresh(1_005));
    }

    #[tokio::test]
    async fn loopback_callback_accepts_matching_state_and_rejects_csrf() {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let expected_state = "state-xyz".to_string();

        let srv = tokio::spawn(await_loopback_callback(
            listener,
            expected_state.clone(),
            std::time::Duration::from_secs(5),
        ));

        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"GET /callback?code=auth-code-123&state=state-xyz HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();

        let code = srv.await.unwrap().unwrap();
        assert_eq!(code, "auth-code-123");

        let csrf_err = parse_oauth_callback_query("code=abc&state=wrong", "state-xyz").unwrap_err();
        assert!(csrf_err.to_string().contains("state mismatch"));
    }
}
