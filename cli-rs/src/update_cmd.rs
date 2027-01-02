//! Native `champ update` implementation (check, dry-run, pure-Rust RSA-SHA256 signed release
//! verification & hardened extraction, and opt-in git source build).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use reqwest::blocking::Client;
use serde_json::Value;

use crate::config_cmd::champ_home;
use crate::release_signing::{
    parse_checksum_file, verify_signature as verify_rsa_signature, DEFAULT_RELEASE_PUBLIC_KEY,
};
use crate::security::{
    random_hex, sha256_bytes, strip_sensitive_env_std, try_random_hex, write_atomic_secure,
};
use crate::version_string;

pub const DEFAULT_UPDATE_REPO: &str = "https://github.com/hellodk/champ.git";
pub const DEFAULT_RELEASE_PUBLIC_KEY_PEM: &str = DEFAULT_RELEASE_PUBLIC_KEY;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateOptions {
    pub check: bool,
    pub dry_run: bool,
    pub force: bool,
    pub from_source: bool,
    pub allow_unsigned: bool,
    pub git_ref: Option<String>,
    pub repo: Option<String>,
    pub prefix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseTarget {
    pub tag: String,
    pub version: String,
    pub asset_name: String,
    pub asset_url: String,
    pub checksum_url: Option<String>,
    pub signature_url: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ReleaseLookup {
    pub target: Option<ReleaseTarget>,
    pub unsigned: bool,
    pub missing_platform_asset: bool,
}

#[derive(Debug, Clone)]
pub struct HttpResponseData {
    pub status: u16,
    pub body: Vec<u8>,
}

pub trait UpdateTransport {
    fn get_bytes(&self, url: &str) -> Result<HttpResponseData, String>;
    fn run_command(
        &self,
        program: &str,
        args: &[&str],
        cwd: &Path,
    ) -> Result<(i32, String, String), String>;
    fn verify_signature(
        &self,
        checksum_bytes: &[u8],
        sig_bytes: &[u8],
        pubkey_pem: &str,
    ) -> Result<(), String>;
}

pub struct RealUpdateTransport;

fn is_local_http_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "http"
            && u.username().is_empty()
            && u.password().is_none()
            && matches!(
                u.host_str(),
                Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
            )
    })
}

fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(src) = cur {
        let msg = src.to_string();
        if !parts.last().is_some_and(|prev| prev.contains(&msg)) {
            parts.push(msg);
        }
        cur = src.source();
    }
    parts.join(": ")
}

fn github_api_bearer_token(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("api.github.com") {
        return None;
    }
    std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

impl UpdateTransport for RealUpdateTransport {
    fn get_bytes(&self, url: &str) -> Result<HttpResponseData, String> {
        let allow_local_http = is_local_http_url(url);
        let mut builder = crate::tls::apply_tls_and_proxy_blocking(
            Client::builder()
                .connect_timeout(std::time::Duration::from_secs(15))
                .timeout(std::time::Duration::from_secs(120))
                .user_agent("champ-cli")
                .https_only(!allow_local_http),
        )?;
        if allow_local_http {
            builder = builder.redirect(reqwest::redirect::Policy::none());
        }
        let client = builder.build().map_err(|e| format_error_chain(&e))?;
        let token = github_api_bearer_token(url);
        let max_attempts = if allow_local_http { 1 } else { 3 };
        let mut last_err = String::new();

        for attempt in 1..=max_attempts {
            let mut req = client
                .get(url)
                .header("Accept", "application/vnd.github+json");
            if let Some(ref tok) = token {
                req = req.bearer_auth(tok);
            }
            match req.send() {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let body = resp.bytes().map_err(|e| format_error_chain(&e))?.to_vec();
                    return Ok(HttpResponseData { status, body });
                }
                Err(e) => {
                    last_err = format_error_chain(&e);
                    if attempt < max_attempts {
                        let backoff_ms = 500u64 * (1u64 << (attempt - 1));
                        std::thread::sleep(std::time::Duration::from_millis(backoff_ms));
                    }
                }
            }
        }
        Err(last_err)
    }

    fn run_command(
        &self,
        program: &str,
        args: &[&str],
        cwd: &Path,
    ) -> Result<(i32, String, String), String> {
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(cwd);
        strip_sensitive_env_std(&mut cmd);
        let out = cmd.output().map_err(|e| e.to_string())?;
        Ok((
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ))
    }

    fn verify_signature(
        &self,
        checksum_bytes: &[u8],
        sig_bytes: &[u8],
        pubkey_pem: &str,
    ) -> Result<(), String> {
        verify_rsa_sha256_native(checksum_bytes, sig_bytes, pubkey_pem)
    }
}

pub fn verify_rsa_sha256_native(
    checksum_bytes: &[u8],
    sig_bytes: &[u8],
    pubkey_pem: &str,
) -> Result<(), String> {
    if sig_bytes.is_empty() {
        return Err("checksum signature is empty".into());
    }
    if verify_rsa_signature(checksum_bytes, sig_bytes, pubkey_pem) {
        Ok(())
    } else {
        Err("checksum signature is invalid".into())
    }
}

fn create_private_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn set_executable_mode(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn write_atomic_executable(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    write_atomic_secure(dest, bytes, false)?;
    set_executable_mode(dest)
}

/// Smoke-test `staged_bin --version` before replacing `bin_dest` so a broken build never clobbers
/// an existing working installation.
fn verify_and_install_binary(
    staged_bin: &Path,
    bin_dest: &Path,
    transport: &dyn UpdateTransport,
    workdir: &Path,
) -> Result<(), String> {
    set_executable_mode(staged_bin)?;
    let staged_str = staged_bin.to_string_lossy().to_string();
    let probe_dir = staged_bin.parent().unwrap_or(workdir);
    let (ver_code, _, ver_err) = transport.run_command(&staged_str, &["--version"], probe_dir)?;
    if ver_code != 0 {
        return Err(format!(
            "staged binary failed --version verification: {}",
            ver_err.trim()
        ));
    }
    let bin_bytes = fs::read(staged_bin).map_err(|e| e.to_string())?;
    if let Some(parent) = bin_dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    #[cfg(windows)]
    {
        if bin_dest.exists() {
            let mut old_name = bin_dest.as_os_str().to_os_string();
            old_name.push(".old");
            let backup_path = PathBuf::from(old_name);
            let _ = fs::remove_file(&backup_path);
            fs::rename(bin_dest, &backup_path).map_err(|e| {
                format!(
                    "failed to stage existing binary {} before update: {e}",
                    bin_dest.display()
                )
            })?;
            if let Err(err) = write_atomic_executable(bin_dest, &bin_bytes) {
                let _ = fs::rename(&backup_path, bin_dest);
                return Err(err);
            }
            let _ = fs::remove_file(&backup_path);
            return Ok(());
        }
    }
    write_atomic_executable(bin_dest, &bin_bytes)
}

pub fn current_platform_triple() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        (os, arch) => Err(format!(
            "unsupported platform {os}/{arch} for native release binaries"
        )),
    }
}

