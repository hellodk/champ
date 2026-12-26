# Ollama and OpenAI-Compatible Endpoint Smoke Tests

This document describes the repeatable compatibility smoke tests for Champ's **existing** endpoint paths (`cli-rs/tests/endpoint_compat_smoke.rs`). No additional provider integrations are added.

## 1. Test Coverage

The smoke suite verifies both supported paths:

- **Ollama chat path**: request/response handling, model selection, tool-call parsing, error classification, and cancellation.
- **OpenAI-compatible path**: request/response and SSE streaming, model selection, tool-call parsing, error classification, and cancellation.

## 2. Error Classification

Failures are explicitly distinguished into four categories:

| Category | Trigger Example |
|---|---|
| `connection` | Connection refused, DNS failure, timeout, reset |
| `authentication` | HTTP `401` / `403`, invalid or missing API key |
| `model_not_found` | HTTP `404` or body mentioning unknown/missing model |
| `protocol_incompatible` | Non-JSON / malformed SSE response, missing required fields |

Credentials (`api_key`, `Authorization: Bearer ...`) are **never** printed in error messages or logs.

## 3. Running Locally

### Deterministic mock suite (no network or credentials required)

```bash
cd cli-rs
cargo test --test endpoint_compat_smoke
```

### Optional live smoke tests

Set the relevant environment variables and run the ignored live tests:

| Variable | Purpose |
|---|---|
| `CHAMP_OLLAMA_BASE_URL` | Local Ollama server base URL (e.g., `http://127.0.0.1:11434`) |
| `CHAMP_OLLAMA_MODEL` | Installed Ollama model name to test |
| `CHAMP_OPENAI_BASE_URL` | OpenAI-compatible base URL (e.g., `http://127.0.0.1:8000/v1`) |
| `CHAMP_OPENAI_MODEL` | Model name available on the endpoint |
| `CHAMP_OPENAI_API_KEY` | Optional bearer token (never printed) |

```bash
cd cli-rs
cargo test --test endpoint_compat_smoke -- --ignored --nocapture
```

## 4. Opt-In CI Job

Run `.github/workflows/endpoint-smoke.yml` manually via **Actions → Endpoint Compatibility Smoke → Run workflow**. It does not run on routine PRs.
