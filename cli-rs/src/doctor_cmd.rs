use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use crate::agent::jobs::{os_isolation_mode, sandbox_status, OsIsolationMode};
use crate::agent::providers::{LlmEndpoint, ProviderKind};
use crate::config_cmd::{self, ConfigCommand};
use crate::index_cmd::{index_cache_path, read_index_manifest};
use crate::index_search::{embeddings_url, resolve_embedding_endpoint};

const MIN_OPENSSH_VERSION: (u32, u32) = (8, 4);

pub fn run_doctor(workspace: &Path) -> (i32, String, String) {
    run_doctor_for_endpoint(workspace, None).0
}

pub fn run_doctor_with_args(workspace: &Path, argv: &[String]) -> (i32, String, String) {
    if let Some(pos) = argv.iter().position(|a| a == "--bundle" || a.starts_with("--bundle=")) {
        let out_path = if let Some(val) = argv[pos].strip_prefix("--bundle=") {
            std::path::PathBuf::from(val)
        } else if let Some(next) = argv.get(pos + 1).filter(|s| !s.starts_with('-')) {
            std::path::PathBuf::from(next)
        } else {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            std::env::temp_dir().join(format!("champ-doctor-bundle-{ts}.tar.gz"))
        };
        return match generate_doctor_bundle(workspace, &out_path) {
            Ok(summary) => (
                0,
                format!("Wrote redacted support bundle to {}\n{summary}", out_path.display()),
                String::new(),
            ),
            Err(e) => (1, String::new(), format!("champ doctor --bundle failed: {e}\n")),
        };
    }
    run_doctor(workspace)
}

/// Generate a fully secret-scrubbed, source-code-free support diagnostic bundle
/// (`.json` or `.tar.gz`) containing OS/arch, version, sandbox/TLS/LSP/MCP probes,
/// and redacted diagnostic log tails (#807).
pub fn generate_doctor_bundle(workspace: &Path, output_path: &Path) -> Result<String, String> {
    let ((exit_code, raw_doctor, _), llm_ok, llm_latency_ms) =
        run_doctor_for_endpoint(workspace, None);
    let scrubbed_doctor = crate::security::scrub_secrets_unbounded(&raw_doctor);
    let (sandboxed, sandbox_label) = sandbox_status();
    let mcp_configs = crate::mcp_client::load_mcp_configs(workspace);
    let mcp_names: Vec<serde_json::Value> = mcp_configs
        .iter()
        .map(|c| {
            serde_json::json!({
                "name": c.name,
                "transport": format!("{:?}", c.transport).to_ascii_lowercase()
            })
        })
        .collect();

    let diag_tail = crate::diag_log::tail_lines(50)
        .into_iter()
        .map(|line| crate::security::scrub_secrets_unbounded(&line))
        .collect::<Vec<_>>();

    let (_, exported_cfg, _) =
        config_cmd::run_config(workspace, ConfigCommand::Export { redact: true });
    let scrubbed_cfg = crate::security::scrub_secrets_unbounded(&exported_cfg);

    let bundle_doc = serde_json::json!({
        "schemaVersion": 1,
        "generatedAtUnixSecs": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        "version": crate::version_string(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "doctorExitCode": exit_code,
        "llmReachable": llm_ok,
        "llmLatencyMs": llm_latency_ms,
        "sandbox": {
            "active": sandboxed,
            "status": sandbox_label,
            "mode": format!("{:?}", os_isolation_mode()).to_ascii_lowercase(),
        },
        "tls": crate::tls::diagnostic_summary(),
        "mcpServers": mcp_names,
        "redactedConfigSummary": scrubbed_cfg,
        "doctorReport": scrubbed_doctor,
        "recentDiagnostics": diag_tail,
    });

    let json_bytes = serde_json::to_vec_pretty(&bundle_doc)
        .map_err(|e| format!("serialize doctor bundle: {e}"))?;

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create output dir {}: {e}", parent.display()))?;
        }
    }

    let is_tar_gz = output_path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".tar.gz") || n.ends_with(".tgz"));

    if is_tar_gz {
        let tar = build_single_file_tar("doctor-bundle.json", &json_bytes);
        let gz = gzip_store_bytes(&tar);
        crate::security::write_atomic_secure(output_path, &gz, true)?;
    } else {
        crate::security::write_atomic_secure(output_path, &json_bytes, true)?;
    }

    Ok(format!(
        "Bundle size: {} bytes (redacted, source-free)\n",
        std::fs::metadata(output_path).map(|m| m.len()).unwrap_or(0)
    ))
}