fn expected_binary_name() -> &'static str {
    if cfg!(windows) {
        "champ.exe"
    } else {
        "champ"
    }
}

pub fn parse_update_options(argv: &[String]) -> Result<UpdateOptions, String> {
    let mut opts = UpdateOptions::default();
    let mut i = 1usize; // skip "update"
    while i < argv.len() {
        let arg = argv[i].as_str();
        let mut name = arg.to_string();
        let mut inline: Option<String> = None;
        if arg.starts_with("--") {
            if let Some(eq) = arg.find('=') {
                name = arg[..eq].to_string();
                inline = Some(arg[eq + 1..].to_string());
            }
        }
        let take_val =
            |i: &mut usize, inline: Option<String>, flag: &str| -> Result<String, String> {
                if let Some(v) = inline {
                    return Ok(v);
                }
                let Some(next) = argv.get(*i + 1) else {
                    return Err(format!("missing value for {flag}"));
                };
                if next.starts_with('-') {
                    return Err(format!(
                        "missing value for {flag}: \"{next}\" looks like a flag"
                    ));
                }
                *i += 1;
                Ok(next.clone())
            };
        match name.as_str() {
            "--check" => opts.check = true,
            "--dry-run" => opts.dry_run = true,
            "--force" => opts.force = true,
            "--from-source" => opts.from_source = true,
            "--allow-unsigned" => opts.allow_unsigned = true,
            "--ref" => {
                let v = take_val(&mut i, inline, "--ref")?;
                validate_repo_or_ref(&v, "ref")?;
                opts.git_ref = Some(v.trim().to_string());
            }
            "--repo" => {
                let v = take_val(&mut i, inline, "--repo")?;
                validate_repo_or_ref(&v, "repo")?;
                opts.repo = Some(v.trim().to_string());
            }
            "--prefix" => {
                let v = take_val(&mut i, inline, "--prefix")?;
                if v.trim().is_empty() {
                    return Err("prefix cannot be empty".into());
                }
                opts.prefix = Some(v.trim().to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option \"{other}\" for update"));
            }
            other => {
                return Err(format!("unexpected argument \"{other}\" for update"));
            }
        }
        i += 1;
    }
    Ok(opts)
}

pub fn validate_repo_or_ref(value: &str, label: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} cannot be empty"));
    }
    if trimmed.starts_with('-') {
        return Err(format!(
            "invalid {label} \"{trimmed}\" — cannot start with \"-\""
        ));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid {label} \"{trimmed}\" — cannot contain whitespace"
        ));
    }
    if label == "repo" {
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("ext::")
            || lower.starts_with("git+ext::")
            || lower.starts_with("file://")
            || lower.starts_with("http://")
        {
            return Err(format!(
                "invalid repo \"{trimmed}\" — only https:// repository URLs are permitted"
            ));
        }
        let parsed = reqwest::Url::parse(trimmed).map_err(|_| {
            format!("invalid repo \"{trimmed}\" — only https:// repository URLs are permitted")
        })?;
        if parsed.scheme() != "https" || parsed.host_str().is_none_or(|h| h.is_empty()) {
            return Err(format!(
                "invalid repo \"{trimmed}\" — only https:// repository URLs are permitted"
            ));
        }
    }
    Ok(())
}

pub fn normalize_repo_url(raw: Option<&str>) -> String {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return DEFAULT_UPDATE_REPO.to_string();
    }
    trimmed.trim_end_matches('/').to_string()
}

