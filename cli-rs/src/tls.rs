//! Centralized Enterprise TLS (OS native roots + custom CA bundles + mTLS)
//! and corporate HTTP proxy configuration (`HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY`/`NO_PROXY`)
//! applied uniformly across all Champ HTTP clients (#803).

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_yaml::Value as YamlValue;

use crate::config_cmd::config_path;
use crate::security::scrub_secrets_unbounded;

const LOOPBACK_NO_PROXY_ENTRIES: &[&str] = &["localhost", "127.0.0.1", "::1"];

/// Resolved TLS settings from environment variables and `~/.champ/config.yaml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsConfig {
    pub ca_bundle: Option<PathBuf>,
    pub ca_bundle_source: Option<&'static str>,
    pub client_cert: Option<PathBuf>,
    pub client_key: Option<PathBuf>,
}

/// Resolved proxy settings with loopback bypass guaranteed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub https_proxy: Option<String>,
    pub http_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub effective_no_proxy: String,
}

/// Fingerprint of effective TLS + proxy settings used to key cached HTTP clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsProxyFingerprint {
    pub ca_bundle: Option<(PathBuf, u64, u64)>,
    pub client_cert: Option<(PathBuf, u64, u64)>,
    pub client_key: Option<(PathBuf, u64, u64)>,
    pub https_proxy: Option<String>,
    pub http_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub effective_no_proxy: String,
}

/// Structured TLS & proxy diagnostics for `champ doctor` and `champ doctor --bundle`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TlsDoctorReport {
    pub root_store: String,
    pub ca_bundle_path: Option<String>,
    pub ca_bundle_source: Option<String>,
    pub ca_bundle_cert_count: Option<usize>,
    pub ca_bundle_error: Option<String>,
    pub mtls_configured: bool,
    pub mtls_error: Option<String>,
    pub https_proxy: Option<String>,
    pub http_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub effective_no_proxy: String,
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn read_yaml_tls_field(doc: Option<&YamlValue>, camel: &str, snake: &str) -> Option<PathBuf> {
    let tls = doc?.get("tls")?;
    let val = tls
        .get(camel)
        .or_else(|| tls.get(snake))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(PathBuf::from(val))
}

fn load_config_yaml() -> Option<YamlValue> {
    let raw = fs::read_to_string(config_path()).ok()?;
    serde_yaml::from_str::<YamlValue>(&raw).ok()
}

impl TlsConfig {
    /// Resolve TLS settings using precedence: `CHAMP_CA_BUNDLE` > `SSL_CERT_FILE` > `config.yaml`.
    pub fn resolve() -> Self {
        let doc = load_config_yaml();
        let (ca_bundle, ca_bundle_source) = if let Some(p) = non_empty_env("CHAMP_CA_BUNDLE") {
            (Some(PathBuf::from(p)), Some("CHAMP_CA_BUNDLE"))
        } else if let Some(p) = non_empty_env("SSL_CERT_FILE") {
            (Some(PathBuf::from(p)), Some("SSL_CERT_FILE"))
        } else if let Some(p) = read_yaml_tls_field(doc.as_ref(), "caBundle", "ca_bundle") {
            (Some(p), Some("config.yaml:tls.caBundle"))
        } else {
            (None, None)
        };

        let client_cert = non_empty_env("CHAMP_CLIENT_CERT")
            .map(PathBuf::from)
            .or_else(|| read_yaml_tls_field(doc.as_ref(), "clientCert", "client_cert"));
        let client_key = non_empty_env("CHAMP_CLIENT_KEY")
            .map(PathBuf::from)
            .or_else(|| read_yaml_tls_field(doc.as_ref(), "clientKey", "client_key"));

        Self {
            ca_bundle,
            ca_bundle_source,
            client_cert,
            client_key,
        }
    }
}

/// Build an effective `NO_PROXY` string that preserves user entries and guarantees
/// loopback (`localhost`, `127.0.0.1`, `::1`) bypasses corporate proxies.
pub fn build_effective_no_proxy(raw_no_proxy: Option<&str>) -> String {
    let mut entries: Vec<String> = raw_no_proxy
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    for loopback in LOOPBACK_NO_PROXY_ENTRIES {
        if !entries
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(loopback))
        {
            entries.push((*loopback).to_string());
        }
    }
    entries.join(",")
}