fn build_single_file_tar(name: &str, data: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 512];
    let name_bytes = name.as_bytes();
    let nlen = name_bytes.len().min(100);
    header[..nlen].copy_from_slice(&name_bytes[..nlen]);
    header[100..108].copy_from_slice(b"0000600\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    let size_oct = format!("{:011o}\0", data.len());
    header[124..136].copy_from_slice(size_oct.as_bytes());
    let mtime = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mtime_oct = format!("{mtime:011o}\0");
    header[136..148].copy_from_slice(mtime_oct.as_bytes());
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let checksum: u32 = header.iter().map(|&b| b as u32).sum();
    let chk_oct = format!("{checksum:06o}\0 ");
    header[148..156].copy_from_slice(chk_oct.as_bytes());

    let mut tar = Vec::with_capacity(512 + data.len() + 1536);
    tar.extend_from_slice(&header);
    tar.extend_from_slice(data);
    let pad = (512 - (data.len() % 512)) % 512;
    tar.resize(tar.len() + pad, 0);
    // Two 512-byte zero blocks mark end-of-archive.
    tar.resize(tar.len() + 1024, 0);
    tar
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Produce a valid RFC 1952 gzip stream using DEFLATE stored blocks (zero external deps).
fn gzip_store_bytes(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 32);
    // Gzip header: ID1, ID2, CM=8 (deflate), FLG=0, MTIME=0, XFL=0, OS=255
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff]);
    let chunks: Vec<&[u8]> = if data.is_empty() {
        vec![&[][..]]
    } else {
        data.chunks(65_535).collect()
    };
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_final = if idx + 1 == chunks.len() { 1u8 } else { 0u8 };
        out.push(is_final); // BFINAL + BTYPE=00 (stored)
        let len = chunk.len() as u16;
        let nlen = !len;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&crc32_ieee(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// Run Champ Doctor, optionally probing the caller's active in-session `LlmEndpoint`
/// instead of only the saved default assignment. Returns `((exit_code, stdout, stderr), llm_ok, llm_latency_ms)`.
pub fn run_doctor_for_endpoint(
    workspace: &Path,
    active_ep: Option<&LlmEndpoint>,
) -> ((i32, String, String), bool, Option<u64>) {
    let mut out = String::from("Champ Doctor (native)\n===================\n");
    let mut ok = true;
    let mut llm_ok = false;
    let mut llm_latency_ms = None;
    let (_, cfg_out, _) = config_cmd::run_config(workspace, ConfigCommand::Doctor);
    out.push_str(&cfg_out);
    if cfg_out.contains("FAIL") {
        ok = false;
    }
    let ep = match active_ep {
        Some(e) => Ok(e.clone()),
        None => crate::agent::llm::resolve_endpoint(),
    };
    match ep {
        Ok(e) => {
            let source = if active_ep.is_some() { " (active)" } else { "" };
            let ep_label = if !e.name.is_empty() {
                format!("{} · {}", e.name, e.base_url)
            } else {
                e.base_url.clone()
            };
            out.push_str(&format!("ok\tllm\t{ep_label} / {}{source}\n", e.model));
            match probe_llm_health(&e) {
                Ok((ms, detail)) => {
                    llm_ok = true;
                    llm_latency_ms = Some(ms);
                    out.push_str(&format!(
                        "ok\tllm_http\t{} reachable ({ms}ms{})\n",
                        e.base_url,
                        if detail.is_empty() {
                            String::new()
                        } else {
                            format!(", {detail}")
                        }
                    ));
                }
                Err(reason) => {
                    ok = false;
                    out.push_str(&format!(
                        "FAIL\tllm_http\t{} — {reason}\n  fix: Ensure your LLM server is running and reachable, or verify credentials with `champ provider test {}`.\n",
                        e.base_url, e.id
                    ));
                }
            }
        }
        Err(msg) => {
            ok = false;
            out.push_str(&format!(
                "FAIL\tllm\t{msg}\n  fix: Run `champ setup --yes --ollama` or `champ provider add <id> --base-url <url>`.\n"
            ));
        }
    }
    match resolve_embedding_endpoint() {
        Ok(emb) => {
            let probe = probe_embedding_health(&emb.base_url, &emb.model, emb.api_key.as_deref());
            match probe {
                Ok(dim) => out.push_str(&format!(
                    "ok\tembeddings\t{} / {} (dim={dim})\n",
                    emb.base_url, emb.model
                )),
                Err(reason) => out.push_str(&format!(
                    "warn\tembeddings\t{} / {} — unreachable ({reason})\n  fix: Start your embedding service or pull `{}` (e.g. `ollama pull {}`).\n",
                    emb.base_url, emb.model, emb.model, emb.model
                )),
            }
        }
        Err(msg) => {
            out.push_str(&format!(
                "warn\tembeddings\tnot configured ({msg})\n  fix: Run `champ setup` or set CHAMP_EMBEDDING_MODEL.\n"
            ));
        }
    }
    let idx_path = index_cache_path(workspace);
    if let Some(m) = read_index_manifest(&idx_path) {
        out.push_str(&format!(
            "ok\tindex\t{} files, {} chunks ({})\n",
            m.files.len(),
            m.chunk_count,
            m.embedding_model_id
        ));
    } else {
        out.push_str("ok\tindex\tno workspace index built (run `champ index --rebuild`)\n");
    }

    // OS isolation (Bubblewrap) check (#440, #493)
    let iso_mode = os_isolation_mode();
    let (iso_active, iso_note) = sandbox_status();
    if iso_active {
        out.push_str(&format!("ok\tisolation\t{iso_note}\n"));
    } else if iso_mode == OsIsolationMode::Required {
        ok = false;
        out.push_str(&format!(
            "FAIL\tisolation\t{iso_note}\n  fix: Install bubblewrap (`sudo apt install bubblewrap` / `sudo dnf install bubblewrap`) and enable unprivileged user namespaces, or set CHAMP_REQUIRE_OS_ISOLATION=0.\n"
        ));
    } else if iso_mode == OsIsolationMode::Disabled {
        out.push_str(&format!("warn\tisolation\t{iso_note}\n"));
    } else {
        out.push_str(&format!(
            "warn\tisolation\t{iso_note}\n  fix: Install bubblewrap (`sudo apt install bubblewrap` / `sudo dnf install bubblewrap`) for OS-level shell sandboxing.\n"
        ));
    }

    // Policy layer validation check (#494)
    match crate::policy_cmd::load_policy_layers_struct(workspace, None) {
        Ok(layers) => {
            if !layers.warnings.is_empty() {
                for w in &layers.warnings {
                    out.push_str(&format!("warn\tpolicy\t{w}\n"));
                }
            } else {
                let total = layers.managed.len()
                    + layers.user.len()
                    + layers.project.len()
                    + layers.session.len();
                out.push_str(&format!("ok\tpolicy\t{total} policy rule(s) loaded\n"));
            }
        }
        Err(e) => {
            ok = false;
            out.push_str(&format!("FAIL\tpolicy\t{e}\n"));
        }
    }

    // Local & SSH workflow dependency checks
    if !check_git_dependency(workspace, &mut out) {
        ok = false;
    }
    check_rg_dependency(&mut out);
    check_ssh_dependency(&mut out);
    check_lsp_dependencies(&mut out);
    check_keyring_availability(&mut out);
    check_tls_and_proxy(&mut out, &mut ok);

    if std::env::var("JIRA_API_TOKEN").is_ok() || std::env::var("ATLASSIAN_API_TOKEN").is_ok() {
        out.push_str("ok\tintegrations\tJira credentials present\n");
    } else {
        out.push_str("ok\tintegrations\tJira not configured (optional)\n");
    }
    (
        (if ok { 0 } else { 1 }, out, String::new()),
        llm_ok,
        llm_latency_ms,
    )
}

fn check_tls_and_proxy(out: &mut String, ok: &mut bool) {
    let report = crate::tls::diagnostic_summary();
    out.push_str(&format!("ok\ttls\troot store: {}\n", report.root_store));
    if let Some(ref err) = report.ca_bundle_error {
        *ok = false;
        out.push_str(&format!(
            "fail\ttls\tcustom CA bundle invalid ({err}) — verify PEM format and file permissions for CHAMP_CA_BUNDLE / SSL_CERT_FILE / tls.caBundle\n"
        ));
    } else if let Some(ref path) = report.ca_bundle_path {
        let count = report.ca_bundle_cert_count.unwrap_or(0);
        let src = report.ca_bundle_source.as_deref().unwrap_or("config");
        out.push_str(&format!(
            "ok\ttls\tcustom CA bundle loaded ({count} cert(s) from {src}: {path})\n"
        ));
    }
    if let Some(ref err) = report.mtls_error {
        *ok = false;
        out.push_str(&format!(
            "fail\ttls\tmTLS config invalid ({err}) — configure both CHAMP_CLIENT_CERT/tls.clientCert and CHAMP_CLIENT_KEY/tls.clientKey\n"
        ));
    } else if report.mtls_configured {
        out.push_str("ok\ttls\tmTLS client identity loaded\n");
    }
    let active_proxies: Vec<String> = [
        ("HTTPS_PROXY", report.https_proxy.as_deref()),
        ("HTTP_PROXY", report.http_proxy.as_deref()),
        ("ALL_PROXY", report.all_proxy.as_deref()),
    ]
    .into_iter()
    .filter_map(|(k, v)| v.map(|url| format!("{k}={url}")))
    .collect();
    if active_proxies.is_empty() {
        out.push_str(&format!(
            "ok\tproxy\tdirect (no proxy configured; NO_PROXY={})\n",
            report.effective_no_proxy
        ));
    } else {
        out.push_str(&format!(
            "ok\tproxy\t{} (NO_PROXY={})\n",
            active_proxies.join(", "),
            report.effective_no_proxy
        ));
    }
}

pub fn probe_llm_health(ep: &LlmEndpoint) -> Result<(u64, String), String> {
    let client = crate::tls::apply_tls_and_proxy_blocking(
        reqwest::blocking::Client::builder().timeout(Duration::from_secs(3)),
    )?
    .build()
    .map_err(|e| e.to_string())?;
    let trimmed = ep.base_url.trim().trim_end_matches('/');
    let started = Instant::now();
    let req = match ep.kind {
        ProviderKind::Ollama => {
            let base = trimmed.trim_end_matches("/v1");
            client.get(format!("{base}/api/tags"))
        }
        ProviderKind::Anthropic => {
            let mut r = client
                .get(format!("{trimmed}/v1/models"))
                .header("anthropic-version", "2023-06-01");
            if let Some(ref k) = ep.api_key {
                if !k.is_empty() {
                    r = r.header("x-api-key", k);
                }
            }
            r
        }
        ProviderKind::Gemini => {
            let mut r = client.get(format!("{trimmed}/v1beta/models"));
            if let Some(ref k) = ep.api_key {
                if !k.is_empty() {
                    r = r.query(&[("key", k.as_str())]);
                }
            }
            r
        }
        _ => {
            let base = trimmed.trim_end_matches("/v1");
            let mut r = client.get(format!("{base}/v1/models"));
            if let Some(ref k) = ep.api_key {
                if !k.is_empty() {
                    r = r.bearer_auth(k);
                }
            }
            r
        }
    };
    let resp = req.send().map_err(|e| e.to_string())?;
    let ms = started.elapsed().as_millis() as u64;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    let body: serde_json::Value = resp.json().unwrap_or(serde_json::Value::Null);
    let model_names: Vec<String> = body
        .get("models")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    m.get("name")
                        .or_else(|| m.get("model"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .collect()
        })
        .or_else(|| {
            body.get("data").and_then(|v| v.as_array()).map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(str::to_string))
                    .collect()
            })
        })
        .unwrap_or_default();
    let count = if model_names.is_empty() {
        body.get("models")
            .and_then(|v| v.as_array())
            .or_else(|| body.get("data").and_then(|v| v.as_array()))
            .map(|a| a.len())
    } else {
        Some(model_names.len())
    };
    let mut detail = count.map(|n| format!("{n} model(s)")).unwrap_or_default();
    if !model_names.is_empty()
        && !ep.model.trim().is_empty()
        && !model_names.iter().any(|m| {
            m == &ep.model
                || m.strip_suffix(":latest") == Some(ep.model.as_str())
                || ep.model.strip_suffix(":latest") == Some(m.as_str())
        })
    {
        let preview = model_names
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        detail = format!(
            "{detail}; WARNING: assigned model '{}' not served (serving: {preview})",
            ep.model
        );
    }
    Ok((ms, detail))
}

