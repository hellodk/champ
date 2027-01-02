//! Persistent cross-session Memory Bank (`~/.champ/memory/<slug>.md` and
//! workspace `<state>/.champ/memory/<slug>.md`) (#804).
//!
//! Security invariants:
//! - Strict slug allowlist (`^[a-z0-9][a-z0-9_-]{0,63}$`) preventing path traversal.
//! - Workspace memory scope is strictly gated on `security::is_workspace_trusted`.
//! - Every save and read scrubs secrets via `security::scrub_secrets_unbounded`.
//! - Symlink-safe atomic writes (`write_atomic_secure_bytes_under`) serialized with
//!   `AdvisoryFileLock`.
//! - Bounded storage: max 4 KiB per entry, max 64 entries per scope, and max
//!   2,000 chars for the system-prompt index.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config_cmd::champ_home;
use crate::file_lock::AdvisoryFileLock;
use crate::remote_ssh::effective_local_state_dir;
use crate::security::{
    is_workspace_trusted, scrub_secrets_unbounded, write_atomic_secure_bytes_under,
};

pub const MAX_ENTRY_BYTES: usize = 4 * 1024;
pub const MAX_ENTRIES_PER_SCOPE: usize = 64;
pub const MAX_PROMPT_INDEX_CHARS: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryScope {
    Global,
    Workspace,
}

impl MemoryScope {
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryScope::Global => "global",
            MemoryScope::Workspace => "workspace",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryCommand {
    List,
    Show { slug: String },
    Save { slug: String, content: String },
    Remove { slug: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntrySummary {
    pub slug: String,
    pub scope: MemoryScope,
    pub bytes: usize,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntry {
    pub slug: String,
    pub scope: MemoryScope,
    pub content: String,
}

/// Validate a memory slug against `^[a-z0-9][a-z0-9_-]{0,63}$`.
pub fn validate_slug(slug: &str) -> Result<&str, String> {
    let trimmed = slug.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(format!(
            "invalid memory slug \"{slug}\": must be 1..=64 chars matching ^[a-z0-9][a-z0-9_-]{{0,63}}$"
        ));
    }
    let bytes = trimmed.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return Err(format!(
            "invalid memory slug \"{slug}\": must start with lowercase letter or digit"
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
    {
        return Err(format!(
            "invalid memory slug \"{slug}\": only lowercase ASCII letters, digits, '-' and '_' allowed"
        ));
    }
    Ok(trimmed)
}

fn global_memory_root() -> PathBuf {
    champ_home().join(".champ").join("memory")
}

fn workspace_memory_root(workspace: &Path) -> PathBuf {
    effective_local_state_dir(workspace)
        .join(".champ")
        .join("memory")
}

fn scope_dir_and_lock(
    workspace: &Path,
    scope: MemoryScope,
) -> Result<(PathBuf, PathBuf, bool), String> {
    match scope {
        MemoryScope::Global => {
            let dir = global_memory_root();
            let lock = dir.join(".memory.lock");
            Ok((dir, lock, true))
        }
        MemoryScope::Workspace => {
            if !is_workspace_trusted(workspace) {
                return Err(
                    "workspace memory is disabled for untrusted workspaces; trust the workspace or use --global"
                        .to_string(),
                );
            }
            let dir = workspace_memory_root(workspace);
            let lock = dir.join(".memory.lock");
            Ok((dir, lock, false))
        }
    }
}

fn acquire_scope_lock(
    workspace: &Path,
    scope: MemoryScope,
    exclusive: bool,
) -> Result<(PathBuf, AdvisoryFileLock, bool), String> {
    let (dir, lock_path, secret_perms) = scope_dir_and_lock(workspace, scope)?;
    if let Ok(meta) = fs::symlink_metadata(&dir) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing symlinked memory directory: {}",
                dir.display()
            ));
        }
    }
    fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create memory directory {}: {e}", dir.display()))?;
    let guard = match scope {
        MemoryScope::Global => AdvisoryFileLock::acquire_path(&lock_path, exclusive)?,
        MemoryScope::Workspace => {
            let state_root = effective_local_state_dir(workspace);
            AdvisoryFileLock::acquire_under(&state_root, &lock_path, exclusive)?
        }
    };
    Ok((dir, guard, secret_perms))
}

fn read_markdown_no_symlink(path: &Path) -> Result<Option<String>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("failed to stat memory entry: {e}")),
    };
    if meta.file_type().is_symlink() {
        return Err("refusing to read symlinked memory entry".to_string());
    }
    if !meta.file_type().is_file() {
        return Err("memory entry path is not a regular file".to_string());
    }
    if meta.len() as usize > MAX_ENTRY_BYTES * 2 {
        return Err(format!(
            "memory entry exceeds maximum allowed size ({MAX_ENTRY_BYTES} bytes)"
        ));
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("failed to read memory entry: {e}"))?;
    let scrubbed = scrub_secrets_unbounded(&raw);
    let capped: String = if scrubbed.len() > MAX_ENTRY_BYTES {
        let mut end = MAX_ENTRY_BYTES;
        while end > 0 && !scrubbed.is_char_boundary(end) {
            end -= 1;
        }
        scrubbed[..end].to_string()
    } else {
        scrubbed
    };
    Ok(Some(capped))
}

