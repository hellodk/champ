//! Native Rust self-update via signed GitHub release assets (`champ-<ver>-<triple>.tar.gz`).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use reqwest::blocking::Client;
use serde_json::Value;

use crate::release_signing::{
    parse_checksum_file, verify_artifact_digest, verify_signed_artifact,
    DEFAULT_RELEASE_PUBLIC_KEY,
};
use crate::version_string;

const DEFAULT_REPO: &str = "hellodk/champ";

#[derive(Debug, Clone)]
pub struct UpdateOptions {
    pub check: bool,
    pub force: bool,
    pub git_ref: Option<String>,
    pub repo: Option<String>,
    pub prefix: Option<String>,
}

struct ReleaseAsset {
    tag: String,
    version: String,
    asset_name: String,
    download_url: String,
    checksum_url: String,
}

pub fn run_update(opts: &UpdateOptions) -> (i32, String, String) {
    let mut out = String::new();
    let mut err = String::new();
    let triple = match detect_target_triple() {
        Ok(t) => t.to_string(),
        Err(e) => return (1, out, format!("champ: {e}\n")),
    };

    let current = version_string();
    let repo = resolve_repo(opts.repo.as_deref());
    if let Err(e) = repo {
        return (2, out, format!("champ: {e}\n"));
    }
    let repo = repo.unwrap();

    if let Some(r) = opts.git_ref.as_deref() {
        if let Some(msg) = validate_ref(r) {
            return (2, out, format!("champ: {msg}\n"));
        }
    }

    let client = match http_client() {
        Ok(c) => c,
        Err(e) => return (1, out, format!("champ: {e}\n")),
    };

    let lookup = match fetch_rust_release(&client, &repo, &triple, opts.git_ref.as_deref()) {
        Ok(v) => v,
        Err(e) => return (1, out, format!("champ: {e}\n")),
    };

    let Some(target) = lookup else {
        if opts.git_ref.is_some() {
            return (
                1,
                out,
                format!(
                    "champ: no signed Rust CLI release for ref {:?} on {triple}\n",
                    opts.git_ref.as_deref()
                ),
            );
        }
        return (
            1,
            out,
            "champ: no signed Rust CLI release found for this platform\n".into(),
        );
    };

    err.push_str(&format!(
        "champ: installed {current}\nchamp: latest    {} ({})\n",
        target.version, target.tag
    ));

    let cmp = compare_semver(&target.version, &current);
    let same = cmp == 0;
    if same && !opts.force {
        if opts.check {
            out.push_str(&format!(
                "Already at latest: champ {current} ({}). Run 'champ update --force' to reinstall.\n",
                target.tag
            ));
            return (0, out, err);
        }
        out.push_str(&format!(
            "Already up to date: champ {current} ({}).\n",
            target.tag
        ));
        return (0, out, err);
    }

    if opts.check {
        if cmp > 0 {
            out.push_str(&format!(
                "Update available: champ {current} -> {} ({}). Run 'champ update' to install.\n",
                target.version, target.tag
            ));
        } else if opts.force && same {
            out.push_str(&format!(
                "Already at latest: champ {current} ({}). Run 'champ update --force' to install.\n",
                target.tag
            ));
        } else if cmp < 0 {
            out.push_str(&format!(
                "Already up to date: champ {current} (newer than latest published {} ({})).\n",
                target.version, target.tag
            ));
        } else {
            out.push_str(&format!(
                "Already at latest: champ {current} ({}).\n",
                target.tag
            ));
        }
        return (0, out, err);
    }

    if !opts.force && cmp < 0 {
        out.push_str(&format!(
            "Already up to date: champ {current} ({}).\n",
            target.tag
        ));
        return (0, out, err);
    }

    let dest = match resolve_install_binary(opts.prefix.as_deref()) {
        Ok(p) => p,
        Err(e) => return (1, out, format!("champ: {e}\n")),
    };

    err.push_str(&format!(
        "[champ] {} champ {} ({})\n",
        if opts.force && same {
            "reinstalling"
        } else {
            "updating"
        },
        target.version,
        target.tag
    ));
    err.push_str(&format!(
        "[champ] downloading {} from {}...\n",
        target.asset_name, target.tag
    ));

    if let Err(e) = install_release_binary(
        &client,
        &target,
        &dest,
        &target.version,
        DEFAULT_RELEASE_PUBLIC_KEY,
    ) {
        return (1, out, format!("champ: release install failed: {e}\n"));
    }

    warn_path_shadow(&dest, &mut err);

    if opts.force && same {
        out.push_str(&format!(
            "Reinstalled champ {} ({}).\n",
            target.version, target.tag
        ));
    } else {
        out.push_str(&format!(
            "Updated champ: {current} -> {}.\n",
            target.version
        ));
    }
    (0, out, err)
}