impl ProxyConfig {
    pub fn resolve() -> Self {
        let https_proxy = non_empty_env("HTTPS_PROXY").or_else(|| non_empty_env("https_proxy"));
        let http_proxy = non_empty_env("HTTP_PROXY").or_else(|| non_empty_env("http_proxy"));
        let all_proxy = non_empty_env("ALL_PROXY").or_else(|| non_empty_env("all_proxy"));
        let raw_no_proxy = non_empty_env("NO_PROXY").or_else(|| non_empty_env("no_proxy"));
        let effective_no_proxy = build_effective_no_proxy(raw_no_proxy.as_deref());
        Self {
            https_proxy,
            http_proxy,
            all_proxy,
            effective_no_proxy,
        }
    }
}

fn file_fingerprint(path: Option<&Path>) -> Option<(PathBuf, u64, u64)> {
    let p = path?;
    let meta = fs::metadata(p).ok();
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((p.to_path_buf(), len, mtime))
}

/// Compute a fingerprint of all active TLS + proxy inputs so cached HTTP clients
/// refresh automatically when env vars, config, or PEM files change.
pub fn current_fingerprint() -> TlsProxyFingerprint {
    let tls = TlsConfig::resolve();
    let proxy = ProxyConfig::resolve();
    TlsProxyFingerprint {
        ca_bundle: file_fingerprint(tls.ca_bundle.as_deref()),
        client_cert: file_fingerprint(tls.client_cert.as_deref()),
        client_key: file_fingerprint(tls.client_key.as_deref()),
        https_proxy: proxy.https_proxy,
        http_proxy: proxy.http_proxy,
        all_proxy: proxy.all_proxy,
        effective_no_proxy: proxy.effective_no_proxy,
    }
}

fn load_custom_ca_certs(path: &Path) -> Result<Vec<reqwest::Certificate>, String> {
    let bytes = fs::read(path)
        .map_err(|e| format!("failed to read custom CA bundle {}: {e}", path.display()))?;
    if bytes.is_empty() {
        return Err(format!("custom CA bundle {} is empty", path.display()));
    }
    let certs = reqwest::Certificate::from_pem_bundle(&bytes)
        .map_err(|e| format!("invalid PEM in custom CA bundle {}: {e}", path.display()))?;
    if certs.is_empty() {
        return Err(format!(
            "custom CA bundle {} contains no valid PEM certificates",
            path.display()
        ));
    }
    Ok(certs)
}

fn load_mtls_identity(
    cert_path: Option<&Path>,
    key_path: Option<&Path>,
) -> Result<Option<reqwest::Identity>, String> {
    match (cert_path, key_path) {
        (None, None) => Ok(None),
        (Some(cert), None) => Err(format!(
            "mTLS client certificate configured ({}) without matching client key (set CHAMP_CLIENT_KEY or tls.clientKey)",
            cert.display()
        )),
        (None, Some(key)) => Err(format!(
            "mTLS client key configured ({}) without matching client certificate (set CHAMP_CLIENT_CERT or tls.clientCert)",
            key.display()
        )),
        (Some(cert), Some(key)) => {
            let cert_bytes = fs::read(cert).map_err(|e| {
                format!(
                    "failed to read mTLS client certificate {}: {e}",
                    cert.display()
                )
            })?;
            let key_bytes = fs::read(key)
                .map_err(|e| format!("failed to read mTLS client key {}: {e}", key.display()))?;
            let mut combined = Vec::with_capacity(cert_bytes.len() + key_bytes.len() + 2);
            combined.extend_from_slice(&cert_bytes);
            if !combined.ends_with(b"\n") {
                combined.push(b'\n');
            }
            combined.extend_from_slice(&key_bytes);
            let identity = reqwest::Identity::from_pem(&combined).map_err(|e| {
                format!(
                    "invalid mTLS PEM identity ({} + {}): {e}",
                    cert.display(),
                    key.display()
                )
            })?;
            Ok(Some(identity))
        }
    }
}