pub fn parse_github_repo(raw: Option<&str>) -> Option<(String, String)> {
    let url = normalize_repo_url(raw);
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.splitn(2, '/');
    let owner = parts.next()?.trim();
    let repo_raw = parts.next()?.trim();
    let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

pub fn compare_semver(a: &str, b: &str) -> i32 {
    fn parse(v: &str) -> ([u64; 3], String) {
        let clean = v.trim().strip_prefix('v').unwrap_or(v.trim());
        let (core, pre) = match clean.split_once('-') {
            Some((c, p)) => (c, p.to_string()),
            None => (clean, String::new()),
        };
        let mut nums = [0u64; 3];
        for (idx, part) in core.split('.').take(3).enumerate() {
            nums[idx] = part.parse::<u64>().unwrap_or(0);
        }
        (nums, pre)
    }
    let (na, pa) = parse(a);
    let (nb, pb) = parse(b);
    for (va, vb) in na.iter().zip(nb.iter()) {
        if va > vb {
            return 1;
        }
        if va < vb {
            return -1;
        }
    }
    if pa.is_empty() && !pb.is_empty() {
        return 1;
    }
    if !pa.is_empty() && pb.is_empty() {
        return -1;
    }
    match pa.cmp(&pb) {
        std::cmp::Ordering::Greater => 1,
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
    }
}

pub fn same_commit_prefix(a: &str, b: &str) -> bool {
    let ca = a.trim().to_ascii_lowercase();
    let cb = b.trim().to_ascii_lowercase();
    if ca.is_empty() || cb.is_empty() || ca == "unknown" || cb == "unknown" {
        return false;
    }
    ca.starts_with(&cb) || cb.starts_with(&ca)
}

pub fn parse_checksum_hex(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let first_line = text.lines().next()?.trim();
    let digest = first_line.split_whitespace().next()?;
    if digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(digest.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn verify_signed_artifact(
    artifact: &[u8],
    checksum: &[u8],
    signature: &[u8],
    pubkey_pem: &str,
    transport: &dyn UpdateTransport,
) -> Result<String, String> {
    verify_signed_artifact_for_asset(artifact, checksum, signature, pubkey_pem, None, transport)
}

pub fn verify_signed_artifact_for_asset(
    artifact: &[u8],
    checksum: &[u8],
    signature: &[u8],
    pubkey_pem: &str,
    expected_asset_name: Option<&str>,
    transport: &dyn UpdateTransport,
) -> Result<String, String> {
    let expected = if let Some(asset_name) = expected_asset_name {
        let parsed =
            parse_checksum_file(checksum).ok_or_else(|| "malformed checksum file".to_string())?;
        if parsed.file_name != asset_name {
            return Err(format!(
                "checksum filename mismatch (expected {asset_name}, got {})",
                parsed.file_name
            ));
        }
        parsed.digest_hex
    } else {
        parse_checksum_hex(checksum).ok_or_else(|| "malformed checksum file".to_string())?
    };
    transport.verify_signature(checksum, signature, pubkey_pem)?;
    let actual: String = sha256_bytes(artifact)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        return Err(format!("artifact digest mismatch ({actual} != {expected})"));
    }
    Ok(expected)
}

fn select_release_from_json_with_triple(
    payload: &Value,
    triple: &str,
    allow_unsigned: bool,
) -> ReleaseLookup {
    let Some(arr) = payload.as_array() else {
        return ReleaseLookup::default();
    };
    let mut best: Option<ReleaseTarget> = None;
    let mut saw_stable = false;
    let mut saw_unsigned_platform = false;
    let mut saw_platform_asset = false;

    for item in arr {
        if item.get("draft").and_then(|v| v.as_bool()) == Some(true)
            || item.get("prerelease").and_then(|v| v.as_bool()) == Some(true)
        {
            continue;
        }
        let tag = item.get("tag_name").and_then(|v| v.as_str()).unwrap_or("");
        let version = tag.strip_prefix('v').unwrap_or(tag);
        if version.split('.').take(3).count() < 3
            || !version.chars().next().is_some_and(|c| c.is_ascii_digit())
            || version.contains('/')
            || version.contains('\\')
            || version.contains("..")
            || version.contains('\0')
        {
            continue;
        }
        saw_stable = true;
        let Some(assets) = item.get("assets").and_then(|v| v.as_array()) else {
            continue;
        };
        let expected_asset = format!("champ-{version}-{triple}.tar.gz");
        let Some((asset_name, asset_url)) = assets.iter().find_map(|a| {
            let name = a.get("name")?.as_str()?;
            let url = a.get("browser_download_url")?.as_str()?;
            (name == expected_asset).then_some((name, url))
        }) else {
            continue;
        };
        saw_platform_asset = true;

        let chk_name = format!("{asset_name}.sha256");
        let sig_name = format!("{asset_name}.sha256.sig");
        let checksum_url = assets
            .iter()
            .find(|a| a.get("name").and_then(|v| v.as_str()) == Some(chk_name.as_str()))
            .and_then(|a| a.get("browser_download_url"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let signature_url = assets
            .iter()
            .find(|a| a.get("name").and_then(|v| v.as_str()) == Some(sig_name.as_str()))
            .and_then(|a| a.get("browser_download_url"))
            .and_then(|v| v.as_str())
            .map(str::to_string);

        if checksum_url.is_none() || signature_url.is_none() {
            saw_unsigned_platform = true;
            if !allow_unsigned {
                continue;
            }
        }

        let cand = ReleaseTarget {
            tag: tag.to_string(),
            version: version.to_string(),
            asset_name: asset_name.to_string(),
            asset_url: asset_url.to_string(),
            checksum_url,
            signature_url,
        };
        if best
            .as_ref()
            .is_none_or(|b| compare_semver(&cand.version, &b.version) > 0)
        {
            best = Some(cand);
        }
    }

    ReleaseLookup {
        missing_platform_asset: best.is_none() && saw_stable && !saw_platform_asset,
        unsigned: best.is_none() && saw_unsigned_platform,
        target: best,
    }
}

pub fn validate_tar_listing(listing: &str, expected_bin_name: &str) -> Result<String, String> {
    let mut matched_entry: Option<String> = None;
    for raw_line in listing.lines() {
        let entry = raw_line.trim_end_matches('\r');
        if entry.is_empty() {
            continue;
        }
        if entry.contains('\0') {
            return Err("refusing tar archive entry with NUL byte".into());
        }
        if entry.starts_with('/') || entry.starts_with('\\') || entry.contains('\\') {
            return Err(format!("refusing unsafe tar archive path \"{entry}\""));
        }
        if entry.contains(':') {
            return Err(format!(
                "refusing tar archive path with drive prefix or stream colon \"{entry}\""
            ));
        }
        let clean = entry.trim_start_matches("./").trim_end_matches('/');
        if clean.split('/').any(|seg| seg == "..") {
            return Err(format!("refusing tar archive traversal entry \"{entry}\""));
        }
        if !entry.ends_with('/') {
            let basename = clean.rsplit('/').next().unwrap_or("");
            if basename == expected_bin_name {
                matched_entry = Some(clean.to_string());
            }
        }
    }
    matched_entry.ok_or_else(|| {
        format!("release archive does not contain regular binary \"{expected_bin_name}\"")
    })
}

fn ensure_no_symlinks_or_hardlinks_in_dir(dir: &Path) -> Result<(), String> {
    for entry_res in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry_res.map_err(|e| e.to_string())?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing symlink in extracted release archive: {}",
                path.display()
            ));
        }
        if meta.is_dir() {
            ensure_no_symlinks_or_hardlinks_in_dir(&path)?;
        } else if meta.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() > 1 {
                    return Err(format!(
                        "refusing hardlink in extracted release archive: {}",
                        path.display()
                    ));
                }
            }
        }
    }
    Ok(())
}

fn extract_and_install_release_binary(
    artifact: &[u8],
    asset_name: &str,
    bin_dest: &Path,
    transport: &dyn UpdateTransport,
) -> Result<PathBuf, String> {
    let bin_name = expected_binary_name();
    let stage_dir = std::env::temp_dir().join(format!(
        "champ-extract-{}-{}",
        std::process::id(),
        try_random_hex(6)?
    ));
    create_private_dir(&stage_dir)?;
    let res = (|| -> Result<PathBuf, String> {
        if asset_name.contains('/')
            || asset_name.contains('\\')
            || asset_name.contains("..")
            || asset_name.contains('\0')
        {
            return Err(format!("invalid release archive name \"{asset_name}\""));
        }
        let archive_path = stage_dir.join(asset_name);
        write_atomic_secure(&archive_path, artifact, false)?;
        let archive_str = archive_path.to_string_lossy().to_string();

        let (list_code, list_out, list_err) =
            transport.run_command("tar", &["-tzf", &archive_str], &stage_dir)?;
        if list_code != 0 {
            return Err(format!("tar listing failed: {}", list_err.trim()));
        }
        let rel_bin = validate_tar_listing(&list_out, bin_name)?;

        let extract_dir = stage_dir.join("unpacked");
        create_private_dir(&extract_dir)?;
        let extract_str = extract_dir.to_string_lossy().to_string();
        let (ext_code, _, ext_err) = transport.run_command(
            "tar",
            &["-xzf", &archive_str, "-C", &extract_str],
            &stage_dir,
        )?;
        if ext_code != 0 {
            return Err(format!("tar extraction failed: {}", ext_err.trim()));
        }

        ensure_no_symlinks_or_hardlinks_in_dir(&extract_dir)?;
        let candidate = extract_dir.join(&rel_bin);
        let meta = fs::symlink_metadata(&candidate)
            .map_err(|_| format!("extracted archive missing expected binary \"{rel_bin}\""))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!(
                "refusing non-regular binary \"{rel_bin}\" in archive"
            ));
        }

        let workdir = bin_dest.parent().unwrap_or(&stage_dir);
        verify_and_install_binary(&candidate, bin_dest, transport, workdir)?;
        Ok(bin_dest.to_path_buf())
    })();
    let _ = fs::remove_dir_all(&stage_dir);
    res
}