fn check_git_dependency(workspace: &Path, out: &mut String) -> bool {
    match Command::new("git").arg("--version").output() {
        Ok(res) if res.status.success() => {
            let ver = String::from_utf8_lossy(&res.stdout).trim().to_string();
            let in_repo = Command::new("git")
                .args(["rev-parse", "--is-inside-work-tree"])
                .current_dir(workspace)
                .output()
                .ok()
                .is_some_and(|o| {
                    o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true"
                });
            let repo_note = if in_repo {
                "git repository detected"
            } else {
                "not inside a git repository"
            };
            out.push_str(&format!("ok\tdep:git\t{ver} ({repo_note})\n"));
            true
        }
        _ => {
            out.push_str(
                "FAIL\tdep:git\tgit binary not found on PATH\n  fix: Install Git — Debian/Ubuntu: `sudo apt install git`, Fedora/RHEL: `sudo dnf install git`, macOS: `xcode-select --install` (or `brew install git`), Windows: `winget install Git.Git`.\n",
            );
            false
        }
    }
}

fn check_rg_dependency(out: &mut String) {
    match Command::new("rg").arg("--version").output() {
        Ok(res) if res.status.success() => {
            let line = String::from_utf8_lossy(&res.stdout)
                .lines()
                .next()
                .unwrap_or("ripgrep")
                .trim()
                .to_string();
            out.push_str(&format!("ok\tdep:rg\t{line}\n"));
        }
        _ => {
            out.push_str(
                "warn\tdep:rg\tripgrep (`rg`) not found on PATH (optional; built-in grep_search uses Rust walkdir/regex)\n  fix: Install ripgrep — Debian/Ubuntu: `sudo apt install ripgrep`, Fedora/RHEL: `sudo dnf install ripgrep`, macOS: `brew install ripgrep`, Windows: `winget install BurntSushi.ripgrep.MSVC`, or `cargo install ripgrep`.\n",
            );
        }
    }
}

