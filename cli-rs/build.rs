use std::fs;
use std::path::PathBuf;

fn main() {
    // Pick up version from repo package.json when building inside the repo.
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let pkg = manifest_dir.join("..").join("package.json");
    println!("cargo:rerun-if-changed={}", pkg.display());
    println!("cargo:rerun-if-env-changed=CHAMP_VERSION");
    if let Ok(ver) = std::env::var("CHAMP_VERSION") {
        let trimmed = ver.trim();
        if !trimmed.is_empty() {
            println!("cargo:rustc-env=CHAMP_VERSION={trimmed}");
            return;
        }
    }
    if let Ok(raw) = fs::read_to_string(&pkg) {
        // tiny parse: look for "version": "x.y.z"
        if let Some(v) = extract_version(&raw) {
            println!("cargo:rustc-env=CHAMP_VERSION={v}");
        }
    }
}

fn extract_version(raw: &str) -> Option<String> {
    let needle = "\"version\"";
    let idx = raw.find(needle)?;
    let rest = &raw[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let after = after.strip_prefix('"')?;
    let end = after.find('"')?;
    let v = &after[..end];
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}
