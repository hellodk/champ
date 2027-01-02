//! Hierarchical `.gitignore`, nested `.gitignore`, and `.champignore` matching.
//!
//! Used by codebase indexing, `file_search`, `grep_search` fallback walks,
//! `repo_inventory`, and `repo_map` so generated/build artifacts ignored by git
//! or workspace-local `.champignore` rules are excluded consistently.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

#[derive(Debug, Clone)]
struct IgnoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    has_slash: bool,
    regex: Regex,
    /// Raw normalized pattern for fingerprinting.
    raw: String,
}

/// Workspace-scoped hierarchical ignore matcher supporting `.gitignore`,
/// nested `.gitignore`, `.git/info/exclude`, and `.champignore`.
#[derive(Debug, Clone)]
pub struct WorkspaceIgnore {
    workspace: PathBuf,
    scopes: HashMap<String, Vec<IgnoreRule>>,
    extra_rules: Vec<IgnoreRule>,
}

impl WorkspaceIgnore {
    /// Build a matcher rooted at `workspace` with optional extra glob patterns
    /// (such as `DEFAULT_IGNORE_PATTERNS` or `indexing.ignore`).
    pub fn load(workspace: &Path, extra_patterns: &[String]) -> Self {
        let mut me = Self {
            workspace: workspace.to_path_buf(),
            scopes: HashMap::new(),
            extra_rules: extra_patterns
                .iter()
                .filter_map(|p| compile_rule(p))
                .collect(),
        };
        // Preload root ignore files.
        me.load_dir_rules(workspace, "");
        // Also respect `.git/info/exclude` if present.
        let git_exclude = workspace.join(".git").join("info").join("exclude");
        if let Ok(text) = fs::read_to_string(&git_exclude) {
            let parsed = parse_ignore_lines(&text);
            if !parsed.is_empty() {
                me.scopes.entry(String::new()).or_default().extend(parsed);
            }
        }
        me
    }

    /// Lazily load nested `.gitignore` and `.champignore` rules for a directory.
    pub fn ensure_dir_loaded(&mut self, dir_abs: &Path, dir_rel: &str) {
        let key = normalize_rel(dir_rel);
        if self.scopes.contains_key(&key) {
            return;
        }
        self.load_dir_rules(dir_abs, &key);
    }

    fn load_dir_rules(&mut self, dir_abs: &Path, key: &str) {
        let mut rules = Vec::new();
        for fname in [".gitignore", ".champignore"] {
            let p = dir_abs.join(fname);
            if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&p) {
                rules.extend(parse_ignore_lines(&text));
            }
        }
        self.scopes.insert(key.to_string(), rules);
    }

    /// Collect all ignore rules from the workspace root and any nested directories
    /// already loaded (plus workspace root files) into a stable fingerprint list.
    pub fn fingerprint_entries(&self) -> Vec<String> {
        let mut out = Vec::new();
        for r in &self.extra_rules {
            out.push(format!("extra:{}", r.raw));
        }
        let mut keys: Vec<&String> = self.scopes.keys().collect();
        keys.sort();
        for k in keys {
            if let Some(rules) = self.scopes.get(k) {
                for r in rules {
                    out.push(format!("scope:{k}:{}", r.raw));
                }
            }
        }
        out
    }

    /// Check whether `rel_path` (slash-separated relative to workspace root) is ignored.
    /// Evaluates extra patterns first, then hierarchical `.gitignore`/`.champignore`
    /// scopes from root down to the entry's parent directory (last match wins,
    /// supporting `!negation`).
    pub fn is_ignored(&mut self, rel_path: &str, is_dir: bool) -> bool {
        let rel = normalize_rel(rel_path);
        if rel.is_empty() {
            return false;
        }

        // First check extra baseline patterns (e.g. DEFAULT_IGNORE_PATTERNS / config).
        let mut ignored = false;
        for rule in &self.extra_rules {
            if rule_matches(rule, &rel, is_dir) {
                ignored = !rule.negated;
            }
        }
        if ignored {
            return true;
        }

        // Walk ancestor scopes from workspace root down to parent directory of `rel`.
        let mut scope_chain: Vec<String> = vec![String::new()];
        let parts: Vec<&str> = rel.split('/').collect();
        let dir_depth = if is_dir {
            parts.len().saturating_sub(1)
        } else {
            parts.len().saturating_sub(1)
        };
        let mut prefix = String::new();
        for part in parts.iter().take(dir_depth) {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            let abs = self.workspace.join(&prefix);
            self.ensure_dir_loaded(&abs, &prefix);
            scope_chain.push(prefix.clone());
        }

        for scope_rel in scope_chain {
            let scoped_path = if scope_rel.is_empty() {
                rel.as_str()
            } else if let Some(rest) = rel.strip_prefix(&format!("{scope_rel}/")) {
                rest
            } else {
                continue;
            };
            if let Some(rules) = self.scopes.get(&scope_rel) {
                for rule in rules {
                    if rule_matches(rule, scoped_path, is_dir) {
                        ignored = !rule.negated;
                    }
                }
            }
        }
        ignored
    }

    /// Collect all `.gitignore` / `.champignore` rules across the workspace up to a
    /// bounded depth so `ignore_fingerprint` detects changes in nested ignore files.
    pub fn collect_all_ignore_rules(workspace: &Path, extra_patterns: &[String]) -> Vec<String> {
        let mut matcher = Self::load(workspace, extra_patterns);
        // Walk shallow directories (skipping already-ignored dirs) to register nested ignore files.
        let mut stack: Vec<(PathBuf, String, usize)> = vec![(workspace.to_path_buf(), String::new(), 0)];
        let mut visited = 0usize;
        while let Some((dir, rel, depth)) = stack.pop() {
            if depth > 6 || visited > 2_000 {
                continue;
            }
            visited += 1;
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.filter_map(|e| e.ok()) {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() || !ft.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == ".git" || name == "node_modules" || name == "target" {
                    continue;
                }
                let child_rel = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                if matcher.is_ignored(&child_rel, true) {
                    continue;
                }
                let child_abs = entry.path();
                matcher.ensure_dir_loaded(&child_abs, &child_rel);
                stack.push((child_abs, child_rel, depth + 1));
            }
        }
        matcher.fingerprint_entries()
    }
}

