//! Plugin lifecycle management: validated install, SemVer compatibility checks,
//! SHA-256 integrity verification, atomic upgrades, and safe removal.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{ChampError, ChampResult};

/// Versioned plugin manifest contract (`plugin.json` v2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifestV2 {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub min_champ_version: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Map of relative file path -> lowercase hex SHA-256 digest.
    #[serde(default)]
    pub checksums: HashMap<String, String>,
}

/// Parse a `major.minor.patch` SemVer string (ignoring optional `-prerelease` suffix).
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let core = raw.trim().trim_start_matches('v').split('-').next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn satisfies_min_version(current: &str, minimum: &str) -> bool {
    match (parse_semver(current), parse_semver(minimum)) {
        (Some(cur), Some(min)) => cur >= min,
        _ => false,
    }
}

pub fn is_valid_plugin_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn sha256_file_hex(path: &Path) -> ChampResult<String> {
    let bytes = fs::read(path)
        .map_err(|e| ChampError::io(format!("read plugin file {}", path.display()), e))?;
    let digest = Sha256::digest(&bytes);
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Validate a plugin directory's manifest, SemVer requirement, and declared SHA-256 checksums.
pub fn verify_plugin_dir(plugin_dir: &Path, champ_version: &str) -> ChampResult<PluginManifestV2> {
    let manifest_path = plugin_dir.join("plugin.json");
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| ChampError::io(format!("read {}", manifest_path.display()), e))?;
    let manifest: PluginManifestV2 = serde_json::from_str(&raw)
        .map_err(|e| ChampError::validation("plugin.json", format!("invalid manifest: {e}")))?;

    if !is_valid_plugin_name(&manifest.name) {
        return Err(ChampError::validation(
            "name",
            format!("invalid plugin name '{}'", manifest.name),
        ));
    }
    if parse_semver(&manifest.version).is_none() {
        return Err(ChampError::validation(
            "version",
            format!("invalid SemVer '{}'", manifest.version),
        ));
    }
    if let Some(min_v) = &manifest.min_champ_version {
        if !satisfies_min_version(champ_version, min_v) {
            return Err(ChampError::validation(
                "minChampVersion",
                format!(
                    "plugin '{}' requires champ >= {min_v} (current: {champ_version})",
                    manifest.name
                ),
            ));
        }
    }

    for (rel_path, expected_hex) in &manifest.checksums {
        if rel_path.contains("..") || Path::new(rel_path).is_absolute() {
            return Err(ChampError::validation(
                "checksums",
                format!("unsafe relative path '{rel_path}' in manifest"),
            ));
        }
        let target = plugin_dir.join(rel_path);
        let actual = sha256_file_hex(&target)?;
        if !actual.eq_ignore_ascii_case(expected_hex.trim()) {
            return Err(ChampError::validation(
                "checksums",
                format!(
                    "checksum mismatch for '{rel_path}': expected {expected_hex}, got {actual}"
                ),
            ));
        }
    }

    Ok(manifest)
}

/// Install or upgrade a plugin from `source_dir` into `plugins_root/<name>` via atomic staging.
pub fn install_or_upgrade_plugin(
    source_dir: &Path,
    plugins_root: &Path,
    champ_version: &str,
) -> ChampResult<PluginManifestV2> {
    let manifest = verify_plugin_dir(source_dir, champ_version)?;
    fs::create_dir_all(plugins_root)
        .map_err(|e| ChampError::io(format!("create {}", plugins_root.display()), e))?;

    let stage_dir = plugins_root.join(format!(".stage-{}-{}", manifest.name, std::process::id()));
    let _ = fs::remove_dir_all(&stage_dir);
    copy_dir_recursive(source_dir, &stage_dir)?;

    let final_dir = plugins_root.join(&manifest.name);
    let backup_dir = plugins_root.join(format!(".backup-{}-{}", manifest.name, std::process::id()));
    let _ = fs::remove_dir_all(&backup_dir);

    let had_existing = final_dir.exists();
    if had_existing {
        fs::rename(&final_dir, &backup_dir)
            .map_err(|e| ChampError::io("backup existing plugin", e))?;
    }

    if let Err(e) = fs::rename(&stage_dir, &final_dir) {
        if had_existing {
            let _ = fs::rename(&backup_dir, &final_dir);
        }
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(ChampError::io("activate staged plugin", e));
    }

    if had_existing {
        let _ = fs::remove_dir_all(&backup_dir);
    }
    Ok(manifest)
}

/// Remove an installed plugin safely after validating its name.
pub fn remove_plugin(plugins_root: &Path, name: &str) -> ChampResult<bool> {
    if !is_valid_plugin_name(name) {
        return Err(ChampError::validation(
            "name",
            format!("invalid plugin name '{name}'"),
        ));
    }
    let dir: PathBuf = plugins_root.join(name);
    if !dir.exists() {
        return Ok(false);
    }
    fs::remove_dir_all(&dir).map_err(|e| ChampError::io(format!("remove plugin {name}"), e))?;
    Ok(true)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> ChampResult<()> {
    fs::create_dir_all(dst).map_err(|e| ChampError::io(format!("mkdir {}", dst.display()), e))?;
    for entry in
        fs::read_dir(src).map_err(|e| ChampError::io(format!("readdir {}", src.display()), e))?
    {
        let entry = entry.map_err(|e| ChampError::io("read dir entry", e))?;
        let ty = entry
            .file_type()
            .map_err(|e| ChampError::io("file_type", e))?;
        if ty.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)
                .map_err(|e| ChampError::io(format!("copy {}", target.display()), e))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_verify_upgrade_and_remove_lifecycle() {
        let base = std::env::temp_dir().join(format!("champ-plugin-lc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src-plugin");
        let root = base.join("installed");
        fs::create_dir_all(&src).unwrap();

        let script = b"#!/bin/sh\necho ok\n";
        fs::write(src.join("run.sh"), script).unwrap();
        let hex: String = Sha256::digest(script)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let manifest = serde_json::json!({
            "name": "demo-tool",
            "version": "1.0.0",
            "minChampVersion": "0.1.0",
            "permissions": ["read_only"],
            "checksums": { "run.sh": hex }
        });
        fs::write(src.join("plugin.json"), manifest.to_string()).unwrap();

        let installed = install_or_upgrade_plugin(&src, &root, "0.2.0").unwrap();
        assert_eq!(installed.version, "1.0.0");
        verify_plugin_dir(&root.join("demo-tool"), "0.2.0").unwrap();

        // Tamper detection
        fs::write(root.join("demo-tool").join("run.sh"), b"tampered").unwrap();
        let err = verify_plugin_dir(&root.join("demo-tool"), "0.2.0").unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"));

        // Removal
        assert!(remove_plugin(&root, "demo-tool").unwrap());
        assert!(!root.join("demo-tool").exists());
        let _ = fs::remove_dir_all(&base);
    }
}