fn preview_line(content: &str) -> String {
    let first = content
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let cleaned = first.trim_start_matches('#').trim();
    let mut out: String = cleaned.chars().take(120).collect();
    if cleaned.chars().count() > 120 {
        out.push_str("...");
    }
    out
}

fn list_scope_entries(
    workspace: &Path,
    scope: MemoryScope,
) -> Result<Vec<MemoryEntrySummary>, String> {
    let (dir, _, _) = match scope {
        MemoryScope::Global => (global_memory_root(), PathBuf::new(), true),
        MemoryScope::Workspace => {
            if !is_workspace_trusted(workspace) {
                return Ok(Vec::new());
            }
            (workspace_memory_root(workspace), PathBuf::new(), false)
        }
    };
    if !dir.exists() {
        return Ok(Vec::new());
    }
    if let Ok(meta) = fs::symlink_metadata(&dir) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing symlinked memory directory: {}",
                dir.display()
            ));
        }
    }
    let mut slugs: Vec<String> = Vec::new();
    let entries = fs::read_dir(&dir)
        .map_err(|e| format!("failed to read memory directory {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if validate_slug(stem).is_ok() {
            slugs.push(stem.to_string());
        }
    }
    slugs.sort();
    slugs.truncate(MAX_ENTRIES_PER_SCOPE);

    let mut out = Vec::new();
    for slug in slugs {
        let path = dir.join(format!("{slug}.md"));
        if let Ok(Some(content)) = read_markdown_no_symlink(&path) {
            out.push(MemoryEntrySummary {
                slug,
                scope,
                bytes: content.len(),
                preview: preview_line(&content),
            });
        }
    }
    Ok(out)
}

/// List memory entries from the requested scope (or both global + trusted workspace when `None`).
pub fn list_entries(
    workspace: &Path,
    scope_filter: Option<MemoryScope>,
) -> Result<Vec<MemoryEntrySummary>, String> {
    match scope_filter {
        Some(MemoryScope::Global) => list_scope_entries(workspace, MemoryScope::Global),
        Some(MemoryScope::Workspace) => {
            if !is_workspace_trusted(workspace) {
                return Err(
                    "workspace memory is disabled for untrusted workspaces; trust the workspace or use --global"
                        .to_string(),
                );
            }
            list_scope_entries(workspace, MemoryScope::Workspace)
        }
        None => {
            let mut all = list_scope_entries(workspace, MemoryScope::Workspace)?;
            all.extend(list_scope_entries(workspace, MemoryScope::Global)?);
            Ok(all)
        }
    }
}

