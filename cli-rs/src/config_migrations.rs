//! Idempotent, schema-versioned config migration runner (#807).
//!
//! Migrates user configuration files (`config.yaml`, `providers.json`, `policy.json`)
//! across schema versions (v1 -> v2) with timestamped backups and automatic rollback
//! on validation or write failures.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value as JsonValue;
use serde_yaml::Value as YamlValue;

pub const CURRENT_CONFIG_SCHEMA_VERSION: u64 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationFileOutcome {
    pub path: PathBuf,
    pub from_version: u64,
    pub to_version: u64,
    pub backup_path: Option<PathBuf>,
    pub changed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MigrationSummary {
    pub outcomes: Vec<MigrationFileOutcome>,
}

impl MigrationSummary {
    pub fn changed_count(&self) -> usize {
        self.outcomes.iter().filter(|o| o.changed).count()
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn create_timestamped_backup(path: &Path) -> Result<PathBuf, String> {
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let backup = path.with_file_name(format!("{fname}.bak.{}", now_ms()));
    let bytes = fs::read(path).map_err(|e| format!("read {} for backup: {e}", path.display()))?;
    crate::security::write_atomic_secure(&backup, &bytes, true)?;
    Ok(backup)
}

fn restore_backup(path: &Path, backup: &Path) {
    if let Ok(bytes) = fs::read(backup) {
        let _ = crate::security::write_atomic_secure(path, &bytes, true);
    }
}

/// Migrate a single YAML config file (`~/.champ/config.yaml`) from v1 -> v2.
pub fn migrate_config_yaml(path: &Path, dry_run: bool) -> Result<MigrationFileOutcome, String> {
    if !path.is_file() {
        return Ok(MigrationFileOutcome {
            path: path.to_path_buf(),
            from_version: CURRENT_CONFIG_SCHEMA_VERSION,
            to_version: CURRENT_CONFIG_SCHEMA_VERSION,
            backup_path: None,
            changed: false,
        });
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut doc: YamlValue = serde_yaml::from_str(&raw)
        .map_err(|e| format!("invalid YAML in {}: {e}", path.display()))?;
    let Some(map) = doc.as_mapping_mut() else {
        return Err(format!(
            "invalid config root in {}: expected YAML mapping",
            path.display()
        ));
    };

    let version_key = YamlValue::String("schemaVersion".into());
    let cur_ver = map
        .get(&version_key)
        .and_then(|v| v.as_u64())
        .unwrap_or(1);

    if cur_ver >= CURRENT_CONFIG_SCHEMA_VERSION {
        return Ok(MigrationFileOutcome {
            path: path.to_path_buf(),
            from_version: cur_ver,
            to_version: cur_ver,
            backup_path: None,
            changed: false,
        });
    }

    // v1 -> v2 normalization:
    // - Promote legacy top-level `otlpEndpoint` into `telemetry.otlpEndpoint`
    // - Record `schemaVersion: 2`
    let legacy_otlp_key = YamlValue::String("otlpEndpoint".into());
    if let Some(legacy_ep) = map.remove(&legacy_otlp_key) {
        let tel_key = YamlValue::String("telemetry".into());
        let tel_entry = map
            .entry(tel_key)
            .or_insert_with(|| YamlValue::Mapping(serde_yaml::Mapping::new()));
        if let Some(tel_map) = tel_entry.as_mapping_mut() {
            tel_map
                .entry(YamlValue::String("otlpEndpoint".into()))
                .or_insert(legacy_ep);
        }
    }
    map.insert(
        version_key,
        YamlValue::Number(serde_yaml::Number::from(CURRENT_CONFIG_SCHEMA_VERSION)),
    );

    if dry_run {
        return Ok(MigrationFileOutcome {
            path: path.to_path_buf(),
            from_version: cur_ver,
            to_version: CURRENT_CONFIG_SCHEMA_VERSION,
            backup_path: None,
            changed: true,
        });
    }

    let backup = create_timestamped_backup(path)?;
    let serialized = serde_yaml::to_string(&doc)
        .map_err(|e| format!("serialize migrated YAML: {e}"))?;
    if let Err(e) = crate::security::write_atomic_secure(path, serialized.as_bytes(), true) {
        restore_backup(path, &backup);
        return Err(format!("write migrated {}: {e}", path.display()));
    }
    // Verify post-write round-trip; roll back on any corruption.
    if fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_yaml::from_str::<YamlValue>(&s).ok())
        .is_none()
    {
        restore_backup(path, &backup);
        return Err(format!(
            "post-migration validation failed for {}; rolled back to backup",
            path.display()
        ));
    }

    Ok(MigrationFileOutcome {
        path: path.to_path_buf(),
        from_version: cur_ver,
        to_version: CURRENT_CONFIG_SCHEMA_VERSION,
        backup_path: Some(backup),
        changed: true,
    })
}

/// Migrate a JSON config file (`providers.json` or `policy.json`) from v1 -> v2.
pub fn migrate_json_config(
    path: &Path,
    kind: &str,
    dry_run: bool,
) -> Result<MigrationFileOutcome, String> {
    if !path.is_file() {
        return Ok(MigrationFileOutcome {
            path: path.to_path_buf(),
            from_version: CURRENT_CONFIG_SCHEMA_VERSION,
            to_version: CURRENT_CONFIG_SCHEMA_VERSION,
            backup_path: None,
            changed: false,
        });
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut doc: JsonValue = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid JSON in {}: {e}", path.display()))?;
    let Some(obj) = doc.as_object_mut() else {
        return Err(format!(
            "invalid {kind} root in {}: expected JSON object",
            path.display()
        ));
    };

    let cur_ver = obj
        .get("schemaVersion")
        .and_then(|v| v.as_u64())
        .unwrap_or(1);

    if cur_ver >= CURRENT_CONFIG_SCHEMA_VERSION {
        return Ok(MigrationFileOutcome {
            path: path.to_path_buf(),
            from_version: cur_ver,
            to_version: cur_ver,
            backup_path: None,
            changed: false,
        });
    }

    // v1 -> v2 normalization for policy.json: normalize legacy `pattern` field to `target` in rules.
    if kind == "policy" {
        if let Some(rules) = obj.get_mut("rules").and_then(|r| r.as_array_mut()) {
            for rule in rules {
                if let Some(rmap) = rule.as_object_mut() {
                    if !rmap.contains_key("target") {
                        if let Some(pat) = rmap.remove("pattern") {
                            rmap.insert("target".into(), pat);
                        }
                    }
                }
            }
        }
    }
    obj.insert(
        "schemaVersion".into(),
        JsonValue::Number(CURRENT_CONFIG_SCHEMA_VERSION.into()),
    );

    if dry_run {
        return Ok(MigrationFileOutcome {
            path: path.to_path_buf(),
            from_version: cur_ver,
            to_version: CURRENT_CONFIG_SCHEMA_VERSION,
            backup_path: None,
            changed: true,
        });
    }

    let backup = create_timestamped_backup(path)?;
    let serialized = serde_json::to_string_pretty(&doc)
        .map_err(|e| format!("serialize migrated {kind}: {e}"))?
        + "\n";
    if let Err(e) = crate::security::write_atomic_secure(path, serialized.as_bytes(), true) {
        restore_backup(path, &backup);
        return Err(format!("write migrated {}: {e}", path.display()));
    }
    if fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<JsonValue>(&s).ok())
        .is_none()
    {
        restore_backup(path, &backup);
        return Err(format!(
            "post-migration validation failed for {}; rolled back to backup",
            path.display()
        ));
    }

    Ok(MigrationFileOutcome {
        path: path.to_path_buf(),
        from_version: cur_ver,
        to_version: CURRENT_CONFIG_SCHEMA_VERSION,
        backup_path: Some(backup),
        changed: true,
    })
}

/// Run all pending user config migrations under `champ_dir` (usually `~/.champ`).
/// Idempotent and safe to execute automatically on startup or `champ update`.
pub fn run_all_migrations_in_dir(
    champ_dir: &Path,
    dry_run: bool,
) -> Result<MigrationSummary, String> {
    let mut summary = MigrationSummary::default();
    let cfg_path = champ_dir.join("config.yaml");
    if cfg_path.is_file() {
        summary
            .outcomes
            .push(migrate_config_yaml(&cfg_path, dry_run)?);
    }
    let providers_path = champ_dir.join("providers.json");
    if providers_path.is_file() {
        summary
            .outcomes
            .push(migrate_json_config(&providers_path, "providers", dry_run)?);
    }
    let policy_path = champ_dir.join("policy.json");
    if policy_path.is_file() {
        summary
            .outcomes
            .push(migrate_json_config(&policy_path, "policy", dry_run)?);
    }
    Ok(summary)
}

/// Best-effort automatic startup migration runner for the active user's `~/.champ` directory.
pub fn run_startup_migrations() -> MigrationSummary {
    let dir = crate::config_cmd::champ_home().join(".champ");
    run_all_migrations_in_dir(&dir, false).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_v1_to_v2_idempotently_with_backups_and_rejects_invalid_input() {
        let dir = std::env::temp_dir().join(format!("champ-migrate-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let cfg = dir.join("config.yaml");
        let prov = dir.join("providers.json");
        let pol = dir.join("policy.json");

        fs::write(&cfg, "otlpEndpoint: http://localhost:4318\nrouting:\n  mode: auto\n").unwrap();
        fs::write(&prov, r#"{"endpoints": [], "assignments": {}}"#).unwrap();
        fs::write(
            &pol,
            r#"{"rules": [{"action": "deny", "tool": "read_file", "pattern": ".env"}]}"#,
        )
        .unwrap();

        // First run migrates all 3 files and creates timestamped backups.
        let s1 = run_all_migrations_in_dir(&dir, false).expect("migrate v1 -> v2");
        assert_eq!(s1.changed_count(), 3);
        for outcome in &s1.outcomes {
            assert_eq!(outcome.from_version, 1);
            assert_eq!(outcome.to_version, 2);
            let bak = outcome.backup_path.as_ref().expect("backup created");
            assert!(bak.is_file(), "backup file missing: {}", bak.display());
        }

        // Verify normalized schema content.
        let cfg_after: YamlValue =
            serde_yaml::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(cfg_after["schemaVersion"].as_u64(), Some(2));
        assert_eq!(
            cfg_after["telemetry"]["otlpEndpoint"].as_str(),
            Some("http://localhost:4318")
        );

        let pol_after: JsonValue =
            serde_json::from_str(&fs::read_to_string(&pol).unwrap()).unwrap();
        assert_eq!(pol_after["schemaVersion"].as_u64(), Some(2));
        assert_eq!(pol_after["rules"][0]["target"].as_str(), Some(".env"));

        // Second run is a clean idempotent no-op.
        let s2 = run_all_migrations_in_dir(&dir, false).expect("idempotent second run");
        assert_eq!(s2.changed_count(), 0);

        // Corrupt JSON fails cleanly without modifying the original file.
        let corrupt = dir.join("corrupt.json");
        fs::write(&corrupt, "{not valid json").unwrap();
        assert!(migrate_json_config(&corrupt, "policy", false).is_err());
        assert_eq!(fs::read_to_string(&corrupt).unwrap(), "{not valid json");

        let _ = fs::remove_dir_all(&dir);
    }
}