fn resolve_install_binary(opts: &UpdateOptions) -> PathBuf {
    let bin_name = expected_binary_name();
    if let Some(p) = opts.prefix.as_deref() {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            let dest = PathBuf::from(trimmed);
            if dest.file_name().is_some_and(|n| n == bin_name) {
                return dest;
            }
            return dest.join("bin").join(bin_name);
        }
    }
    if let Ok(prefix_env) = std::env::var("CHAMP_PREFIX") {
        let trimmed = prefix_env.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("bin").join(bin_name);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        return exe;
    }
    champ_home().join(".local").join("bin").join(bin_name)
}

fn warn_path_shadow(installed: &Path, err: &mut String) {
    let Some(path_var) = std::env::var_os("PATH") else {
        return;
    };
    let Some(installed_dir) = installed.parent() else {
        return;
    };
    let target_canon = installed
        .canonicalize()
        .unwrap_or_else(|_| installed.to_path_buf());
    for dir in std::env::split_paths(&path_var) {
        if dir == installed_dir {
            continue;
        }
        let other = dir.join(expected_binary_name());
        if !other.is_file() {
            continue;
        }
        let other_canon = other.canonicalize().unwrap_or(other);
        if other_canon == target_canon {
            continue;
        }
        err.push_str(&format!(
            "champ: warning: another `champ` on PATH shadows this install: {}\n",
            other_canon.display()
        ));
        break;
    }
}