/// Read a single memory entry by slug. When `scope_filter` is `None`, checks trusted workspace
/// first and falls back to global.
pub fn read_entry(
    workspace: &Path,
    slug: &str,
    scope_filter: Option<MemoryScope>,
) -> Result<Option<MemoryEntry>, String> {
    let valid = validate_slug(slug)?;
    let scopes: Vec<MemoryScope> = match scope_filter {
        Some(MemoryScope::Global) => vec![MemoryScope::Global],
        Some(MemoryScope::Workspace) => {
            if !is_workspace_trusted(workspace) {
                return Err(
                    "workspace memory is disabled for untrusted workspaces; trust the workspace or use --global"
                        .to_string(),
                );
            }
            vec![MemoryScope::Workspace]
        }
        None => {
            if is_workspace_trusted(workspace) {
                vec![MemoryScope::Workspace, MemoryScope::Global]
            } else {
                vec![MemoryScope::Global]
            }
        }
    };

    for scope in scopes {
        let dir = match scope {
            MemoryScope::Global => global_memory_root(),
            MemoryScope::Workspace => workspace_memory_root(workspace),
        };
        if !dir.exists() {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&dir) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing symlinked memory directory: {}",
                    dir.display()
                ));
            }
        }
        let path = dir.join(format!("{valid}.md"));
        if let Some(content) = read_markdown_no_symlink(&path)? {
            return Ok(Some(MemoryEntry {
                slug: valid.to_string(),
                scope,
                content,
            }));
        }
    }
    Ok(None)
}

/// Save (create or overwrite) a memory entry in the chosen scope with secret scrubbing,
/// size & count bounds, advisory locking, and symlink-safe atomic write.
pub fn save_entry(
    workspace: &Path,
    slug: &str,
    content: &str,
    scope: MemoryScope,
) -> Result<MemoryEntry, String> {
    let valid = validate_slug(slug)?;
    let scrubbed = scrub_secrets_unbounded(content).trim().to_string();
    if scrubbed.is_empty() {
        return Err("memory content cannot be empty".to_string());
    }
    let body = format!("{scrubbed}\n");
    if body.len() > MAX_ENTRY_BYTES {
        return Err(format!(
            "memory entry \"{valid}\" exceeds maximum size ({} bytes > {MAX_ENTRY_BYTES} bytes)",
            body.len()
        ));
    }

    let (dir, _lock, secret_perms) = acquire_scope_lock(workspace, scope, true)?;
    let target = dir.join(format!("{valid}.md"));

    // Reject symlink target explicitly before counting or writing.
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            return Err("refusing to overwrite symlinked memory entry".to_string());
        }
    } else {
        // New entry: enforce MAX_ENTRIES_PER_SCOPE.
        let existing_count = fs::read_dir(&dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("md"))
                    .count()
            })
            .unwrap_or(0);
        if existing_count >= MAX_ENTRIES_PER_SCOPE {
            return Err(format!(
                "memory scope \"{}\" reached maximum of {MAX_ENTRIES_PER_SCOPE} entries; remove an entry first",
                scope.as_str()
            ));
        }
    }

    write_atomic_secure_bytes_under(&dir, &target, body.as_bytes(), secret_perms)?;
    Ok(MemoryEntry {
        slug: valid.to_string(),
        scope,
        content: body,
    })
}

/// Remove a memory entry from the given scope (returns `true` if deleted, `false` if not found).
pub fn remove_entry(
    workspace: &Path,
    slug: &str,
    scope: MemoryScope,
) -> Result<bool, String> {
    let valid = validate_slug(slug)?;
    let (dir, _lock, _) = acquire_scope_lock(workspace, scope, true)?;
    let target = dir.join(format!("{valid}.md"));
    let meta = match fs::symlink_metadata(&target) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("failed to inspect memory entry: {e}")),
    };
    if meta.file_type().is_symlink() {
        return Err("refusing to remove symlinked memory entry".to_string());
    }
    fs::remove_file(&target).map_err(|e| format!("failed to remove memory entry: {e}"))?;
    Ok(true)
}

