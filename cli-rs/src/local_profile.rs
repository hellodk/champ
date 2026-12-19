use std::fs;
use serde_yaml::Value as YamlValue;

use crate::config_cmd::{champ_home, config_path};

pub const LOCAL_PROVIDER: &str = "ollama";
pub const LOCAL_BASE_URL: &str = "http://127.0.0.1:11434";
pub const LOCAL_MODEL: &str = "llama3.2";

/// Apply security-first local defaults when no user config exists.
pub fn ensure_local_defaults() -> Result<(), String> {
    let path = config_path();
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let doc = YamlValue::Mapping(serde_yaml::Mapping::from_iter([
        (
            YamlValue::String("provider".into()),
            YamlValue::String(LOCAL_PROVIDER.into()),
        ),
        (
            YamlValue::String("agent".into()),
            YamlValue::Mapping(serde_yaml::Mapping::from_iter([
                (
                    YamlValue::String("permissionProfile".into()),
                    YamlValue::String("supervised".into()),
                ),
                (
                    YamlValue::String("defaultMode".into()),
                    YamlValue::String("agent".into()),
                ),
            ])),
        ),
        (
            YamlValue::String("routing".into()),
            YamlValue::Mapping(serde_yaml::Mapping::from_iter([(
                YamlValue::String("mode".into()),
                YamlValue::String("smart".into()),
            )])),
        ),
        (
            YamlValue::String("indexing".into()),
            YamlValue::Mapping(serde_yaml::Mapping::from_iter([
                (
                    YamlValue::String("enabled".into()),
                    YamlValue::Bool(true),
                ),
                (
                    YamlValue::String("embeddingModel".into()),
                    YamlValue::String("nomic-embed-text".into()),
                ),
            ])),
        ),
        (
            YamlValue::String("providers".into()),
            YamlValue::Mapping(serde_yaml::Mapping::from_iter([(
                YamlValue::String(LOCAL_PROVIDER.into()),
                YamlValue::Mapping(serde_yaml::Mapping::from_iter([
                    (
                        YamlValue::String("baseUrl".into()),
                        YamlValue::String(LOCAL_BASE_URL.into()),
                    ),
                    (
                        YamlValue::String("model".into()),
                        YamlValue::String(LOCAL_MODEL.into()),
                    ),
                ])),
            )])),
        ),
    ]));
    let body = serde_yaml::to_string(&doc).map_err(|e| e.to_string())?;
    fs::write(&path, body).map_err(|e| e.to_string())?;
    let providers = champ_home().join(".champ").join("providers.json");
    if !providers.exists() {
        let _ = fs::create_dir_all(providers.parent().unwrap());
        let seed = format!(
            r#"{{
  "version": 1,
  "endpoints": [{{
    "id": "ep_local_ollama",
    "name": "Local Ollama",
    "provider": "ollama",
    "baseUrl": "{LOCAL_BASE_URL}",
    "credential": null,
    "enabled": true,
    "isDefault": true,
    "models": [{{"id": "{LOCAL_MODEL}"}}]
  }}],
  "assignments": {{
    "default": {{ "endpointId": "ep_local_ollama", "model": "{LOCAL_MODEL}" }}
  }},
  "routingMode": "auto"
}}
"#
        );
        fs::write(providers, seed).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn local_profile_readme_hint() -> &'static str {
    "Wrote ~/.champ/config.yaml with local Ollama defaults (supervised profile, indexing on).\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_are_localhost() {
        assert!(LOCAL_BASE_URL.contains("127.0.0.1"));
        assert_eq!(LOCAL_PROVIDER, "ollama");
    }
}