pub fn parse_openssh_version(raw: &str) -> Option<(u32, u32)> {
    let idx = raw.find("OpenSSH_")?;
    let rest = &raw[idx + "OpenSSH_".len()..];
    let rest = rest.strip_prefix("for_Windows_").unwrap_or(rest);
    let digit_start = rest.find(|c: char| c.is_ascii_digit())?;
    let mut parts = rest[digit_start..].split('.');
    let major: u32 = parts
        .next()?
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    let minor: u32 = parts
        .next()?
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    Some((major, minor))
}

pub fn check_openssh_meets_min(raw: &str) -> Result<(u32, u32), String> {
    let ver = parse_openssh_version(raw)
        .ok_or_else(|| format!("unrecognized OpenSSH version string: {}", raw.trim()))?;
    if ver < MIN_OPENSSH_VERSION {
        return Err(format!(
            "OpenSSH {}.{} is below minimum {}.{} (required for modern SSH host keys & socket forwarding)",
            ver.0, ver.1, MIN_OPENSSH_VERSION.0, MIN_OPENSSH_VERSION.1
        ));
    }
    Ok(ver)
}

fn check_ssh_dependency(out: &mut String) {
    match Command::new("ssh").arg("-V").output() {
        Ok(res) => {
            let stderr = String::from_utf8_lossy(&res.stderr);
            let stdout = String::from_utf8_lossy(&res.stdout);
            let combined = if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            };
            match check_openssh_meets_min(combined) {
                Ok((maj, min)) => {
                    out.push_str(&format!("ok\tdep:ssh\tOpenSSH {maj}.{min} (>= 8.4 ok)\n"));
                }
                Err(reason) => {
                    out.push_str(&format!(
                        "warn\tdep:ssh\t{reason}\n  fix: Upgrade OpenSSH >= 8.4 — Debian/Ubuntu: `sudo apt install openssh-client`, Fedora/RHEL: `sudo dnf install openssh-clients`, macOS: `brew install openssh`, Windows: `Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0`.\n"
                    ));
                }
            }
        }
        Err(_) => {
            out.push_str(
                "warn\tdep:ssh\t`ssh` not found on PATH (needed for SSH remote development & `champ connect`)\n  fix: Install OpenSSH >= 8.4 — Debian/Ubuntu: `sudo apt install openssh-client`, Fedora/RHEL: `sudo dnf install openssh-clients`, macOS: `brew install openssh`, Windows: enable OpenSSH Client optional feature.\n",
            );
        }
    }
}