/// Format a compact, secret-scrubbed index of persistent memory entries for system-prompt
/// injection, strictly capped at `MAX_PROMPT_INDEX_CHARS` (2,000 chars).
pub fn format_prompt_index(workspace: &Path) -> Option<String> {
    let entries = list_entries(workspace, None).ok()?;
    if entries.is_empty() {
        return None;
    }
    let header = "Persistent Memory Bank (use `memory_read` with a slug to inspect full details, or `memory_save` to store durable learnings):\n";
    let mut out = String::from(header);
    let mut included = 0usize;
    for entry in &entries {
        let line = if entry.preview.is_empty() {
            format!("- [{}] {}\n", entry.scope.as_str(), entry.slug)
        } else {
            format!(
                "- [{}] {}: {}\n",
                entry.scope.as_str(),
                entry.slug,
                entry.preview
            )
        };
        if out.chars().count() + line.chars().count() > MAX_PROMPT_INDEX_CHARS {
            let remaining = entries.len().saturating_sub(included);
            let footer = format!("... ({remaining} more memory entries omitted; use `memory_read`)");
            if out.chars().count() + footer.chars().count() <= MAX_PROMPT_INDEX_CHARS {
                out.push_str(&footer);
            }
            break;
        }
        out.push_str(&line);
        included += 1;
    }
    Some(out.trim_end().to_string())
}

