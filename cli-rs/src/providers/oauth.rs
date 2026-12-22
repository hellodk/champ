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
    getrandom::getrandom(&mut raw)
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
    getrandom::getrandom(&mut raw)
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
}