fn detect_target_triple() -> Result<&'static str, String> {
    let triple = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else {
        return Err(format!(
            "unsupported platform for Rust release binary ({}-{})",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    };
    Ok(triple)
}

fn resolve_repo(raw: Option<&str>) -> Result<String, String> {
    let env_repo = std::env::var("CHAMP_UPDATE_REPO").ok();
    let trimmed = raw
        .or(env_repo.as_deref())
        .unwrap_or("")
        .trim();
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_REPO.to_string());
    }
    if trimmed.starts_with('-') {
        return Err(format!("invalid repo \"{trimmed}\" — cannot start with \"-\""));
    }
    if let Some(rest) = trimmed.strip_prefix("https://github.com/") {
        let slug = rest.trim_end_matches(".git").trim_end_matches('/');
        if slug.contains('/') && !slug.contains(' ') {
            return Ok(slug.to_string());
        }
    }
    if let Some(rest) = trimmed.strip_prefix("git@github.com:") {
        let slug = rest.trim_end_matches(".git");
        if slug.contains('/') {
            return Ok(slug.to_string());
        }
    }
    if trimmed.contains('/') && !trimmed.contains(' ') {
        return Ok(trimmed.to_string());
    }
    Err(format!("invalid repo URL \"{trimmed}\""))
}

fn validate_ref(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Some("ref cannot be empty".into());
    }
    if trimmed.starts_with('-') {
        return Some(format!("invalid ref \"{trimmed}\" — cannot start with \"-\""));
    }
    if trimmed.contains(char::is_whitespace) {
        return Some(format!("invalid ref \"{trimmed}\" — cannot contain whitespace"));
    }
    None
}

fn http_client() -> Result<Client, String> {
    Client::builder()
        .user_agent("champ-cli")
        .https_only(true)
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())
}

fn github_api_base() -> String {
    std::env::var("CHAMP_GITHUB_API").unwrap_or_else(|_| "https://api.github.com".into())
}

fn fetch_rust_release(
    client: &Client,
    repo: &str,
    triple: &str,
    git_ref: Option<&str>,
) -> Result<Option<ReleaseAsset>, String> {
    let url = format!("{}/repos/{repo}/releases?per_page=100", github_api_base());
    let response = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| format!("failed to query releases: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "failed to query releases: HTTP {}",
            response.status()
        ));
    }
    let payload: Value = response.json().map_err(|e| e.to_string())?;
    let releases = payload.as_array().ok_or_else(|| "invalid releases payload".to_string())?;

    let suffix = format!("-{triple}.tar.gz");
    let mut candidates: Vec<ReleaseAsset> = Vec::new();
    for item in releases {
        let tag = item
            .get("tag_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if tag.is_empty() {
            continue;
        }
        if item.get("draft").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        if item.get("prerelease").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        let version = tag.trim_start_matches('v').to_string();
        if !version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            continue;
        }
        if let Some(want) = git_ref {
            if !tag_matches_ref(&tag, &version, want) {
                continue;
            }
        }
        let assets = item
            .get("assets")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let asset = assets.iter().find_map(|a| {
            let name = a.get("name")?.as_str()?;
            if !name.starts_with("champ-") || !name.ends_with(&suffix) || name.contains("champ-cli-")
            {
                return None;
            }
            let url = a.get("browser_download_url")?.as_str()?.to_string();
            Some((name.to_string(), url))
        });
        let Some((asset_name, download_url)) = asset else {
            continue;
        };
        let checksum_name = format!("{asset_name}.sha256");
        let Some(checksum_url) = assets.iter().find_map(|a| {
            let name = a.get("name")?.as_str()?;
            if name != checksum_name {
                return None;
            }
            Some(a.get("browser_download_url")?.as_str()?.to_string())
        }) else {
            continue;
        };
        candidates.push(ReleaseAsset {
            tag,
            version,
            asset_name,
            download_url,
            checksum_url,
        });
    }

    if git_ref.is_some() {
        return Ok(candidates.into_iter().next());
    }
    candidates.sort_by(|a, b| compare_semver(&b.version, &a.version).cmp(&0));
    Ok(candidates.into_iter().next())
}

fn tag_matches_ref(tag: &str, version: &str, want: &str) -> bool {
    let want = want.trim().trim_start_matches('v');
    tag == want
        || tag == format!("v{want}")
        || version == want
        || version == want.trim_start_matches('v')
}

pub fn compare_semver(a: &str, b: &str) -> i32 {
    let parse = |v: &str| -> ([u32; 3], String) {
        let clean = v.trim().trim_start_matches('v');
        let (core, pre) = clean
            .split_once('-')
            .map(|(c, p)| (c, p.to_string()))
            .unwrap_or((clean, String::new()));
        let mut nums = [0u32; 3];
        for (i, part) in core.split('.').take(3).enumerate() {
            nums[i] = part.parse().unwrap_or(0);
        }
        (nums, pre)
    };
    let (na, pa) = parse(a);
    let (nb, pb) = parse(b);
    for i in 0..3 {
        if na[i] > nb[i] {
            return 1;
        }
        if na[i] < nb[i] {
            return -1;
        }
    }
    if pa.is_empty() && !pb.is_empty() {
        return 1;
    }
    if !pa.is_empty() && pb.is_empty() {
        return -1;
    }
    if pa == pb {
        return 0;
    }
    if pa > pb {
        1
    } else {
        -1
    }
}