/// Execute `champ memory list|show|save|rm` CLI subcommand.
pub fn run_memory_cli(
    workspace: &Path,
    scope: Option<MemoryScope>,
    command: MemoryCommand,
) -> (i32, String, String) {
    match command {
        MemoryCommand::List => match list_entries(workspace, scope) {
            Ok(entries) => {
                if entries.is_empty() {
                    return (
                        0,
                        "No memory entries found. Use `champ memory save <slug> <content>` to create one.\n"
                            .to_string(),
                        String::new(),
                    );
                }
                let mut out = String::new();
                for e in entries {
                    out.push_str(&format!(
                        "{}\t{}\t{}B\t{}\n",
                        e.scope.as_str(),
                        e.slug,
                        e.bytes,
                        e.preview
                    ));
                }
                (0, out, String::new())
            }
            Err(e) => (1, String::new(), format!("champ: {e}\n")),
        },
        MemoryCommand::Show { slug } => match read_entry(workspace, &slug, scope) {
            Ok(Some(entry)) => (0, entry.content, String::new()),
            Ok(None) => (
                1,
                String::new(),
                format!("champ: memory entry \"{slug}\" not found\n"),
            ),
            Err(e) => (1, String::new(), format!("champ: {e}\n")),
        },
        MemoryCommand::Save { slug, content } => {
            let target_scope = scope.unwrap_or_else(|| {
                if is_workspace_trusted(workspace) {
                    MemoryScope::Workspace
                } else {
                    MemoryScope::Global
                }
            });
            match save_entry(workspace, &slug, &content, target_scope) {
                Ok(entry) => (
                    0,
                    format!(
                        "Saved memory \"{}\" ({} scope, {} bytes)\n",
                        entry.slug,
                        entry.scope.as_str(),
                        entry.content.len()
                    ),
                    String::new(),
                ),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
        MemoryCommand::Remove { slug } => {
            let target_scope = scope.unwrap_or_else(|| {
                if is_workspace_trusted(workspace) {
                    MemoryScope::Workspace
                } else {
                    MemoryScope::Global
                }
            });
            match remove_entry(workspace, &slug, target_scope) {
                Ok(true) => (
                    0,
                    format!(
                        "Removed memory \"{}\" ({} scope)\n",
                        slug.trim(),
                        target_scope.as_str()
                    ),
                    String::new(),
                ),
                Ok(false) => (
                    1,
                    String::new(),
                    format!(
                        "champ: memory entry \"{}\" not found in {} scope\n",
                        slug.trim(),
                        target_scope.as_str()
                    ),
                ),
                Err(e) => (1, String::new(), format!("champ: {e}\n")),
            }
        }
    }
}

/// Interactive `/memory` slash command handler for TUI and REPL.
pub fn handle_memory_slash(workspace: &Path, raw_arg: &str) -> String {
    let mut scope: Option<MemoryScope> = None;
    let trimmed = raw_arg.trim();
    if trimmed.is_empty() {
        let (_, out, err) = run_memory_cli(workspace, None, MemoryCommand::List);
        return if err.is_empty() {
            out.trim_end().to_string()
        } else {
            err.trim_end().to_string()
        };
    }

    // Parse leading --global / --workspace flags before subcommand, preserving content verbatim.
    let mut rest = trimmed;
    loop {
        if let Some(after) = rest.strip_prefix("--global") {
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                scope = Some(MemoryScope::Global);
                rest = after.trim_start();
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("--workspace") {
            if after.is_empty() || after.starts_with(char::is_whitespace) {
                scope = Some(MemoryScope::Workspace);
                rest = after.trim_start();
                continue;
            }
        }
        break;
    }

    let mut split = rest.splitn(2, char::is_whitespace);
    let sub = split.next().unwrap_or("");
    let tail = split.next().unwrap_or("").trim();

    let cmd = match sub {
        "" | "list" => MemoryCommand::List,
        "show" | "read" | "get" => {
            if tail.is_empty() {
                return "usage: /memory show [--global|--workspace] <slug>".to_string();
            }
            MemoryCommand::Show {
                slug: tail.split_whitespace().next().unwrap_or("").to_string(),
            }
        }
        "save" | "set" => {
            let mut save_split = tail.splitn(2, char::is_whitespace);
            let slug = save_split.next().unwrap_or("").trim();
            let content = save_split.next().unwrap_or("").trim();
            if slug.is_empty() || content.is_empty() {
                return "usage: /memory save [--global|--workspace] <slug> <content>".to_string();
            }
            MemoryCommand::Save {
                slug: slug.to_string(),
                content: content.to_string(),
            }
        }
        "rm" | "remove" | "delete" => {
            if tail.is_empty() {
                return "usage: /memory rm [--global|--workspace] <slug>".to_string();
            }
            MemoryCommand::Remove {
                slug: tail.split_whitespace().next().unwrap_or("").to_string(),
            }
        }
        _ => {
            return "usage: /memory [--global|--workspace] [list | show <slug> | save <slug> <content> | rm <slug>]".to_string();
        }
    };

    let (_, out, err) = run_memory_cli(workspace, scope, cmd);
    if !err.is_empty() {
        err.trim_end().to_string()
    } else {
        out.trim_end().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_temp_env(tag: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "champ-membank-{tag}-{}-{}",
            std::process::id(),
            crate::security::try_random_hex(4).unwrap()
        ));
        let home = base.join("home");
        let ws = base.join("ws");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&ws).unwrap();
        (home, ws)
    }

    #[test]
    fn slug_validation_enforces_strict_allowlist() {
        assert!(validate_slug("deploy-notes").is_ok());
        assert!(validate_slug("a1_b2-c3").is_ok());
        assert!(validate_slug("0").is_ok());
        assert!(validate_slug("").is_err());
        assert!(validate_slug("-bad").is_err());
        assert!(validate_slug("_bad").is_err());
        assert!(validate_slug("BadCase").is_err());
        assert!(validate_slug("../escape").is_err());
        assert!(validate_slug("a/b").is_err());
        assert!(validate_slug(&"a".repeat(65)).is_err());
        assert!(validate_slug(&"a".repeat(64)).is_ok());
    }

    #[test]
    fn global_and_trusted_workspace_memory_roundtrip_and_scrub_secrets() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var_os("CHAMP_HOME");
        let (home, ws) = fresh_temp_env("roundtrip");
        std::env::set_var("CHAMP_HOME", &home);

        // Untrusted workspace must reject workspace save and allow global save.
        assert!(save_entry(&ws, "arch", "notes", MemoryScope::Workspace).is_err());
        let saved_global = save_entry(
            &ws,
            "api-conventions",
            "Use token sk-live-secret1234567890abcdef in header",
            MemoryScope::Global,
        )
        .unwrap();
        assert!(!saved_global.content.contains("sk-live-secret"));
        assert!(saved_global.content.contains("[REDACTED]"));

        // Trust workspace and verify workspace scope works + shadows global on read.
        crate::security::trust_workspace(&ws).unwrap();
        save_entry(
            &ws,
            "api-conventions",
            "Workspace override notes for API",
            MemoryScope::Workspace,
        )
        .unwrap();

        let resolved = read_entry(&ws, "api-conventions", None).unwrap().unwrap();
        assert_eq!(resolved.scope, MemoryScope::Workspace);
        assert!(resolved.content.contains("Workspace override"));

        let global_only = read_entry(&ws, "api-conventions", Some(MemoryScope::Global))
            .unwrap()
            .unwrap();
        assert_eq!(global_only.scope, MemoryScope::Global);

        let index = format_prompt_index(&ws).unwrap();
        assert!(index.contains("api-conventions"));
        assert!(index.chars().count() <= MAX_PROMPT_INDEX_CHARS);

        assert!(remove_entry(&ws, "api-conventions", MemoryScope::Workspace).unwrap());
        assert!(!remove_entry(&ws, "api-conventions", MemoryScope::Workspace).unwrap());

        if let Some(v) = prev_home {
            std::env::set_var("CHAMP_HOME", v);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        let _ = fs::remove_dir_all(home.parent().unwrap());
    }

    #[test]
    fn memory_enforces_size_cap_and_entry_count_cap() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var_os("CHAMP_HOME");
        let (home, ws) = fresh_temp_env("caps");
        std::env::set_var("CHAMP_HOME", &home);

        // Exceeds 4 KiB cap
        let oversized = "x".repeat(MAX_ENTRY_BYTES + 10);
        assert!(save_entry(&ws, "big", &oversized, MemoryScope::Global).is_err());

        // Fill 64 entries, verify 65th fails, updating existing succeeds, and prompt index stays <= 2000 chars.
        for i in 0..MAX_ENTRIES_PER_SCOPE {
            let slug = format!("entry-{i:02}");
            let body = format!("Memory item number {i} with enough descriptive text to test index truncation.");
            save_entry(&ws, &slug, &body, MemoryScope::Global).unwrap();
        }
        assert!(save_entry(&ws, "entry-64", "overflow", MemoryScope::Global).is_err());
        assert!(save_entry(&ws, "entry-00", "updated content", MemoryScope::Global).is_ok());

        let idx = format_prompt_index(&ws).unwrap();
        assert!(
            idx.chars().count() <= MAX_PROMPT_INDEX_CHARS,
            "index len {} > {MAX_PROMPT_INDEX_CHARS}",
            idx.chars().count()
        );

        if let Some(v) = prev_home {
            std::env::set_var("CHAMP_HOME", v);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        let _ = fs::remove_dir_all(home.parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn memory_rejects_symlinked_entries_on_read_and_write() {
        use std::os::unix::fs::symlink;
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var_os("CHAMP_HOME");
        let (home, ws) = fresh_temp_env("symlink");
        std::env::set_var("CHAMP_HOME", &home);

        let outside = home.parent().unwrap().join("secret.txt");
        fs::write(&outside, "outside secret").unwrap();
        let mem_dir = home.join(".champ").join("memory");
        fs::create_dir_all(&mem_dir).unwrap();
        symlink(&outside, mem_dir.join("sneaky.md")).unwrap();

        assert!(read_entry(&ws, "sneaky", Some(MemoryScope::Global)).is_err());
        assert!(save_entry(&ws, "sneaky", "overwrite", MemoryScope::Global).is_err());
        assert!(remove_entry(&ws, "sneaky", MemoryScope::Global).is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside secret");

        if let Some(v) = prev_home {
            std::env::set_var("CHAMP_HOME", v);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        let _ = fs::remove_dir_all(home.parent().unwrap());
    }
}