pub fn run_update_with_deps(
    opts: &UpdateOptions,
    cwd: &Path,
    current_version: &str,
    current_commit: &str,
    api_base_url: &str,
    transport: &dyn UpdateTransport,
) -> (i32, String, String) {
    let raw_repo = opts
        .repo
        .clone()
        .or_else(|| std::env::var("CHAMP_UPDATE_REPO").ok());
    if let Some(ref r) = raw_repo {
        if let Err(e) = validate_repo_or_ref(r, "repo") {
            return (2, String::new(), format!("champ: {e}\n"));
        }
    }
    if let Some(ref r) = opts.git_ref {
        if let Err(e) = validate_repo_or_ref(r, "ref") {
            return (2, String::new(), format!("champ: {e}\n"));
        }
    }

    let repo_url = normalize_repo_url(raw_repo.as_deref());
    let check_only = opts.check || opts.dry_run;
    let dry_tag = if opts.dry_run { "[dry-run] " } else { "" };

    // Protect local git checkout from accidental overwrite unless --check/--dry-run/--force.
    if cwd.join(".git").exists() && !check_only && !opts.force {
        return (
            1,
            String::new(),
            format!(
                "champ: running from a local git checkout ({}).\n\
                 champ: pull and rebuild directly (`git pull && cargo build --release --manifest-path cli-rs/Cargo.toml`), or pass --force to install from {repo_url}.\n",
                cwd.display()
            ),
        );
    }

    let mut out = String::new();
    let mut err = String::new();

    // Default release path (unless user explicitly opted into --from-source or --ref).
    if opts.git_ref.is_none() && !opts.from_source {
        let Some((owner, repo)) = parse_github_repo(Some(&repo_url)) else {
            return (
                1,
                out,
                format!(
                    "champ: release lookup requires a GitHub https:// repository URL (got {repo_url}); pass --from-source or --ref to build from source.\n"
                ),
            );
        };
        let triple = match current_platform_triple() {
            Ok(t) => t,
            Err(e) => return (1, out, format!("champ: {e}\n")),
        };
        let releases_url = format!(
            "{}/repos/{owner}/{repo}/releases?per_page=100",
            api_base_url.trim_end_matches('/')
        );
        let resp = match transport.get_bytes(&releases_url) {
            Ok(r) if (200..300).contains(&r.status) => r,
            Ok(r) => {
                return (
                    1,
                    out,
                    format!(
                        "champ: failed to fetch releases from {releases_url} (HTTP {}); pass --from-source to build from source.\n",
                        r.status
                    ),
                );
            }
            Err(e) => {
                return (
                    1,
                    out,
                    format!(
                        "champ: failed to query releases from {releases_url}: {e}; pass --from-source to build from source.\n"
                    ),
                );
            }
        };
        let json: Value = match serde_json::from_slice::<Value>(&resp.body) {
            Ok(v) if v.is_array() => v,
            _ => {
                return (
                    1,
                    out,
                    format!("champ: invalid releases response from {releases_url}\n"),
                );
            }
        };

        let lookup = select_release_from_json_with_triple(&json, triple, opts.allow_unsigned);

        if lookup.unsigned && !opts.allow_unsigned {
            if check_only {
                out.push_str(&format!(
                    "{dry_tag}Unsigned release found; cannot auto-install without signed checksum.\n"
                ));
                return (0, out, err);
            }
            return (
                1,
                out,
                "champ: published release has no signed checksum; refusing to install an unsigned artifact.\n"
                    .into(),
            );
        }

        if lookup.missing_platform_asset {
            return (
                1,
                out,
                format!(
                    "champ: no native release archive found for platform {triple} (expected champ-<version>-{triple}.tar.gz).\n"
                ),
            );
        }

        let Some(target) = lookup.target else {
            return (
                1,
                out,
                format!("champ: no stable release found at {releases_url}.\n"),
            );
        };

        let cmp = compare_semver(&target.version, current_version);
        let same_ver = cmp == 0;
        err.push_str(&format!("champ: installed {current_version}\n"));
        err.push_str(&format!(
            "champ: latest    {} ({})\n",
            target.version, target.tag
        ));

        if cmp <= 0 && !opts.force {
            out.push_str(&format!(
                "{dry_tag}Already up to date: champ {current_version} ({}).\n",
                target.tag
            ));
            return (0, out, err);
        }

        if check_only {
            if opts.force && same_ver {
                out.push_str(&format!(
                    "{dry_tag}Already at latest: champ {current_version} ({}). Run 'champ update --force' to reinstall.\n",
                    target.tag
                ));
            } else {
                out.push_str(&format!(
                    "{dry_tag}Update available: champ {current_version} -> {} ({}). Run 'champ update' to install.\n",
                    target.version, target.tag
                ));
            }
            return (0, out, err);
        }

        let artifact = match transport.get_bytes(&target.asset_url) {
            Ok(r) if (200..300).contains(&r.status) => r.body,
            Ok(r) => {
                err.push_str(&format!(
                    "champ: release download failed with HTTP {}\n",
                    r.status
                ));
                return (1, out, err);
            }
            Err(e) => {
                err.push_str(&format!("champ: release download failed: {e}\n"));
                return (1, out, err);
            }
        };

        if !opts.allow_unsigned {
            let Some(ref chk_url) = target.checksum_url else {
                return (
                    1,
                    out,
                    "champ: missing release checksum URL; refusing unsigned artifact.\n".into(),
                );
            };
            let Some(ref sig_url) = target.signature_url else {
                return (
                    1,
                    out,
                    "champ: missing release signature URL; refusing unsigned artifact.\n".into(),
                );
            };
            let checksum = match transport.get_bytes(chk_url) {
                Ok(r) if (200..300).contains(&r.status) => r.body,
                Ok(r) => {
                    err.push_str(&format!(
                        "champ: checksum download failed with HTTP {}\n",
                        r.status
                    ));
                    return (1, out, err);
                }
                Err(e) => {
                    err.push_str(&format!("champ: checksum download failed: {e}\n"));
                    return (1, out, err);
                }
            };
            let signature = match transport.get_bytes(sig_url) {
                Ok(r) if (200..300).contains(&r.status) => r.body,
                Ok(r) => {
                    err.push_str(&format!(
                        "champ: signature download failed with HTTP {}\n",
                        r.status
                    ));
                    return (1, out, err);
                }
                Err(e) => {
                    err.push_str(&format!("champ: signature download failed: {e}\n"));
                    return (1, out, err);
                }
            };
            if let Err(e) = verify_signed_artifact_for_asset(
                &artifact,
                &checksum,
                &signature,
                DEFAULT_RELEASE_PUBLIC_KEY_PEM,
                Some(&target.asset_name),
                transport,
            ) {
                err.push_str(&format!("champ: release verification failed: {e}\n"));
                return (1, out, err);
            }
        }

        let bin_dest = resolve_install_binary(opts);
        match extract_and_install_release_binary(
            &artifact,
            &target.asset_name,
            &bin_dest,
            transport,
        ) {
            Ok(installed_path) => {
                warn_path_shadow(&installed_path, &mut err);
                let verb = if opts.force && same_ver {
                    "Reinstalled"
                } else {
                    "Updated"
                };
                out.push_str(&format!(
                    "{verb} champ {} ({}) -> {}\n",
                    target.version,
                    target.tag,
                    installed_path.display()
                ));
                return (0, out, err);
            }
            Err(e) => {
                err.push_str(&format!("champ: failed to install release: {e}\n"));
                return (1, out, err);
            }
        }
    }

    // Opt-in git source path (--from-source or --ref)
    let target_ref = opts.git_ref.as_deref().unwrap_or("HEAD");
    let ls_res = transport.run_command(
        "git",
        &[
            "-c",
            "protocol.ext.allow=never",
            "ls-remote",
            "--",
            &repo_url,
            target_ref,
        ],
        cwd,
    );
    let remote_sha = match ls_res {
        Ok((0, stdout, _)) => stdout
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().next())
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    };
    if remote_sha.is_empty() {
        return (
            1,
            out,
            format!("champ: ref \"{target_ref}\" not found or unreachable at {repo_url}.\n"),
        );
    }

    let short_sha: String = remote_sha.chars().take(7).collect();
    if !opts.force && same_commit_prefix(current_commit, &remote_sha) {
        out.push_str(&format!(
            "{dry_tag}Already up to date: champ {current_version} ({short_sha}). No download needed.\n"
        ));
        return (0, out, err);
    }

    if check_only {
        let prefix_note = opts
            .prefix
            .as_deref()
            .map(|p| format!(" (prefix={p})"))
            .unwrap_or_default();
        out.push_str(&format!(
            "{dry_tag}Update target: {repo_url} @ {target_ref} ({short_sha}){prefix_note}; current={current_version}.\n"
        ));
        return (0, out, err);
    }

    let tmp_dir = std::env::temp_dir().join(format!(
        "champ-update-{}-{}",
        std::process::id(),
        random_hex(4)
    ));
    if let Err(e) = create_private_dir(&tmp_dir) {
        return (1, out, format!("champ: failed to create temp dir: {e}\n"));
    }
    let clone_dir = tmp_dir.join("champ");
    let clone_str = clone_dir.to_string_lossy().to_string();
    let mut clone_args: Vec<&str> = vec!["-c", "protocol.ext.allow=never", "clone", "--depth", "1"];
    if let Some(ref r) = opts.git_ref {
        clone_args.push("--branch");
        clone_args.push(r.as_str());
    }
    clone_args.push("--");
    clone_args.push(&repo_url);
    clone_args.push(&clone_str);

    let clone_res = transport.run_command("git", &clone_args, &tmp_dir);
    let res = match clone_res {
        Ok((0, _, _)) => {
            if !opts.allow_unsigned {
                let verified = transport
                    .run_command(
                        "git",
                        &["-c", "protocol.ext.allow=never", "verify-commit", "HEAD"],
                        &clone_dir,
                    )
                    .is_ok_and(|(code, _, _)| code == 0);
                if !verified {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    return (
                        1,
                        out,
                        "champ: git source commit signature is not verified; pass --allow-unsigned to build unsigned source.\n".into(),
                    );
                }
            }
            let manifest_path = clone_dir.join("cli-rs").join("Cargo.toml");
            if manifest_path.exists() {
                let manifest_str = manifest_path.to_string_lossy().to_string();
                match transport.run_command(
                    "cargo",
                    &["build", "--release", "--manifest-path", &manifest_str],
                    &clone_dir,
                ) {
                    Ok((0, _, _)) => {
                        let bin_name = expected_binary_name();
                        let built = clone_dir
                            .join("cli-rs")
                            .join("target")
                            .join("release")
                            .join(bin_name);
                        let bin_dest = resolve_install_binary(opts);
                        let workdir = bin_dest.parent().unwrap_or(&clone_dir);
                        if built.exists() {
                            match verify_and_install_binary(&built, &bin_dest, transport, workdir) {
                                Ok(()) => {
                                    warn_path_shadow(&bin_dest, &mut err);
                                    (
                                        0,
                                        format!(
                                            "Updated champ ({short_sha}) -> {}\n",
                                            bin_dest.display()
                                        ),
                                        err,
                                    )
                                }
                                Err(e) => {
                                    (1, out, format!("champ: failed to install binary: {e}\n"))
                                }
                            }
                        } else {
                            (
                                1,
                                out,
                                format!(
                                    "champ: cargo build completed but {} was missing\n",
                                    built.display()
                                ),
                            )
                        }
                    }
                    Ok((_, _, stderr_s)) => {
                        (1, out, format!("champ: cargo build failed: {stderr_s}\n"))
                    }
                    Err(e) => (1, out, format!("champ: cargo build failed: {e}\n")),
                }
            } else {
                (
                    1,
                    out,
                    "champ: cloned repository does not contain cli-rs/Cargo.toml\n".into(),
                )
            }
        }
        Ok((_, _, stderr_s)) => (1, out, format!("champ: git clone failed: {stderr_s}\n")),
        Err(e) => (1, out, format!("champ: git clone failed: {e}\n")),
    };
    let _ = fs::remove_dir_all(&tmp_dir);
    res
}