fn normalize_rel(s: &str) -> String {
    let norm = s.replace('\\', "/");
    norm.trim_start_matches("./")
        .trim_start_matches('/')
        .trim_end_matches('/')
        .to_string()
}

fn parse_ignore_lines(text: &str) -> Vec<IgnoreRule> {
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rule) = compile_rule(trimmed) {
            out.push(rule);
        }
    }
    out
}

fn compile_rule(raw_pat: &str) -> Option<IgnoreRule> {
    let mut pat = raw_pat.trim().to_string();
    if pat.is_empty() {
        return None;
    }
    let negated = if let Some(rest) = pat.strip_prefix('!') {
        pat = rest.to_string();
        true
    } else {
        if let Some(rest) = pat.strip_prefix("\\#").or_else(|| pat.strip_prefix("\\!")) {
            pat = rest.to_string();
        }
        false
    };
    if pat.is_empty() {
        return None;
    }
    let dir_only = pat.ends_with('/');
    if dir_only {
        pat = pat.trim_end_matches('/').to_string();
    }
    if pat.is_empty() {
        return None;
    }
    let anchored = pat.starts_with('/');
    if anchored {
        pat = pat.trim_start_matches('/').to_string();
    }
    let has_slash = pat.contains('/');
    let frag = gitignore_glob_to_regex(&pat);
    let expr = if anchored || has_slash {
        format!("^{frag}$")
    } else {
        format!("(^|/){frag}$")
    };
    let regex = Regex::new(&expr).ok()?;
    Some(IgnoreRule {
        negated,
        dir_only,
        anchored,
        has_slash,
        regex,
        raw: raw_pat.trim().to_string(),
    })
}

fn rule_matches(rule: &IgnoreRule, rel: &str, is_dir: bool) -> bool {
    if rule.dir_only {
        if is_dir && rule.regex.is_match(rel) {
            return true;
        }
        // Also match any descendant inside an ignored directory.
        let mut prefix = String::new();
        let parts: Vec<&str> = rel.split('/').collect();
        let limit = if is_dir {
            parts.len()
        } else {
            parts.len().saturating_sub(1)
        };
        for part in parts.iter().take(limit) {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            if rule.regex.is_match(&prefix) {
                return true;
            }
        }
        return false;
    }

    if rule.regex.is_match(rel) {
        return true;
    }

    // For non-anchored directory patterns without trailing slash (e.g., `build` or `dist/**`),
    // also match when any parent directory segment matches the pattern.
    if !rule.anchored && !rule.has_slash {
        for seg in rel.split('/') {
            if rule.regex.is_match(seg) {
                return true;
            }
        }
    }
    false
}

fn gitignore_glob_to_regex(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() * 2);
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '*' {
            if i + 1 < chars.len() && chars[i + 1] == '*' {
                if i + 2 < chars.len() && chars[i + 2] == '/' {
                    out.push_str("(.*/)?");
                    i += 3;
                    continue;
                }
                out.push_str(".*");
                i += 2;
                continue;
            }
            out.push_str("[^/]*");
            i += 1;
            continue;
        }
        if chars[i] == '?' {
            out.push_str("[^/]");
            i += 1;
            continue;
        }
        let mut buf = [0u8; 4];
        out.push_str(&regex::escape(chars[i].encode_utf8(&mut buf)));
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_root_nested_gitignore_negation_and_champignore() {
        let dir = std::env::temp_dir().join(format!("champ-gitignore-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("packages/app/generated")).unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();

        fs::write(
            dir.join(".gitignore"),
            "# comment\n*.log\n!important.log\nbuild/\n/root_only.txt\n",
        )
        .unwrap();
        fs::write(dir.join(".champignore"), "secrets_dump/**\n*.snap\n").unwrap();
        fs::write(dir.join("packages/app/.gitignore"), "generated/\n*.tmp\n").unwrap();

        let mut ig = WorkspaceIgnore::load(&dir, &[]);
        assert!(ig.is_ignored("debug.log", false));
        assert!(!ig.is_ignored("important.log", false));
        assert!(ig.is_ignored("build", true));
        assert!(ig.is_ignored("build/out.js", false));
        assert!(ig.is_ignored("root_only.txt", false));
        assert!(!ig.is_ignored("src/root_only.txt", false));
        assert!(ig.is_ignored("secrets_dump/a.json", false));
        assert!(ig.is_ignored("src/ui.snap", false));
        assert!(ig.is_ignored("packages/app/generated/schema.ts", false));
        assert!(ig.is_ignored("packages/app/scratch.tmp", false));
        assert!(!ig.is_ignored("src/scratch.tmp", false));
        assert!(!ig.is_ignored("src/main.rs", false));

        let _ = fs::remove_dir_all(&dir);
    }
}