fn build_proxies(cfg: &ProxyConfig) -> Result<Vec<reqwest::Proxy>, String> {
    let mut proxies = Vec::new();
    let no_proxy = reqwest::NoProxy::from_string(&cfg.effective_no_proxy);
    if let Some(ref url) = cfg.https_proxy {
        let p = reqwest::Proxy::https(url)
            .map_err(|e| format!("invalid HTTPS_PROXY URL: {e}"))?
            .no_proxy(no_proxy.clone());
        proxies.push(p);
    }
    if let Some(ref url) = cfg.http_proxy {
        let p = reqwest::Proxy::http(url)
            .map_err(|e| format!("invalid HTTP_PROXY URL: {e}"))?
            .no_proxy(no_proxy.clone());
        proxies.push(p);
    }
    if let Some(ref url) = cfg.all_proxy {
        let p = reqwest::Proxy::all(url)
            .map_err(|e| format!("invalid ALL_PROXY URL: {e}"))?
            .no_proxy(no_proxy);
        proxies.push(p);
    }
    Ok(proxies)
}

/// Apply enterprise TLS (native + webpki roots, optional custom CA bundle, optional mTLS)
/// and corporate HTTP proxies (with loopback `NO_PROXY` bypass) to an async `reqwest::ClientBuilder`.
pub fn apply_tls_and_proxy(
    builder: reqwest::ClientBuilder,
) -> Result<reqwest::ClientBuilder, String> {
    let tls = TlsConfig::resolve();
    let proxy = ProxyConfig::resolve();
    // Explicitly select rustls (native + webpki roots enabled via Cargo features) and
    // disable reqwest's implicit env proxy so our explicit NoProxy loopback rules govern.
    let mut b = builder.use_rustls_tls().no_proxy();
    if let Some(ref ca_path) = tls.ca_bundle {
        for cert in load_custom_ca_certs(ca_path)? {
            b = b.add_root_certificate(cert);
        }
    }
    if let Some(identity) =
        load_mtls_identity(tls.client_cert.as_deref(), tls.client_key.as_deref())?
    {
        b = b.identity(identity);
    }
    for p in build_proxies(&proxy)? {
        b = b.proxy(p);
    }
    Ok(b)
}

/// Apply enterprise TLS and corporate HTTP proxies to a blocking `reqwest::blocking::ClientBuilder`.
pub fn apply_tls_and_proxy_blocking(
    builder: reqwest::blocking::ClientBuilder,
) -> Result<reqwest::blocking::ClientBuilder, String> {
    let tls = TlsConfig::resolve();
    let proxy = ProxyConfig::resolve();
    let mut b = builder.use_rustls_tls().no_proxy();
    if let Some(ref ca_path) = tls.ca_bundle {
        for cert in load_custom_ca_certs(ca_path)? {
            b = b.add_root_certificate(cert);
        }
    }
    if let Some(identity) =
        load_mtls_identity(tls.client_cert.as_deref(), tls.client_key.as_deref())?
    {
        b = b.identity(identity);
    }
    for p in build_proxies(&proxy)? {
        b = b.proxy(p);
    }
    Ok(b)
}