fn probe_cmd_version(bin: &str, flag: &str) -> Option<String> {
    let out = Command::new(bin).arg(flag).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        Some("available".to_string())
    } else {
        Some(line.to_string())
    }
}

fn check_lsp_dependencies(out: &mut String) {
    let ra = probe_cmd_version("rust-analyzer", "--version");
    let mut extras = Vec::new();
    for (bin, flag) in [
        ("typescript-language-server", "--version"),
        ("pyright-langserver", "--version"),
        ("gopls", "version"),
    ] {
        if probe_cmd_version(bin, flag).is_some() {
            extras.push(bin);
        }
    }
    match ra {
        Some(ver) => {
            let extra_note = if extras.is_empty() {
                String::new()
            } else {
                format!("; also found: {}", extras.join(", "))
            };
            out.push_str(&format!("ok\tdep:lsp\t{ver}{extra_note}\n"));
        }
        None => {
            let extra_note = if extras.is_empty() {
                "none".to_string()
            } else {
                extras.join(", ")
            };
            out.push_str(&format!(
                "warn\tdep:lsp\trust-analyzer not found on PATH (other LSPs detected: {extra_note})\n  fix: Install LSP servers as needed — Rust: `rustup component add rust-analyzer`, TypeScript: `pnpm add -g typescript-language-server typescript`, Python: `pipx install pyright`, Go: `go install golang.org/x/tools/gopls@latest`.\n"
            ));
        }
    }
}