fn resolve_install_binary(prefix: Option<&str>) -> Result<PathBuf, String> {
    if let Some(p) = prefix {
        let trimmed = p.trim();
        if trimmed.is_empty() {
            return Err("prefix cannot be empty".into());
        }
        let mut dest = PathBuf::from(trimmed);
        if dest.file_name().is_some_and(|n| n == "champ") {
            return Ok(dest);
        }
        dest.push("bin");
        dest.push("champ");
        return Ok(dest);
    }
    if let Ok(prefix_env) = std::env::var("CHAMP_PREFIX") {
        let trimmed = prefix_env.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed).join("bin").join("champ"));
        }
    }
    std::env::current_exe().map_err(|e| format!("cannot resolve install path: {e}"))
}

fn install_release_binary(
    client: &Client,
    target: &ReleaseAsset,
    dest: &Path,
    expected_version: &str,
    public_key_pem: &str,
) -> Result<(), String> {
    let artifact = download_bytes(client, &target.download_url)?;
    let checksum = download_bytes(client, &target.checksum_url)?;
    let sig_url = format!("{}.sig", target.checksum_url);
    let signature = try_download_bytes(client, &sig_url).ok();

    let parsed = parse_checksum_file(&checksum).ok_or_else(|| "malformed checksum file".to_string())?;
    if parsed.file_name != target.asset_name {
        return Err(format!(
            "checksum filename mismatch (expected {}, got {})",
            target.asset_name, parsed.file_name
        ));
    }
    match signature {
        Some(sig) => verify_signed_artifact(&artifact, &checksum, &sig, public_key_pem)?,
        None => {
            verify_artifact_digest(&artifact, &checksum)?;
        }
    }

    let extracted = extract_champ_binary(&artifact)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let staging = dest.with_extension("update-staging");
    fs::copy(&extracted, &staging).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    fs::rename(&staging, dest).map_err(|e| e.to_string())?;

    let reported = read_installed_version(dest)?;
    if extract_version_label(&reported).as_deref() != Some(expected_version) {
        return Err(format!(
            "installed version mismatch: expected {expected_version}, got {}",
            reported.trim()
        ));
    }
    Ok(())
}

fn download_bytes(client: &Client, url: &str) -> Result<Vec<u8>, String> {
    let mut response = client.get(url).send().map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("download failed: HTTP {}", response.status()));
    }
    let mut buf = Vec::new();
    response.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

fn try_download_bytes(client: &Client, url: &str) -> Result<Vec<u8>, String> {
    let mut response = client.get(url).send().map_err(|e| e.to_string())?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("not found".into());
    }
    if !response.status().is_success() {
        return Err(format!("download failed: HTTP {}", response.status()));
    }
    let mut buf = Vec::new();
    response.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

fn extract_champ_binary(artifact: &[u8]) -> Result<PathBuf, String> {
    let tmp = std::env::temp_dir().join(format!("champ-update-{}", std::process::id()));
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let archive = tmp.join("artifact.tar.gz");
    fs::write(&archive, artifact).map_err(|e| e.to_string())?;
    let status = Command::new("tar")
        .args(["-xzf"])
        .arg(&archive)
        .arg("-C")
        .arg(&tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status()
        .map_err(|e| format!("failed to run tar: {e}"))?;
    if !status.success() {
        return Err("failed to extract release archive".into());
    }
    for name in ["champ", "champ.exe"] {
        let candidate = tmp.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err("release archive missing champ binary".into())
}

fn read_installed_version(bin: &Path) -> Result<String, String> {
    let output = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn extract_version_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let re = regex::Regex::new(r"\bv?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\b").ok()?;
    re.captures(trimmed)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

fn warn_path_shadow(installed: &Path, err: &mut String) {
    let Some(path_var) = std::env::var_os("PATH") else {
        return;
    };
    let installed_dir = match installed.parent() {
        Some(p) => p,
        None => return,
    };
    let target_canon = installed.canonicalize().unwrap_or_else(|_| installed.to_path_buf());
    for dir in std::env::split_paths(&path_var) {
        if dir == installed_dir {
            continue;
        }
        let other = dir.join(if cfg!(windows) { "champ.exe" } else { "champ" });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_semver_orders_stable_releases() {
        assert!(compare_semver("2.16.4", "2.16.3") > 0);
        assert!(compare_semver("2.16.3", "2.16.4") < 0);
        assert_eq!(compare_semver("2.16.0", "2.16.0"), 0);
    }

    #[test]
    fn tag_ref_matching() {
        assert!(tag_matches_ref("v2.1.0", "2.1.0", "2.1.0"));
        assert!(tag_matches_ref("v2.1.0", "2.1.0", "v2.1.0"));
        assert!(!tag_matches_ref("v2.1.0", "2.1.0", "main"));
    }

    #[test]
    fn extracts_version_label() {
        assert_eq!(
            extract_version_label("champ 2.16.4\n").as_deref(),
            Some("2.16.4")
        );
    }
}