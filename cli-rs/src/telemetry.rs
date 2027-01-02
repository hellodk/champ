//! Opt-in OpenTelemetry (OTLP/HTTP JSON) trace and metric exporter (#807).
//!
//! Disabled by default. Enabled when `OTEL_EXPORTER_OTLP_ENDPOINT` is set or
//! `telemetry.otlpEndpoint` is configured in `~/.champ/config.yaml`.
//!
//! Privacy invariant: NEVER exports prompt text, file contents, diffs, tool
//! arguments, or credentials — only structured operational metadata (latency,
//! token counts, USD cost, tool names/outcomes, compaction/policy counters).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct OtlpConfig {
    pub endpoint: String,
    pub service_name: String,
    pub headers: Vec<(String, String)>,
}

impl OtlpConfig {
    /// Resolve OTLP configuration from env (`OTEL_EXPORTER_OTLP_ENDPOINT`) or
    /// `~/.champ/config.yaml` (`telemetry.otlpEndpoint`). Returns `None` when disabled.
    pub fn resolve() -> Option<Self> {
        let endpoint = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(read_config_otlp_endpoint)?;

        let service_name = std::env::var("OTEL_SERVICE_NAME")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "champ-cli".to_string());

        let mut headers = Vec::new();
        if let Ok(raw_hdrs) = std::env::var("OTEL_EXPORTER_OTLP_HEADERS") {
            for pair in raw_hdrs.split(',') {
                if let Some((k, v)) = pair.split_once('=') {
                    let k = k.trim();
                    let v = v.trim();
                    if !k.is_empty() && !v.is_empty() {
                        headers.push((k.to_string(), v.to_string()));
                    }
                }
            }
        }

        Some(Self {
            endpoint: endpoint.trim_end_matches('/').to_string(),
            service_name,
            headers,
        })
    }
}

fn read_config_otlp_endpoint() -> Option<String> {
    let path = crate::config_cmd::config_path();
    let text = std::fs::read_to_string(path).ok()?;
    let doc: serde_yaml::Value = serde_yaml::from_str(&text).ok()?;
    doc.get("telemetry")
        .and_then(|t| t.get("otlpEndpoint").or_else(|| t.get("otlp_endpoint")))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[derive(Debug, Clone)]
pub struct TelemetrySpan {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub name: String,
    pub start_time_unix_nano: u128,
    pub end_time_unix_nano: u128,
    pub ok: bool,
    pub attributes: Vec<(String, TelemetryAttr)>,
}

#[derive(Debug, Clone)]
pub enum TelemetryAttr {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl TelemetryAttr {
    fn to_otlp_value(&self) -> Value {
        match self {
            Self::Str(s) => {
                // Defense in depth: scrub any accidental secret pattern before export.
                let clean = crate::security::scrub_secrets_in_text(s);
                json!({ "stringValue": clean })
            }
            Self::Int(i) => json!({ "intValue": i.to_string() }),
            Self::Float(f) => json!({ "doubleValue": f }),
            Self::Bool(b) => json!({ "boolValue": b }),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TurnMetrics {
    pub duration_ms: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cache_read_tokens: u64,
    pub estimated_cost_usd: f64,
    pub tool_calls: u64,
    pub tool_failures: u64,
    pub compactions: u64,
    pub policy_denials: u64,
    pub model: String,
    pub provider: String,
}

pub fn now_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub fn new_trace_id() -> String {
    crate::security::random_hex(16)
}

pub fn new_span_id() -> String {
    crate::security::random_hex(8)
}

/// Build an OTLP/HTTP JSON `ExportTraceServiceRequest` payload for spans.
pub fn build_otlp_traces_payload(service_name: &str, spans: &[TelemetrySpan]) -> Value {
    let otlp_spans: Vec<Value> = spans
        .iter()
        .map(|s| {
            let attrs: Vec<Value> = s
                .attributes
                .iter()
                .map(|(k, v)| json!({ "key": k, "value": v.to_otlp_value() }))
                .collect();
            let mut obj = json!({
                "traceId": s.trace_id,
                "spanId": s.span_id,
                "name": s.name,
                "kind": 1,
                "startTimeUnixNano": s.start_time_unix_nano.to_string(),
                "endTimeUnixNano": s.end_time_unix_nano.to_string(),
                "attributes": attrs,
                "status": { "code": if s.ok { 1 } else { 2 } }
            });
            if let Some(ref parent) = s.parent_span_id {
                obj["parentSpanId"] = json!(parent);
            }
            obj
        })
        .collect();

    json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [
                    { "key": "service.name", "value": { "stringValue": service_name } },
                    { "key": "service.version", "value": { "stringValue": crate::version_string() } }
                ]
            },
            "scopeSpans": [{
                "scope": { "name": "champ.agent" },
                "spans": otlp_spans
            }]
        }]
    })
}