fn check_keyring_availability(out: &mut String) {
    #[cfg(target_os = "macos")]
    {
        if Path::new("/usr/bin/security").exists() {
            out.push_str("ok\tdep:keyring\tmacOS Keychain (`/usr/bin/security`) available (Rust CLI uses env credentials / `providers.json` kind=env)\n");
        } else {
            out.push_str("warn\tdep:keyring\tmacOS Keychain CLI unavailable\n  fix: Use env credentials (`--api-key-env` or `CHAMP_API_KEY`).\n");
        }
        return;
    }
    #[cfg(target_os = "windows")]
    {
        out.push_str("ok\tdep:keyring\tWindows Credential Manager available (Rust CLI uses env credentials / `providers.json` kind=env)\n");
        return;
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let has_dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
        let has_secret_tool = Command::new("secret-tool")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if has_dbus && has_secret_tool {
            out.push_str("ok\tdep:keyring\tD-Bus Secret Service (`secret-tool`) available (Rust CLI uses env credentials / `providers.json` kind=env)\n");
        } else {
            let reason = if !has_secret_tool && !has_dbus {
                "neither `secret-tool` nor D-Bus session bus detected"
            } else if !has_secret_tool {
                "`secret-tool` not found on PATH"
            } else {
                "no D-Bus session bus (`DBUS_SESSION_BUS_ADDRESS` unset, typical in headless/SSH sessions)"
            };
            out.push_str(&format!(
                "warn\tdep:keyring\tOS keyring unavailable ({reason})\n  fix: Install `libsecret-tools` and `gnome-keyring` (`sudo apt install libsecret-tools gnome-keyring`) for desktop keyring, or use `--api-key-env` / `CHAMP_API_KEY` for headless & SSH workflows.\n"
            ));
        }
    }
}