pub fn run_update_with_opts(cwd: &Path, opts: &UpdateOptions) -> (i32, String, String) {
    let current_version = version_string();
    let current_commit = option_env!("CHAMP_BUILD_COMMIT").unwrap_or("unknown");
    let api_base =
        std::env::var("CHAMP_GITHUB_API").unwrap_or_else(|_| "https://api.github.com".into());
    let transport = RealUpdateTransport;
    run_update_with_deps(
        opts,
        cwd,
        &current_version,
        current_commit,
        &api_base,
        &transport,
    )
}

pub fn run_update(cwd: &Path, argv: &[String]) -> (i32, String, String) {
    let opts = match parse_update_options(argv) {
        Ok(o) => o,
        Err(e) => return (2, String::new(), format!("champ: {e}\n")),
    };
    run_update_with_opts(cwd, &opts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct MockTransport {
        responses: HashMap<String, HttpResponseData>,
        git_sha: String,
        sig_ok: bool,
    }

    impl UpdateTransport for MockTransport {
        fn get_bytes(&self, url: &str) -> Result<HttpResponseData, String> {
            self.responses
                .get(url)
                .cloned()
                .ok_or_else(|| format!("unexpected GET {url}"))
        }

        fn run_command(
            &self,
            program: &str,
            args: &[&str],
            _cwd: &Path,
        ) -> Result<(i32, String, String), String> {
            if program == "git" && args.contains(&"ls-remote") {
                return Ok((0, format!("{}\tHEAD\n", self.git_sha), String::new()));
            }
            Ok((1, String::new(), format!("unexpected cmd: {program}")))
        }

        fn verify_signature(
            &self,
            _checksum_bytes: &[u8],
            _sig_bytes: &[u8],
            _pubkey_pem: &str,
        ) -> Result<(), String> {
            if self.sig_ok {
                Ok(())
            } else {
                Err("invalid signature".into())
            }
        }
    }

    #[test]
    fn parse_update_options_validates_flags_and_rejects_bad_ref_or_repo() {
        let ok = parse_update_options(&[
            "update".into(),
            "--check".into(),
            "--dry-run".into(),
            "--force".into(),
            "--from-source".into(),
            "--allow-unsigned".into(),
            "--ref".into(),
            "main".into(),
            "--repo".into(),
            "https://github.com/hellodk/champ.git".into(),
            "--prefix".into(),
            "/tmp/champ".into(),
        ])
        .unwrap();
        assert!(ok.check && ok.dry_run && ok.force && ok.from_source && ok.allow_unsigned);
        assert_eq!(ok.git_ref.as_deref(), Some("main"));
        assert_eq!(
            ok.repo.as_deref(),
            Some("https://github.com/hellodk/champ.git")
        );
        assert_eq!(ok.prefix.as_deref(), Some("/tmp/champ"));

        assert!(parse_update_options(&["update".into(), "--unknown".into()]).is_err());
        assert!(parse_update_options(&["update".into(), "--ref=-evil".into()]).is_err());
        assert!(parse_update_options(&["update".into(), "--ref=a b".into()]).is_err());
        assert!(parse_update_options(&["update".into(), "--repo=".into()]).is_err());
        assert!(parse_update_options(&["update".into(), "--repo=ext::sh -c evil".into()]).is_err());
        assert!(
            parse_update_options(&["update".into(), "--repo=file:///tmp/repo".into()]).is_err()
        );
        assert!(
            parse_update_options(&["update".into(), "--repo=http://example.com/r.git".into()])
                .is_err()
        );
    }

    #[test]
    fn semver_and_sha_comparison_work() {
        assert_eq!(compare_semver("2.17.0", "2.16.4"), 1);
        assert_eq!(compare_semver("v2.16.4", "2.16.4"), 0);
        assert_eq!(compare_semver("2.16.4-beta.1", "2.16.4"), -1);
        assert!(same_commit_prefix("abc1234", "abc1234567890"));
        assert!(!same_commit_prefix("unknown", "abc1234"));
    }

    #[test]
    fn check_and_dry_run_report_available_and_already_up_to_date_without_git_fallthrough() {
        let triple = current_platform_triple().unwrap();
        let asset_name = format!("champ-2.20.0-{triple}.tar.gz");
        let releases = serde_json::json!([{
            "tag_name": "v2.20.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                { "name": "champ-cli-2.20.0.tgz", "browser_download_url": "https://example.invalid/ts.tgz" },
                { "name": asset_name, "browser_download_url": "https://example.invalid/rust.tar.gz" },
                { "name": format!("{asset_name}.sha256"), "browser_download_url": "https://example.invalid/rust.tar.gz.sha256" },
                { "name": format!("{asset_name}.sha256.sig"), "browser_download_url": "https://example.invalid/rust.tar.gz.sha256.sig" }
            ]
        }]);
        let mut responses = HashMap::new();
        responses.insert(
            "https://api.test/repos/hellodk/champ/releases?per_page=100".into(),
            HttpResponseData {
                status: 200,
                body: releases.to_string().into_bytes(),
            },
        );
        let transport = MockTransport {
            responses,
            git_sha: String::new(),
            sig_ok: true,
        };
        let ws = std::env::temp_dir().join(format!("champ-upd-check-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let opts = UpdateOptions {
            check: true,
            dry_run: true,
            ..Default::default()
        };
        let (code, out, err) = run_update_with_deps(
            &opts,
            &ws,
            "2.16.4",
            "unknown",
            "https://api.test",
            &transport,
        );
        assert_eq!(code, 0, "err={err}");
        assert!(out.contains("[dry-run] Update available: champ 2.16.4 -> 2.20.0 (v2.20.0)"));

        let (code2, out2, err2) = run_update_with_deps(
            &opts,
            &ws,
            "2.20.0",
            "unknown",
            "https://api.test",
            &transport,
        );
        assert_eq!(code2, 0, "err={err2}");
        assert!(out2.contains("[dry-run] Already up to date: champ 2.20.0 (v2.20.0)."));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn signed_release_verifies_sha256_filename_and_rejects_tampered_artifact() {
        let artifact = b"tarball-payload";
        let hex: String = sha256_bytes(artifact)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let asset_name = "champ-2.20.0-x86_64-unknown-linux-gnu.tar.gz";
        let checksum = format!("{hex}  {asset_name}\n");
        let transport_ok = MockTransport {
            responses: HashMap::new(),
            git_sha: String::new(),
            sig_ok: true,
        };
        assert!(verify_signed_artifact_for_asset(
            artifact,
            checksum.as_bytes(),
            b"sig",
            DEFAULT_RELEASE_PUBLIC_KEY_PEM,
            Some(asset_name),
            &transport_ok,
        )
        .is_ok());

        let name_err = verify_signed_artifact_for_asset(
            artifact,
            checksum.as_bytes(),
            b"sig",
            DEFAULT_RELEASE_PUBLIC_KEY_PEM,
            Some("champ-2.20.0-other.tar.gz"),
            &transport_ok,
        )
        .unwrap_err();
        assert!(name_err.contains("checksum filename mismatch"));

        let err = verify_signed_artifact(
            b"tampered",
            checksum.as_bytes(),
            b"sig",
            DEFAULT_RELEASE_PUBLIC_KEY_PEM,
            &transport_ok,
        )
        .unwrap_err();
        assert!(err.contains("digest mismatch"));

        let transport_bad_sig = MockTransport {
            responses: HashMap::new(),
            git_sha: String::new(),
            sig_ok: false,
        };
        assert!(verify_signed_artifact(
            artifact,
            checksum.as_bytes(),
            b"sig",
            DEFAULT_RELEASE_PUBLIC_KEY_PEM,
            &transport_bad_sig,
        )
        .is_err());
    }

    #[test]
    fn unsigned_release_and_api_failure_fail_closed_without_git_fallback() {
        let triple = current_platform_triple().unwrap();
        let asset_name = format!("champ-2.20.0-{triple}.tar.gz");
        let releases = serde_json::json!([{
            "tag_name": "v2.20.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                { "name": asset_name, "browser_download_url": "https://example.invalid/a.tar.gz" }
            ]
        }]);
        let mut responses = HashMap::new();
        responses.insert(
            "https://api.test/repos/hellodk/champ/releases?per_page=100".into(),
            HttpResponseData {
                status: 200,
                body: releases.to_string().into_bytes(),
            },
        );
        let transport = MockTransport {
            responses,
            git_sha: "deadbeef1234".into(),
            sig_ok: true,
        };
        let ws = std::env::temp_dir().join(format!("champ-upd-unsig-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let (code, _, err) = run_update_with_deps(
            &UpdateOptions::default(),
            &ws,
            "2.16.4",
            "unknown",
            "https://api.test",
            &transport,
        );
        assert_eq!(code, 1);
        assert!(err.contains("unsigned"));

        let mut err_responses = HashMap::new();
        err_responses.insert(
            "https://api.test/repos/hellodk/champ/releases?per_page=100".into(),
            HttpResponseData {
                status: 500,
                body: Vec::new(),
            },
        );
        let transport_err = MockTransport {
            responses: err_responses,
            git_sha: "deadbeef1234".into(),
            sig_ok: true,
        };
        let (code2, _, err2) = run_update_with_deps(
            &UpdateOptions::default(),
            &ws,
            "2.16.4",
            "unknown",
            "https://api.test",
            &transport_err,
        );
        assert_eq!(code2, 1);
        assert!(err2.contains("failed to fetch releases"));

        for bad_repo in [
            "ext::evil",
            "ext::sh -c id",
            "file:///tmp/evil",
            "http://example.com/r.git",
        ] {
            let bad_opts = UpdateOptions {
                repo: Some(bad_repo.into()),
                ..Default::default()
            };
            let (bc, _, berr) = run_update_with_deps(
                &bad_opts,
                &ws,
                "2.16.4",
                "unknown",
                "https://api.test",
                &transport,
            );
            assert_eq!(bc, 2);
            assert!(
                berr.contains("https://") || berr.contains("whitespace"),
                "unexpected err for {bad_repo}: {berr}"
            );
        }

        let ts_only = serde_json::json!([{
            "tag_name": "v2.20.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                { "name": "champ-cli-2.20.0.tgz", "browser_download_url": "https://example.invalid/ts.tgz" }
            ]
        }]);
        let mut ts_responses = HashMap::new();
        ts_responses.insert(
            "https://api.test/repos/hellodk/champ/releases?per_page=100".into(),
            HttpResponseData {
                status: 200,
                body: ts_only.to_string().into_bytes(),
            },
        );
        let transport_ts = MockTransport {
            responses: ts_responses,
            git_sha: "deadbeef1234".into(),
            sig_ok: true,
        };
        let (tc, _, terr) = run_update_with_deps(
            &UpdateOptions::default(),
            &ws,
            "2.16.4",
            "unknown",
            "https://api.test",
            &transport_ts,
        );
        assert_eq!(tc, 1);
        assert!(terr.contains("no native release archive found"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn tar_listing_rejects_zipslip_and_real_tar_installs_executable_0755() {
        assert!(validate_tar_listing("../evil\nchamp\n", "champ").is_err());
        assert!(validate_tar_listing("/etc/passwd\nchamp\n", "champ").is_err());
        assert!(validate_tar_listing("C:\\champ.exe\n", "champ.exe").is_err());
        assert!(validate_tar_listing("sub\\champ\n", "champ").is_err());
        assert_eq!(
            validate_tar_listing("./bin/champ\n", "champ").unwrap(),
            "bin/champ"
        );

        let tar_ok = Command::new("tar")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !tar_ok {
            return;
        }

        let tmp = std::env::temp_dir().join(format!("champ-tar-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let src_dir = tmp.join("src");
        let prefix_dir = tmp.join("prefix");
        fs::create_dir_all(&src_dir).unwrap();
        let bin_name = expected_binary_name();
        let fake_script =
            b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"champ 2.20.0\"; exit 0; fi\n";
        fs::write(src_dir.join(bin_name), fake_script).unwrap();
        let archive_path = tmp.join("pkg.tar.gz");
        let tar_create = Command::new("tar")
            .args([
                "-czf",
                &archive_path.to_string_lossy(),
                "-C",
                &src_dir.to_string_lossy(),
                bin_name,
            ])
            .output()
            .unwrap();
        assert!(tar_create.status.success());
        let artifact = fs::read(&archive_path).unwrap();

        let triple = current_platform_triple().unwrap();
        let asset_name = format!("champ-2.20.0-{triple}.tar.gz");
        let hex: String = sha256_bytes(&artifact)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let checksum = format!("{hex}  {asset_name}\n").into_bytes();

        let releases = serde_json::json!([{
            "tag_name": "v2.20.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                { "name": asset_name, "browser_download_url": "https://dl.test/pkg.tar.gz" },
                { "name": format!("{asset_name}.sha256"), "browser_download_url": "https://dl.test/pkg.tar.gz.sha256" },
                { "name": format!("{asset_name}.sha256.sig"), "browser_download_url": "https://dl.test/pkg.tar.gz.sha256.sig" }
            ]
        }]);

        struct RealExecMock {
            responses: HashMap<String, HttpResponseData>,
        }
        impl UpdateTransport for RealExecMock {
            fn get_bytes(&self, url: &str) -> Result<HttpResponseData, String> {
                self.responses
                    .get(url)
                    .cloned()
                    .ok_or_else(|| format!("unexpected GET {url}"))
            }
            fn run_command(
                &self,
                program: &str,
                args: &[&str],
                cwd: &Path,
            ) -> Result<(i32, String, String), String> {
                // On Windows, a POSIX #!/bin/sh fixture cannot be executed directly as champ.exe.
                if cfg!(windows) && args == ["--version"] {
                    return Ok((0, "champ 2.20.0\n".into(), String::new()));
                }
                RealUpdateTransport.run_command(program, args, cwd)
            }
            fn verify_signature(&self, _c: &[u8], _s: &[u8], _p: &str) -> Result<(), String> {
                Ok(())
            }
        }

        let mut responses = HashMap::new();
        responses.insert(
            "https://api.test/repos/hellodk/champ/releases?per_page=100".into(),
            HttpResponseData {
                status: 200,
                body: releases.to_string().into_bytes(),
            },
        );
        responses.insert(
            "https://dl.test/pkg.tar.gz".into(),
            HttpResponseData {
                status: 200,
                body: artifact,
            },
        );
        responses.insert(
            "https://dl.test/pkg.tar.gz.sha256".into(),
            HttpResponseData {
                status: 200,
                body: checksum,
            },
        );
        responses.insert(
            "https://dl.test/pkg.tar.gz.sha256.sig".into(),
            HttpResponseData {
                status: 200,
                body: b"mock-sig".to_vec(),
            },
        );
        let transport = RealExecMock { responses };
        let opts = UpdateOptions {
            prefix: Some(prefix_dir.to_string_lossy().to_string()),
            ..Default::default()
        };
        let (code, out, err) = run_update_with_deps(
            &opts,
            &tmp,
            "2.16.4",
            "unknown",
            "https://api.test",
            &transport,
        );
        assert_eq!(code, 0, "err={err}");
        assert!(out.contains("Updated champ 2.20.0 (v2.20.0)"));
        let installed = prefix_dir.join("bin").join(bin_name);
        assert!(installed.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&installed).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn native_rsa_verification_rejects_bad_sig_and_verifies_valid_sig_when_openssl_available() {
        let openssl_ok = Command::new("openssl")
            .arg("version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !openssl_ok {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("champ-ossl-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let priv_key = tmp.join("priv.pem");
        let pub_key = tmp.join("pub.pem");
        let msg_file = tmp.join("msg.txt");
        let sig_file = tmp.join("msg.sig");

        let gen = Command::new("openssl")
            .args(["genrsa", "-out", &priv_key.to_string_lossy(), "2048"])
            .output()
            .unwrap();
        assert!(gen.status.success());
        let pub_out = Command::new("openssl")
            .args([
                "rsa",
                "-in",
                &priv_key.to_string_lossy(),
                "-pubout",
                "-out",
                &pub_key.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(pub_out.status.success());
        let payload = b"deadbeef  champ.tar.gz\n";
        fs::write(&msg_file, payload).unwrap();
        let sign = Command::new("openssl")
            .args([
                "dgst",
                "-sha256",
                "-sign",
                &priv_key.to_string_lossy(),
                "-out",
                &sig_file.to_string_lossy(),
                &msg_file.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(sign.status.success());

        let pub_pem = fs::read_to_string(&pub_key).unwrap();
        let sig_bytes = fs::read(&sig_file).unwrap();
        assert!(verify_rsa_sha256_native(payload, &sig_bytes, &pub_pem).is_ok());
        assert!(verify_rsa_sha256_native(b"tampered", &sig_bytes, &pub_pem).is_err());
        assert!(verify_rsa_sha256_native(payload, &[], &pub_pem).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn local_http_allowlist_and_tar_colon_hardening() {
        assert!(is_local_http_url("http://127.0.0.1:8080/releases/latest"));
        assert!(is_local_http_url("http://localhost:8080/releases/latest"));
        assert!(is_local_http_url("http://[::1]:8080/releases/latest"));

        assert!(!is_local_http_url("http://localhost.attacker.com/x"));
        assert!(!is_local_http_url("http://127.0.0.1.nip.io/x"));
        assert!(!is_local_http_url("http://localhost@attacker.com/x"));
        assert!(!is_local_http_url("http://user:pass@localhost:8080/x"));
        assert!(!is_local_http_url("https://localhost:8080/x"));

        assert!(validate_tar_listing("champ.exe:stream\n", "champ.exe").is_err());
        assert!(validate_tar_listing("C:champ.exe\n", "champ.exe").is_err());
    }
}