/// Build an OTLP/HTTP JSON `ExportMetricsServiceRequest` payload for turn metrics.
pub fn build_otlp_metrics_payload(service_name: &str, m: &TurnMetrics) -> Value {
    let now = now_unix_nanos().to_string();
    let common_attrs = json!([
        { "key": "llm.model", "value": { "stringValue": m.model } },
        { "key": "llm.provider", "value": { "stringValue": m.provider } }
    ]);

    let sum_int = |name: &str, unit: &str, val: u64| {
        json!({
            "name": name,
            "unit": unit,
            "sum": {
                "isMonotonic": true,
                "aggregationTemporality": 1,
                "dataPoints": [{
                    "asInt": val.to_string(),
                    "timeUnixNano": now,
                    "attributes": common_attrs
                }]
            }
        })
    };

    let gauge_double = |name: &str, unit: &str, val: f64| {
        json!({
            "name": name,
            "unit": unit,
            "gauge": {
                "dataPoints": [{
                    "asDouble": val,
                    "timeUnixNano": now,
                    "attributes": common_attrs
                }]
            }
        })
    };

    json!({
        "resourceMetrics": [{
            "resource": {
                "attributes": [
                    { "key": "service.name", "value": { "stringValue": service_name } },
                    { "key": "service.version", "value": { "stringValue": crate::version_string() } }
                ]
            },
            "scopeMetrics": [{
                "scope": { "name": "champ.agent" },
                "metrics": [
                    gauge_double("champ.turn.duration_ms", "ms", m.duration_ms as f64),
                    sum_int("champ.tokens.prompt", "1", m.prompt_tokens),
                    sum_int("champ.tokens.completion", "1", m.completion_tokens),
                    sum_int("champ.tokens.cache_read", "1", m.cache_read_tokens),
                    gauge_double("champ.cost.usd", "USD", m.estimated_cost_usd),
                    sum_int("champ.tools.calls", "1", m.tool_calls),
                    sum_int("champ.tools.failures", "1", m.tool_failures),
                    sum_int("champ.compactions", "1", m.compactions),
                    sum_int("champ.policy.denials", "1", m.policy_denials)
                ]
            }]
        }]
    })
}