/// Produce a secret-scrubbed TLS & proxy diagnostic snapshot for `champ doctor`.
pub fn diagnostic_summary() -> TlsDoctorReport {
    let tls = TlsConfig::resolve();
    let proxy = ProxyConfig::resolve();

    let (ca_bundle_cert_count, ca_bundle_error) = match tls.ca_bundle.as_deref() {
        Some(path) => match load_custom_ca_certs(path) {
            Ok(certs) => (Some(certs.len()), None),
            Err(e) => (None, Some(e)),
        },
        None => (None, None),
    };

    let (mtls_configured, mtls_error) =
        match load_mtls_identity(tls.client_cert.as_deref(), tls.client_key.as_deref()) {
            Ok(Some(_)) => (true, None),
            Ok(None) => (false, None),
            Err(e) => (true, Some(e)),
        };

    TlsDoctorReport {
        root_store: "native + webpki (rustls)".to_string(),
        ca_bundle_path: tls.ca_bundle.map(|p| p.display().to_string()),
        ca_bundle_source: tls.ca_bundle_source.map(str::to_string),
        ca_bundle_cert_count,
        ca_bundle_error,
        mtls_configured,
        mtls_error,
        https_proxy: proxy.https_proxy.map(|u| scrub_secrets_unbounded(&u)),
        http_proxy: proxy.http_proxy.map(|u| scrub_secrets_unbounded(&u)),
        all_proxy: proxy.all_proxy.map(|u| scrub_secrets_unbounded(&u)),
        effective_no_proxy: proxy.effective_no_proxy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_no_proxy_always_preserves_loopback_bypass() {
        assert_eq!(build_effective_no_proxy(None), "localhost,127.0.0.1,::1");
        assert_eq!(
            build_effective_no_proxy(Some(".corp.internal,10.0.0.0/8")),
            ".corp.internal,10.0.0.0/8,localhost,127.0.0.1,::1"
        );
        // Does not duplicate existing entries (case-insensitive).
        assert_eq!(
            build_effective_no_proxy(Some("LOCALHOST, 127.0.0.1")),
            "LOCALHOST,127.0.0.1,::1"
        );
    }

    #[test]
    fn custom_ca_bundle_fails_closed_on_missing_or_malformed_pem() {
        let missing = Path::new("/nonexistent/champ-ca-bundle.pem");
        assert!(load_custom_ca_certs(missing).is_err());

        let dir = std::env::temp_dir().join(format!("champ-tls-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let bad = dir.join("bad.pem");
        fs::write(&bad, "not a pem certificate").unwrap();
        assert!(load_custom_ca_certs(&bad).is_err());

        let empty = dir.join("empty.pem");
        fs::write(&empty, "").unwrap();
        assert!(load_custom_ca_certs(&empty).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mtls_fails_closed_when_only_cert_or_only_key_is_set() {
        let dummy = Path::new("/tmp/dummy.pem");
        assert!(load_mtls_identity(Some(dummy), None).is_err());
        assert!(load_mtls_identity(None, Some(dummy)).is_err());
        assert!(load_mtls_identity(None, None).unwrap().is_none());
    }

    #[test]
    fn diagnostic_summary_scrubs_proxy_credentials_and_surfaces_bad_ca() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_proxy = std::env::var_os("HTTPS_PROXY");
        let prev_ca = std::env::var_os("CHAMP_CA_BUNDLE");
        std::env::set_var("HTTPS_PROXY", "http://alice:supersecret@proxy.corp:8080");
        std::env::set_var("CHAMP_CA_BUNDLE", "/nonexistent/corp-ca.pem");

        let report = diagnostic_summary();

        if let Some(v) = prev_proxy {
            std::env::set_var("HTTPS_PROXY", v);
        } else {
            std::env::remove_var("HTTPS_PROXY");
        }
        if let Some(v) = prev_ca {
            std::env::set_var("CHAMP_CA_BUNDLE", v);
        } else {
            std::env::remove_var("CHAMP_CA_BUNDLE");
        }

        assert_eq!(report.root_store, "native + webpki (rustls)");
        assert_eq!(
            report.https_proxy.as_deref(),
            Some("http://[REDACTED]@proxy.corp:8080")
        );
        assert!(report.ca_bundle_error.is_some());
        assert!(report.effective_no_proxy.contains("127.0.0.1"));
    }

    #[test]
    fn apply_tls_and_proxy_builds_valid_async_and_blocking_clients_with_proxy() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_proxy = std::env::var_os("HTTPS_PROXY");
        let prev_ca = std::env::var_os("CHAMP_CA_BUNDLE");
        let prev_ssl = std::env::var_os("SSL_CERT_FILE");
        let prev_cert = std::env::var_os("CHAMP_CLIENT_CERT");
        let prev_key = std::env::var_os("CHAMP_CLIENT_KEY");
        std::env::set_var("HTTPS_PROXY", "http://proxy.example.internal:8080");
        std::env::remove_var("CHAMP_CA_BUNDLE");
        std::env::remove_var("SSL_CERT_FILE");
        std::env::remove_var("CHAMP_CLIENT_CERT");
        std::env::remove_var("CHAMP_CLIENT_KEY");

        let async_res = apply_tls_and_proxy(reqwest::Client::builder())
            .and_then(|b| b.build().map_err(|e| e.to_string()));
        let blocking_res = apply_tls_and_proxy_blocking(reqwest::blocking::Client::builder())
            .and_then(|b| b.build().map_err(|e| e.to_string()));

        for (k, prev) in [
            ("HTTPS_PROXY", prev_proxy),
            ("CHAMP_CA_BUNDLE", prev_ca),
            ("SSL_CERT_FILE", prev_ssl),
            ("CHAMP_CLIENT_CERT", prev_cert),
            ("CHAMP_CLIENT_KEY", prev_key),
        ] {
            if let Some(v) = prev {
                std::env::set_var(k, v);
            } else {
                std::env::remove_var(k);
            }
        }

        assert!(async_res.is_ok(), "async client build failed: {async_res:?}");
        assert!(
            blocking_res.is_ok(),
            "blocking client build failed: {blocking_res:?}"
        );
    }
}