fn probe_embedding_health(
    base_url: &str,
    model: &str,
    api_key: Option<&str>,
) -> Result<usize, String> {
    let url = embeddings_url(base_url);
    let client = crate::tls::apply_tls_and_proxy_blocking(
        reqwest::blocking::Client::builder().timeout(Duration::from_secs(3)),
    )?
    .build()
    .map_err(|e| e.to_string())?;
    let mut req = client.post(url).json(&serde_json::json!({
        "model": model,
        "input": "champ doctor probe"
    }));
    if let Some(k) = api_key {
        if !k.is_empty() {
            req = req.bearer_auth(k);
        }
    }
    let resp = req.send().map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let val: serde_json::Value = resp.json().map_err(|e| e.to_string())?;
    let dim = val
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|o| o.get("embedding"))
        .and_then(|e| e.as_array())
        .map(|a| a.len())
        .ok_or_else(|| "missing embedding vector".to_string())?;
    Ok(dim)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_openssh_version_handles_unix_older_and_windows_banners() {
        assert_eq!(
            parse_openssh_version("OpenSSH_9.6p1 Ubuntu-3ubuntu13.5, OpenSSL 3.0.13"),
            Some((9, 6))
        );
        assert_eq!(
            parse_openssh_version("OpenSSH_8.2p1, LibreSSL 3.0.2"),
            Some((8, 2))
        );
        assert_eq!(
            parse_openssh_version("OpenSSH_for_Windows_8.6p1, LibreSSL 3.4.3"),
            Some((8, 6))
        );
        assert_eq!(
            check_openssh_meets_min("OpenSSH_9.6p1 Ubuntu-3ubuntu13.5, OpenSSL 3.0.13"),
            Ok((9, 6))
        );
        assert!(check_openssh_meets_min("OpenSSH_8.2p1, LibreSSL 3.0.2").is_err());
        assert_eq!(
            check_openssh_meets_min("OpenSSH_for_Windows_8.6p1, LibreSSL 3.4.3"),
            Ok((8, 6))
        );
    }

    #[test]
    fn doctor_bundle_redacts_secrets_and_excludes_workspace_source_contents() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let base = std::env::temp_dir().join(format!("champ-doctor-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let home = base.join("home");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::create_dir_all(home.join(".champ/logs")).unwrap();
        std::fs::write(
            ws.join("src/secret_code.rs"),
            "const PROPRIETARY_MARKER_998877: &str = \"super_secret_business_logic\";\n",
        )
        .unwrap();
        std::fs::write(
            home.join(".champ/logs/champ.log"),
            "2026-01-01 auth failed with sk-proj-supersecretkey1234567890abcdef\n",
        )
        .unwrap();

        let prev_home = std::env::var("CHAMP_HOME").ok();
        let prev_key = std::env::var("OPENAI_API_KEY").ok();
        std::env::set_var("CHAMP_HOME", &home);
        std::env::set_var("OPENAI_API_KEY", "sk-live-secret999999999999999999999");

        let json_out = base.join("bundle.json");
        generate_doctor_bundle(&ws, &json_out).expect("json bundle");
        let raw = std::fs::read_to_string(&json_out).unwrap();
        assert!(!raw.contains("sk-proj-supersecretkey1234567890abcdef"));
        assert!(!raw.contains("sk-live-secret999999999999999999999"));
        assert!(!raw.contains("PROPRIETARY_MARKER_998877"));
        assert!(!raw.contains("super_secret_business_logic"));
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid bundle JSON");
        assert_eq!(parsed["schemaVersion"], 1);
        assert!(parsed["sandbox"]["status"].is_string());

        let tgz_out = base.join("bundle.tar.gz");
        generate_doctor_bundle(&ws, &tgz_out).expect("tar.gz bundle");
        let gz_bytes = std::fs::read(&tgz_out).unwrap();
        assert_eq!(&gz_bytes[..2], &[0x1f, 0x8b], "valid gzip magic");

        if let Some(v) = prev_home {
            std::env::set_var("CHAMP_HOME", v);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        if let Some(v) = prev_key {
            std::env::set_var("OPENAI_API_KEY", v);
        } else {
            std::env::remove_var("OPENAI_API_KEY");
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