/// Export spans and metrics to an OTLP/HTTP endpoint asynchronously (best-effort, bounded timeout).
pub async fn export_otlp(
    cfg: &OtlpConfig,
    spans: &[TelemetrySpan],
    metrics: Option<&TurnMetrics>,
) -> Result<(), String> {
    let client = crate::tls::apply_tls_and_proxy(
        reqwest::Client::builder().timeout(Duration::from_secs(3)),
    )
    .map_err(|e| format!("otlp tls config: {e}"))?
    .build()
    .map_err(|e| format!("otlp client build: {e}"))?;

    if !spans.is_empty() {
        let payload = build_otlp_traces_payload(&cfg.service_name, spans);
        let mut req = client
            .post(format!("{}/v1/traces", cfg.endpoint))
            .header("Content-Type", "application/json")
            .json(&payload);
        for (k, v) in &cfg.headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("otlp traces export: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("otlp traces HTTP {}", resp.status()));
        }
    }

    if let Some(m) = metrics {
        let payload = build_otlp_metrics_payload(&cfg.service_name, m);
        let mut req = client
            .post(format!("{}/v1/metrics", cfg.endpoint))
            .header("Content-Type", "application/json")
            .json(&payload);
        for (k, v) in &cfg.headers {
            req = req.header(k, v);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("otlp metrics export: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("otlp metrics HTTP {}", resp.status()));
        }
    }

    Ok(())
}

/// Fire-and-forget export helper used at turn end when OTLP is configured.
pub fn spawn_export_if_enabled(spans: Vec<TelemetrySpan>, metrics: TurnMetrics) {
    let Some(cfg) = OtlpConfig::resolve() else {
        return;
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            let _ = export_otlp(&cfg, &spans, Some(&metrics)).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn otlp_payloads_match_schema_and_scrub_accidental_secrets() {
        let span = TelemetrySpan {
            trace_id: new_trace_id(),
            span_id: new_span_id(),
            parent_span_id: None,
            name: "champ.turn".into(),
            start_time_unix_nano: 1_000,
            end_time_unix_nano: 2_500,
            ok: true,
            attributes: vec![
                ("llm.model".into(), TelemetryAttr::Str("gpt-4.1".into())),
                (
                    "diagnostic".into(),
                    TelemetryAttr::Str("leak sk-proj-abcdefghijklmnopqrstuvwxyz123456".into()),
                ),
            ],
        };
        let trace_json = build_otlp_traces_payload("champ-cli", &[span]);
        let dumped = trace_json.to_string();
        assert!(dumped.contains("\"resourceSpans\""));
        assert!(dumped.contains("\"champ.turn\""));
        assert!(!dumped.contains("sk-proj-abcdefghijklmnopqrstuvwxyz123456"));

        let metrics_json = build_otlp_metrics_payload(
            "champ-cli",
            &TurnMetrics {
                duration_ms: 420,
                prompt_tokens: 1000,
                completion_tokens: 200,
                cache_read_tokens: 600,
                estimated_cost_usd: 0.012,
                tool_calls: 3,
                tool_failures: 1,
                compactions: 0,
                policy_denials: 1,
                model: "gpt-4.1".into(),
                provider: "openai".into(),
            },
        );
        let mdumped = metrics_json.to_string();
        assert!(mdumped.contains("\"resourceMetrics\""));
        assert!(mdumped.contains("champ.cost.usd"));
        assert!(mdumped.contains("champ.policy.denials"));
    }

    #[tokio::test]
    async fn otlp_exporter_posts_valid_traces_and_metrics_to_mock_collector() {
        use http_body_util::{BodyExt, Full};
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper::{Request, Response, StatusCode};
        use hyper_util::rt::TokioIo;
        use std::sync::{Arc, Mutex};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().unwrap();
        let received: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let rec_srv = Arc::clone(&received);

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let rec = Arc::clone(&rec_srv);
                tokio::spawn(async move {
                    let io = TokioIo::new(stream);
                    let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                        let rec = Arc::clone(&rec);
                        async move {
                            let path = req.uri().path().to_string();
                            let body = req.into_body().collect().await.unwrap().to_bytes();
                            let json_val: Value =
                                serde_json::from_slice(&body).unwrap_or(Value::Null);
                            rec.lock().unwrap().push((path, json_val));
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .body(Full::new(bytes::Bytes::from_static(b"{}")))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let cfg = OtlpConfig {
            endpoint: format!("http://{addr}"),
            service_name: "champ-test".into(),
            headers: vec![("X-Custom-Tenant".into(), "eng".into())],
        };
        let trace_id = new_trace_id();
        let root_id = new_span_id();
        let spans = vec![
            TelemetrySpan {
                trace_id: trace_id.clone(),
                span_id: root_id.clone(),
                parent_span_id: None,
                name: "champ.turn".into(),
                start_time_unix_nano: 100,
                end_time_unix_nano: 500,
                ok: true,
                attributes: vec![("llm.model".into(), TelemetryAttr::Str("claude-sonnet".into()))],
            },
            TelemetrySpan {
                trace_id,
                span_id: new_span_id(),
                parent_span_id: Some(root_id),
                name: "champ.tool.exec".into(),
                start_time_unix_nano: 200,
                end_time_unix_nano: 350,
                ok: true,
                attributes: vec![("tool.name".into(), TelemetryAttr::Str("read_file".into()))],
            },
        ];
        let metrics = TurnMetrics {
            duration_ms: 400,
            prompt_tokens: 512,
            completion_tokens: 128,
            cache_read_tokens: 256,
            estimated_cost_usd: 0.004,
            tool_calls: 1,
            tool_failures: 0,
            compactions: 0,
            policy_denials: 0,
            model: "claude-sonnet".into(),
            provider: "anthropic".into(),
        };

        export_otlp(&cfg, &spans, Some(&metrics))
            .await
            .expect("otlp export succeeds");
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;

        let captured = received.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert!(captured.iter().any(|(p, v)| p == "/v1/traces" && v.get("resourceSpans").is_some()));
        assert!(captured.iter().any(|(p, v)| p == "/v1/metrics" && v.get("resourceMetrics").is_some()));
    }
}
