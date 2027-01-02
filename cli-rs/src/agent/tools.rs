use std::fs;
use std::path::{Component, Path, PathBuf};

use regex::{Regex, RegexBuilder};
use serde_json::{json, Value};
use walkdir::WalkDir;

use super::integrations::{
    confluence_search, jenkins_build_status, jenkins_console_log, jira_add_comment,
    jira_create_issue, jira_search, jira_update_issue, quay_get_security_report_with_tag,
    recall_note, save_note, summarize_trivy_json, web_fetch, web_search,
};
use super::jobs::JobManager;
use super::sandbox::{check_command, SandboxCheck};
use crate::hooks::{run_tool_hooks, HookEvent};

const MAX_READ: usize = 64 * 1024;
const MAX_GREP_MATCHES: usize = 100;
const MAX_FILE_SEARCH: usize = 200;
const MAX_GIT_DIFF: usize = 32 * 1024;

pub fn is_read_only_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "read_files"
            | "repo_inventory"
            | "repo_map"
            | "list_directory"
            | "file_search"
            | "grep_search"
            | "search_docs"
            | "codebase_search"
            | "architecture_overview"
            | "fetch_rules"
            | "load_skill"
            | "jira_search"
            | "confluence_search"
            | "web_search"
            | "web_fetch"
            | "trivy_summarize"
            | "quay_get_security_report"
            | "jenkins_build_status"
            | "jenkins_console_log"
            | "recall_note"
            | "memory_read"
            | "git_status"
            | "git_diff"
            | "git_log"
            | "list_terminal_jobs"
            | "read_terminal_job"
            | "lsp_diagnostics"
            | "wait_for_diagnostics"
            | "lsp_definition"
            | "lsp_references"
            | "lsp_hover"
            | "lsp_document_symbols"
            | "lsp_workspace_symbols"
            | "lsp_completion"
            | "lsp_code_actions"
            // Preview-only: lsp_format and lsp_rename return LSP edits without modifying workspace files.
            | "lsp_format"
            | "lsp_rename"
    )
}

pub fn is_builtin_tool(name: &str) -> bool {
    is_read_only_tool(name)
        || matches!(
            name,
            "write_file"
                | "edit_file"
                | "apply_hunks"
                | "apply_patch"
                | "delete_file"
                | "run_terminal_cmd"
                | "kill_terminal_job"
                | "todo_write"
                | "ask_user"
                | "save_note"
                | "memory_save"
                | "jira_create_issue"
                | "jira_update_issue"
                | "jira_add_comment"
        )
}

pub const DEFAULT_TOOL_OUTPUT_BUDGET_CHARS: usize = 4_000;
pub const MAX_TOOL_OUTPUT_BUDGET_CHARS: usize = 48_000;

fn format_with_line_numbers(text: &str, start_line: usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    text.lines()
        .enumerate()
        .map(|(i, line)| format!("{}: {line}", start_line + i))
        .collect::<Vec<_>>()
        .join("\n")
        + if text.ends_with('\n') { "\n" } else { "" }
}

pub fn tool_output_budget_for_context(context_window: Option<usize>) -> usize {
    let Some(w) = context_window else {
        return DEFAULT_TOOL_OUTPUT_BUDGET_CHARS.max(8_000);
    };
    if w <= 16_000 {
        return DEFAULT_TOOL_OUTPUT_BUDGET_CHARS.max(8_000);
    }
    if w >= 128_000 {
        return MAX_TOOL_OUTPUT_BUDGET_CHARS;
    }
    let floor = DEFAULT_TOOL_OUTPUT_BUDGET_CHARS.max(8_000);
    floor + ((w - 16_000) * (MAX_TOOL_OUTPUT_BUDGET_CHARS - floor)) / (128_000 - 16_000)
}

/// Cap tool output chars by context window and estimated transcript size so late-turn
/// reads still fit without blowing past the model limit.
pub fn tool_output_budget_for_turn(
    context_window: Option<usize>,
    estimated_messages_tokens: usize,
    chars_per_token: f64,
) -> usize {
    let cap = tool_output_budget_for_context(context_window);
    let Some(w) = context_window else {
        return cap;
    };
    let cpt = if chars_per_token.is_finite() && chars_per_token > 0.0 {
        chars_per_token
    } else {
        4.0
    };
    let window_chars = ((w as f64) * cpt).ceil() as usize;
    let used_chars = ((estimated_messages_tokens as f64) * cpt).ceil() as usize;
    let reserve_completion_chars = (w / 4).max(2_048);
    let remaining = window_chars
        .saturating_sub(used_chars)
        .saturating_sub(reserve_completion_chars);
    let floor = DEFAULT_TOOL_OUTPUT_BUDGET_CHARS.max(2_000);
    cap.min(remaining.max(floor))
}

pub fn budget_tool_output_with_spill(
    workspace: Option<&Path>,
    call_id: &str,
    output: &str,
    budget: usize,
) -> String {
    let total_chars = output.chars().count();
    if total_chars <= budget {
        return output.to_string();
    }
    // Preserve every per-file `=== ` header in batch read_files output instead of dropping middle files.
    let rendered = if output.starts_with("=== ") && output.contains("\n=== ") {
        let sections: Vec<&str> = output.split("\n=== ").collect();
        let per_section = (budget.saturating_sub(240) / sections.len().max(1)).max(120);
        let mut kept: Vec<String> = Vec::with_capacity(sections.len());
        for (i, raw) in sections.iter().enumerate() {
            let full = if i == 0 {
                (*raw).to_string()
            } else {
                format!("=== {raw}")
            };
            if full.chars().count() <= per_section {
                kept.push(full);
            } else {
                let slice: String = full.chars().take(per_section).collect();
                kept.push(format!("{slice}\n... [section truncated]"));
            }
        }
        format!(
            "{}\n\n... [output truncated ({total_chars} chars, budget {budget}); all {} sections preserved] ...",
            kept.join("\n"),
            sections.len()
        )
    } else {
        let head_len = (budget * 2) / 3;
        let tail_len = budget.saturating_sub(head_len + 160).min(1_200);
        let head: String = output.chars().take(head_len).collect();
        let tail: String = output
            .chars()
            .skip(total_chars.saturating_sub(tail_len))
            .collect();
        format!(
            "{head}\n\n... [output truncated ({total_chars} chars, budget {budget})] ...\n\n{tail}"
        )
    };
    if let Some(ws) = workspace {
        let safe_id: String = call_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(48)
            .collect();
        let file_name = if safe_id.is_empty() {
            format!("tool-{}.log", crate::security::random_hex(4))
        } else {
            format!("{safe_id}-{}.log", crate::security::random_hex(3))
        };
        let spill_rel = format!(".champ/tool-outputs/{file_name}");
        let spill_abs = ws.join(&spill_rel);
        let spill_body = crate::security::scrub_secrets_unbounded(output);
        if crate::security::write_atomic_secure_bytes_under(ws, &spill_abs, spill_body.as_bytes(), true)
            .is_ok()
        {
            return format!(
                "{rendered}\n[full output saved to {spill_rel} — use read_file with start_line/end_line to inspect]"
            );
        }
    }
    rendered
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: String,
}

pub fn parse_todo_items(args: &Value) -> Result<Vec<TodoItem>, String> {
    let arr = args
        .get("todos")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "missing arg todos array".to_string())?;
    let mut items = Vec::with_capacity(arr.len());
    for (idx, raw) in arr.iter().enumerate() {
        let id = raw
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("todos[{idx}] missing id"))?
            .to_string();
        let content = raw
            .get("content")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("todos[{idx}] missing content"))?
            .to_string();
        let status = raw
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("pending")
            .trim()
            .to_string();
        if !matches!(status.as_str(), "pending" | "in_progress" | "completed") {
            return Err(format!(
                "todos[{idx}] invalid status \"{status}\" (expected pending|in_progress|completed)"
            ));
        }
        items.push(TodoItem {
            id,
            content,
            status,
        });
    }
    Ok(items)
}

pub fn tool_specs(read_only: bool, mcp: Option<&crate::mcp_client::McpHub>) -> Vec<Value> {
    let mut tools = vec![
        tool(
            "read_file",
            "Read a UTF-8 text file under the workspace (supports optional 1-based start_line and end_line).",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "start_line": { "type": "integer", "description": "Optional 1-based start line" },
                    "end_line": { "type": "integer", "description": "Optional 1-based end line" }
                },
                "required": ["path"]
            }),
        ),
        tool(
            "read_files",
            "Read multiple UTF-8 text files in a single bounded batch (up to 25 paths per call). Prefer this over repeated single read_file calls when scanning a repository.",
            json!({
                "type": "object",
                "properties": {
                    "paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "List of relative file paths to read (max 25)"
                    },
                    "max_chars_per_file": {
                        "type": "integer",
                        "description": "Optional per-file character cap (default 8000)"
                    }
                },
                "required": ["paths"]
            }),
        ),
        tool(
            "repo_inventory",
            "Return a compact deterministic inventory of workspace files (counts by extension, top-level structure, and file paths with sizes), excluding build caches and sensitive state artifacts.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional subdirectory path (default '.')" },
                    "max_files": { "type": "integer", "description": "Maximum files to list (default 200, max 500)" },
                    "offset": { "type": "integer", "description": "Optional start offset for paginating large repositories (default 0)" }
                }
            }),
        ),
        tool(
            "repo_map",
            "Return a compact AST-extracted, cross-file reference-ranked symbol/signature map of the workspace or subdirectory tailored to a configurable token/char budget.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional subdirectory path (default '.')" },
                    "max_files": { "type": "integer", "description": "Maximum source files to scan (default 300, max 1000)" },
                    "max_tokens": { "type": "integer", "description": "Optional token budget for the symbol map (1 token ~= 4 chars, overrides max_chars when set)" },
                    "max_chars": { "type": "integer", "description": "Maximum output characters (default 12000, max 32000)" }
                }
            }),
        ),
        tool("list_directory", "List entries in a directory (default '.')", json!({
            "type": "object",
            "properties": { "path": { "type": "string", "description": "Directory path (default '.')" } }
        })),
        tool(
            "file_search",
            "Find files matching a glob pattern (e.g. '**/*.rs' or 'src/*.ts') in the workspace, respecting .gitignore/.champignore and sorted by most recently modified first.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "path": { "type": "string" },
                    "limit": { "type": "integer", "description": "Maximum number of results to return" },
                    "offset": { "type": "integer", "description": "Optional start offset for pagination (default 0)" }
                },
                "required": ["pattern"]
            }),
        ),
        tool(
            "grep_search",
            "Regex search in workspace text files (supports output_mode: content|files_with_matches|count, offset/limit pagination, glob filter, caseSensitive/case_insensitive, contextLines/context_lines).",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "path": { "type": "string" },
                    "glob": { "type": "string" },
                    "output_mode": { "type": "string", "enum": ["content", "files_with_matches", "count"], "description": "Output format: matching lines ('content', default), file paths ('files_with_matches'), or per-file match counts ('count')" },
                    "offset": { "type": "integer", "description": "Skip first N results for pagination (default 0)" },
                    "limit": { "type": "integer", "description": "Maximum number of results to return (default 100, max 500)" },
                    "head_limit": { "type": "integer", "description": "Alias for limit" },
                    "caseSensitive": { "type": "boolean" },
                    "case_insensitive": { "type": "boolean" },
                    "contextLines": { "type": "integer" },
                    "context_lines": { "type": "integer" }
                },
                "required": ["pattern"]
            }),
        ),
        tool("search_docs", "Search markdown/docs for architecture and design keywords", json!({
            "type": "object",
            "properties": { "query": { "type": "string" } },
            "required": ["query"]
        })),
        tool("fetch_rules", "Load repository rules (.champ/rules, AGENTS.md, CLAUDE.md, .cursorrules) matching optional name or query", json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "query": { "type": "string" }
            }
        })),
        tool("todo_write", "Update structured multi-step plan/todo list (id, content, status: pending|in_progress|completed)", json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "content": { "type": "string" },
                            "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] }
                        },
                        "required": ["id", "content", "status"]
                    }
                }
            },
            "required": ["todos"]
        })),
        tool("ask_user", "Ask the interactive user a clarifying question (returns structured fallback in headless mode)", json!({
            "type": "object",
            "properties": {
                "question": { "type": "string" },
                "options": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["question"]
        })),
        tool(
            "codebase_search",
            "Hybrid semantic (persisted index) + keyword search over the workspace",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "topK": { "type": "integer" }
                },
                "required": ["query"]
            }),
        ),
        tool("architecture_overview", "Derive a code-based architecture overview (module layout, build manifests, symbol map, and optional docs/ARCHITECTURE.md)", json!({
            "type": "object",
            "properties": {},
        })),
        tool("load_skill", "Load a specialized skill's full instructions on demand by name (progressive skill discovery).", json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "Skill name from the Available Skills catalog (e.g. 'review', 'test', 'explore')" },
                "input": { "type": "string", "description": "Optional user task or scope to substitute into the skill" }
            },
            "required": ["name"]
        })),
        tool(
            "list_terminal_jobs",
            "List background shell jobs started in this workspace.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "read_terminal_job",
            "Read stdout/stderr log output for a background terminal job by jobId.",
            json!({
                "type": "object",
                "properties": {
                    "jobId": { "type": "string" },
                    "tailLines": { "type": "integer" },
                    "offsetBytes": { "type": "integer" }
                },
                "required": ["jobId"]
            }),
        ),
    ];
    if super::integrations::are_web_tools_enabled() {
        tools.push(tool(
            "web_search",
            "Search the public web for up-to-date information (runs outside shell sandbox; uses Brave API if BRAVE_API_KEY is set, otherwise DuckDuckGo HTML). If snippets omit live values (weather, prices, versions), follow up with web_fetch on a result URL or public API instead of saying you lack internet access.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "count": { "type": "integer" }
                },
                "required": ["query"]
            }),
        ));
        tools.push(tool(
            "web_fetch",
            "Fetch a public http(s) URL outside the shell sandbox (SSRF-guarded, stripped text preview)",
            json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string" },
                    "max_bytes": { "type": "integer" }
                },
                "required": ["url"]
            }),
        ));
    }
    tools.push(tool(
        "trivy_summarize",
        "Summarize a Trivy JSON report in the workspace, grouping fixable CVEs by severity",
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "min_severity": {
                    "type": "string",
                    "enum": ["LOW", "MEDIUM", "HIGH", "CRITICAL"],
                    "description": "Minimum severity filter (default LOW)"
                }
            },
            "required": ["path"]
        }),
    ));
    tools.push(tool(
        "quay_get_security_report",
        "Query Quay's security API for CVE vulnerabilities on a container image. Accepts a full image reference (e.g. 'quay.io/namespace/repo:tag' or 'namespace/repo@sha256:...'), or 'repository' with either 'tag' or 'digest'. Automatically resolves tags to manifest digests.",
        json!({
            "type": "object",
            "properties": {
                "repository": {
                    "type": "string",
                    "description": "Image ref or repo ('quay.io/ns/repo:tag', 'ns/repo@sha256:...', or 'ns/repo')"
                },
                "tag": {
                    "type": "string",
                    "description": "Image tag (optional if included in repository or if digest is provided)"
                },
                "digest": {
                    "type": "string",
                    "description": "Manifest digest e.g. sha256:... (optional if tag is provided)"
                },
                "min_severity": {
                    "type": "string",
                    "enum": ["LOW", "MEDIUM", "HIGH", "CRITICAL"],
                    "description": "Minimum severity filter (default LOW)"
                }
            },
            "required": ["repository"]
        }),
    ));
    tools.push(tool(
        "recall_note",
        "Search saved runbook/org-standard notes in .champ/notes.json",
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" }
            }
        }),
    ));
    tools.push(tool(
        "memory_read",
        "Read persistent cross-session memory entries (omit slug to list available slugs, or provide slug to inspect full Markdown)",
        json!({
            "type": "object",
            "properties": {
                "slug": { "type": "string", "description": "Optional memory slug (^[a-z0-9][a-z0-9_-]{0,63}$); omit to list entries" },
                "scope": { "type": "string", "enum": ["global", "workspace"] }
            }
        }),
    ));
    if super::integrations::is_jenkins_configured() {
        tools.push(tool(
            "jenkins_build_status",
            "Get build status for a Jenkins job (requires JENKINS_URL)",
            json!({
                "type": "object",
                "properties": {
                    "job": { "type": "string" },
                    "build": { "type": "string" }
                },
                "required": ["job"]
            }),
        ));
        tools.push(tool(
            "jenkins_console_log",
            "Read bounded tail of a Jenkins build console log (requires JENKINS_URL)",
            json!({
                "type": "object",
                "properties": {
                    "job": { "type": "string" },
                    "build": { "type": "string" },
                    "tail_lines": { "type": "integer" }
                },
                "required": ["job"]
            }),
        ));
    }
    if super::integrations::is_jira_configured() {
        tools.push(tool(
            "jira_search",
            "Search Jira with JQL (requires JIRA_* env vars)",
            json!({
                "type": "object",
                "properties": {
                    "jql": { "type": "string" },
                    "max_results": { "type": "integer" }
                },
                "required": ["jql"]
            }),
        ));
    }
    if super::integrations::is_confluence_configured() {
        tools.push(tool(
            "confluence_search",
            "Search Confluence with CQL (requires CONFLUENCE_* env)",
            json!({
                "type": "object",
                "properties": {
                    "cql": { "type": "string" },
                    "limit": { "type": "integer" }
                },
                "required": ["cql"]
            }),
        ));
    }
    if !read_only {
        tools.push(tool(
            "save_note",
            "Persist a runbook note or team standard in .champ/notes.json across sessions",
            json!({
                "type": "object",
                "properties": {
                    "key": { "type": "string" },
                    "content": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["key", "content"]
            }),
        ));
        tools.push(tool(
            "memory_save",
            "Save a durable cross-session memory Markdown entry (max 4 KiB, secrets auto-scrubbed; workspace scope requires a trusted workspace)",
            json!({
                "type": "object",
                "properties": {
                    "slug": { "type": "string", "description": "Identifier matching ^[a-z0-9][a-z0-9_-]{0,63}$" },
                    "content": { "type": "string", "description": "Markdown content (max 4 KiB)" },
                    "scope": { "type": "string", "enum": ["workspace", "global"] }
                },
                "required": ["slug", "content"]
            }),
        ));
        if super::integrations::is_jira_configured() {
            tools.push(tool(
                "jira_create_issue",
                "Create a Jira issue (requires JIRA_* env vars)",
                json!({
                    "type": "object",
                    "properties": {
                        "project_key": { "type": "string" },
                        "summary": { "type": "string" },
                        "description": { "type": "string" },
                        "issue_type": { "type": "string" }
                    },
                    "required": ["project_key", "summary"]
                }),
            ));
            tools.push(tool(
                "jira_update_issue",
                "Update summary or description of a Jira issue",
                json!({
                    "type": "object",
                    "properties": {
                        "issue_key": { "type": "string" },
                        "summary": { "type": "string" },
                        "description": { "type": "string" }
                    },
                    "required": ["issue_key"]
                }),
            ));
            tools.push(tool(
                "jira_add_comment",
                "Add a comment to a Jira issue",
                json!({
                    "type": "object",
                    "properties": {
                        "issue_key": { "type": "string" },
                        "body": { "type": "string" }
                    },
                    "required": ["issue_key", "body"]
                }),
            ));
        }
        tools.push(tool(
            "write_file",
            "Create or overwrite a text file in the workspace",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }),
        ));
        tools.push(tool(
            "edit_file",
            "Replace the first occurrence of old_string with new_string in a file (or all with replace_all: true)",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string" },
                    "new_string": { "type": "string" },
                    "replace_all": { "type": "boolean" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        ));
        tools.push(tool(
            "apply_hunks",
            "Apply multiple exact or indentation-flexible search/replace hunks atomically to a file.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "hunks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "old_string": { "type": "string" },
                                "new_string": { "type": "string" }
                            },
                            "required": ["old_string", "new_string"]
                        }
                    }
                },
                "required": ["path", "hunks"]
            }),
        ));
        tools.push(tool(
            "apply_patch",
            "Apply a unified diff patch (single- or multi-file add, update, delete) validated atomically in memory before writing.",
            json!({
                "type": "object",
                "properties": {
                    "patch": { "type": "string", "description": "Standard unified diff (--- a/path, +++ b/path, @@ hunks)" }
                },
                "required": ["patch"]
            }),
        ));
        tools.push(tool(
            "delete_file",
            "Delete a file inside the workspace",
            json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
        ));
        tools.push(tool(
            "run_terminal_cmd",
            "Execute a shell command in the workspace (builds, tests, installed CLI tools, runtime checks). Supports cwd, background: true, pty: true for TTY-aware CLIs, and timeout_secs; destructive patterns and privilege escalation are blocked.",
            json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "cwd": { "type": "string", "description": "Optional workspace-relative working directory" },
                    "background": { "type": "boolean" },
                    "pty": { "type": "boolean", "description": "Allocate a pseudo-terminal (PTY) for TTY-aware CLIs (Unix only; falls back to streaming pipe elsewhere)" },
                    "timeout_secs": { "type": "integer", "description": "Optional timeout in seconds (default 120, max 600)" }
                },
                "required": ["command"]
            }),
        ));
        tools.push(tool(
            "kill_terminal_job",
            "Stop a running background terminal job by jobId.",
            json!({
                "type": "object",
                "properties": { "jobId": { "type": "string" } },
                "required": ["jobId"]
            }),
        ));
    }
    tools.push(tool(
        "git_status",
        "Show git status --short in the workspace",
        json!({
            "type": "object",
            "properties": {},
        }),
    ));
    tools.push(tool(
        "git_diff",
        "Show git diff --stat and path diff in the workspace (read-only)",
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" }
            },
        }),
    ));
    tools.push(tool(
        "git_log",
        "Show recent git commits oneline in the workspace (read-only)",
        json!({
            "type": "object",
            "properties": {
                "n": { "type": "integer" }
            },
        }),
    ));
    if let Some(hub) = mcp {
        tools.extend(hub.tool_specs_for_mode(read_only));
    }
    tools
}

fn tool(name: &str, description: &str, parameters: Value) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": parameters
        }
    })
}

pub fn resolve_in_workspace(workspace: &Path, rel: &str) -> Result<PathBuf, String> {
    if !rel.is_empty() && rel != "." && !Path::new(rel).is_absolute() && !is_safe_rel(rel) {
        return Err("path escapes workspace".into());
    }
    let path = PathBuf::from(rel);
    let joined = if path.is_absolute() {
        path
    } else {
        workspace.join(path)
    };
    let canon = joined
        .canonicalize()
        .map_err(|e| format!("path error: {e}"))?;
    let ws = workspace
        .canonicalize()
        .map_err(|e| format!("workspace error: {e}"))?;
    if !canon.starts_with(&ws) {
        return Err("path escapes workspace".into());
    }
    Ok(canon)
}

pub fn resolve_in_workspace_for_write(workspace: &Path, rel: &str) -> Result<PathBuf, String> {
    if rel.trim().is_empty() {
        return Err("empty path".into());
    }
    let rel_p = Path::new(rel);
    // Reject traversal `..` and Windows drive prefixes for BOTH relative and absolute paths.
    if rel_p
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
    {
        return Err("path escapes workspace".into());
    }
    if !rel_p.is_absolute() && !is_safe_rel(rel) {
        return Err("path escapes workspace".into());
    }
    let ws = workspace
        .canonicalize()
        .map_err(|e| format!("workspace error: {e}"))?;
    let target = if rel_p.is_absolute() {
        PathBuf::from(rel)
    } else {
        ws.join(rel)
    };
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            return Err("refusing to write through symlink".into());
        }
        let canon = target.canonicalize().map_err(|e| e.to_string())?;
        if !canon.starts_with(&ws) {
            return Err("path escapes workspace".into());
        }
        return Ok(canon);
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur: Option<&Path> = Some(target.as_path());
    while let Some(dir) = cur {
        if dir == ws.as_path() || fs::symlink_metadata(dir).is_ok() {
            if let Ok(meta) = fs::symlink_metadata(dir) {
                if meta.file_type().is_symlink() {
                    return Err("refusing to write under symlinked directory".into());
                }
            }
            let mut canon = dir.canonicalize().map_err(|e| e.to_string())?;
            if !canon.starts_with(&ws) {
                return Err("path escapes workspace".into());
            }
            for seg in tail.into_iter().rev() {
                canon.push(seg);
            }
            return Ok(canon);
        }
        let Some(name) = dir.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        cur = dir.parent();
    }
    Err("path escapes workspace".into())
}

fn normalize_owns_pattern(pattern: &str) -> String {
    let mut value = pattern
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    while value.ends_with('/') {
        value.pop();
    }
    value
}

pub fn path_matches_owns(rel_path: &str, owns: &[String]) -> bool {
    let norm_path = normalize_owns_pattern(rel_path);
    owns.iter().any(|pat| {
        let norm_pat = normalize_owns_pattern(pat);
        if norm_pat.is_empty() {
            return false;
        }
        if !norm_pat.contains(['*', '?']) {
            return norm_path == norm_pat || norm_path.starts_with(&format!("{norm_pat}/"));
        }
        glob_to_regex(&norm_pat)
            .map(|re| re.is_match(&norm_path))
            .unwrap_or(false)
    })
}

pub(crate) fn check_allowed_write_path(
    workspace: &Path,
    path: &Path,
    allowed_write_paths: Option<&[String]>,
) -> Result<(), String> {
    let Some(owns) = allowed_write_paths else {
        return Ok(());
    };
    let rel = strip_prefix(workspace, path).replace('\\', "/");
    if owns.is_empty() || !path_matches_owns(&rel, owns) {
        return Err(format!(
            "refusing write to '{rel}' outside agent owns ({})",
            owns.join(", ")
        ));
    }
    Ok(())
}

pub(crate) fn check_protected_write_path(workspace: &Path, path: &Path) -> Result<(), String> {
    let rel = strip_prefix(workspace, path).replace('\\', "/");
    let lower = rel.trim_start_matches("./").to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        ".champ/audit.jsonl"
            | ".champ/config.yaml"
            | ".champ/config.yml"
            | ".champ/policy.json"
            | ".champ/hooks.json"
            | ".champ/plugins.json"
            | ".champ/plugins"
            | ".champ/mcp.json"
            | "champ.json"
            | ".champ/lsp.yaml"
            | ".champ/lsp.yml"
            | ".champ/lsp.json"
            | ".champ/allowlist.json"
            | ".champ/teams"
            | ".champ/skills"
            | ".champ/rules"
            | ".git"
    ) || lower.starts_with(".champ/plugins/")
        || lower.starts_with(".champ/teams/")
        || lower.starts_with(".champ/skills/")
        || lower.starts_with(".champ/rules/")
        || lower.starts_with(".git/")
    {
        return Err(format!("refusing to modify protected security file: {rel}"));
    }
    Ok(())
}

pub(crate) fn read_contained_text(workspace: &Path, rel: &str) -> Result<String, String> {
    let contained = super::contained_fs::ContainedPath::open_read(workspace, rel)?;
    contained.read_to_string()
}

#[allow(clippy::too_many_arguments)]
pub async fn execute(
    workspace: &Path,
    name: &str,
    args: &Value,
    auto_approve: bool,
    headless: bool,
    approve: Option<&mut (dyn FnMut(&super::tool_preview::ApprovalRequest) -> bool + Send)>,
    pending_edits: &mut Vec<crate::review_cmd::PendingEdit>,
    mcp: Option<&crate::mcp_client::McpHub>,
) -> Result<String, String> {
    execute_with_session_rules(
        workspace,
        name,
        args,
        auto_approve,
        headless,
        &[],
        approve,
        pending_edits,
        mcp,
    )
    .await
}

/// Run PreToolUse hooks, evaluate layered tool policy, and prompt for approval when needed.
#[allow(clippy::too_many_arguments)]
pub async fn preflight_hooks_and_policy(
    workspace: &Path,
    session_rules: &[crate::policy_cmd::PolicyRule],
    name: &str,
    args: &Value,
    headless: bool,
    auto_approve: bool,
    requires_approval: bool,
    approve: Option<&mut (dyn FnMut(&super::tool_preview::ApprovalRequest) -> bool + Send)>,
    allowed_write_paths: Option<&[String]>,
) -> Result<(String, Value, Option<String>), String> {
    let pre = run_tool_hooks(HookEvent::PreToolUse, name, args, workspace).await;
    if let Some(reason) = pre.blocked {
        crate::audit_log::record_tool(workspace, name, "HOOK_DENY", "denied", Some(&reason));
        return Err(reason);
    }
    let effective_args = pre.updated_args.unwrap_or_else(|| args.clone());
    let layers = crate::policy_cmd::load_policy_layers_struct(workspace, None)?
        .with_session_rules(session_rules);
    let eval = crate::policy_cmd::evaluate_effective_tool_policy(
        &layers,
        Some(workspace),
        name,
        &effective_args,
        requires_approval,
        headless,
        auto_approve,
    );
    if eval.decision == "DENY" {
        crate::audit_log::record_tool(workspace, name, "DENY", "denied", Some(&eval.reason));
        return Err(eval.reason);
    }
    if eval.decision == "ASK" {
        let preview = super::tool_preview::build_tool_preview_with_owns(
            workspace,
            name,
            &effective_args,
            allowed_write_paths,
        );
        let cacheable = crate::policy_cmd::is_session_cacheable_ask(
            &layers,
            Some(workspace),
            name,
            &effective_args,
            &eval,
        );
        let req =
            super::tool_preview::ApprovalRequest::new(name, &effective_args, &eval.reason, preview)
                .with_session_cache(cacheable);
        let allowed = super::tool_preview::request_tool_approval(headless, approve, &req);
        if !allowed {
            let reason = format!("approval required for {name} ({})", eval.reason);
            crate::audit_log::record_tool(workspace, name, "ASK", "denied", Some(&reason));
            return Err(reason);
        }
    }
    Ok((eval.decision, effective_args, pre.additional_context))
}

/// Record tool audit entry, execute PostToolUse hooks, and attach hook context.
pub async fn finish_hooked_tool(
    workspace: &Path,
    name: &str,
    args: &Value,
    policy_label: &str,
    pre_ctx: Option<String>,
    res: Result<String, String>,
) -> Result<String, String> {
    finish_hooked_tool_with_duration(workspace, name, args, policy_label, pre_ctx, res, None).await
}

/// Record tool audit entry with optional elapsed duration, execute PostToolUse hooks, and attach hook context.
pub async fn finish_hooked_tool_with_duration(
    workspace: &Path,
    name: &str,
    args: &Value,
    policy_label: &str,
    pre_ctx: Option<String>,
    res: Result<String, String>,
    duration_ms: Option<u64>,
) -> Result<String, String> {
    let outcome = if res.is_ok() { "ok" } else { "error" };
    crate::audit_log::record_tool_with_duration(
        workspace,
        name,
        policy_label,
        outcome,
        res.as_ref().err().map(|s| s.as_str()),
        duration_ms,
    );
    let post = crate::hooks::run_tool_hooks_with_outcome(
        HookEvent::PostToolUse,
        name,
        args,
        workspace,
        res.as_ref().ok().map(|s| s.as_str()),
        Some(res.is_ok()),
    )
    .await;
    if let Some(reason) = post.blocked {
        return Err(reason);
    }
    let extra_ctx = [pre_ctx, post.additional_context]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    match res {
        Ok(mut out) => {
            if !extra_ctx.is_empty() {
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&format!("[hook context]\n{extra_ctx}\n"));
            }
            Ok(out)
        }
        Err(e) => Err(e),
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_with_session_rules(
    workspace: &Path,
    name: &str,
    args: &Value,
    auto_approve: bool,
    headless: bool,
    session_rules: &[crate::policy_cmd::PolicyRule],
    approve: Option<&mut (dyn FnMut(&super::tool_preview::ApprovalRequest) -> bool + Send)>,
    pending_edits: &mut Vec<crate::review_cmd::PendingEdit>,
    mcp: Option<&crate::mcp_client::McpHub>,
) -> Result<String, String> {
    execute_with_session_rules_and_writes(
        workspace,
        name,
        args,
        auto_approve,
        headless,
        session_rules,
        approve,
        pending_edits,
        mcp,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_with_session_rules_and_writes(
    workspace: &Path,
    name: &str,
    args: &Value,
    auto_approve: bool,
    headless: bool,
    session_rules: &[crate::policy_cmd::PolicyRule],
    approve: Option<&mut (dyn FnMut(&super::tool_preview::ApprovalRequest) -> bool + Send)>,
    pending_edits: &mut Vec<crate::review_cmd::PendingEdit>,
    mcp: Option<&crate::mcp_client::McpHub>,
    allowed_write_paths: Option<&[String]>,
) -> Result<String, String> {
    let requires = crate::policy_cmd::tool_requires_approval(name);
    let (policy_label, effective_args, pre_ctx) = preflight_hooks_and_policy(
        workspace,
        session_rules,
        name,
        args,
        headless,
        auto_approve,
        requires,
        approve,
        allowed_write_paths,
    )
    .await?;
    let started = std::time::Instant::now();
    let run_result = execute_inner_with_context(
        workspace,
        name,
        &effective_args,
        auto_approve,
        headless,
        session_rules,
        pending_edits,
        mcp,
        allowed_write_paths,
    )
    .await;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    finish_hooked_tool_with_duration(
        workspace,
        name,
        &effective_args,
        &policy_label,
        pre_ctx,
        run_result,
        Some(duration_ms),
    )
    .await
}

pub async fn execute_inner(
    workspace: &Path,
    name: &str,
    args: &Value,
    auto_approve: bool,
    pending_edits: &mut Vec<crate::review_cmd::PendingEdit>,
    mcp: Option<&crate::mcp_client::McpHub>,
) -> Result<String, String> {
    execute_inner_with_context(
        workspace,
        name,
        args,
        auto_approve,
        !auto_approve,
        &[],
        pending_edits,
        mcp,
        None,
    )
    .await
}

/// Wall-clock and entry-count budget bounding directory traversals on large monorepos.
#[derive(Debug, Clone)]
pub struct TraversalBudget {
    deadline: std::time::Instant,
    max_entries: usize,
    visited: usize,
    pub truncated: bool,
}

impl TraversalBudget {
    pub fn new(max_ms: u64, max_entries: usize) -> Self {
        Self {
            deadline: std::time::Instant::now() + std::time::Duration::from_millis(max_ms),
            max_entries: max_entries.max(1),
            visited: 0,
            truncated: false,
        }
    }

    /// Strict sub-second budget for automatic startup `repo_map` generation.
    pub fn startup_repo_map() -> Self {
        let ms = std::env::var("CHAMP_REPO_MAP_BUDGET_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|n| n.clamp(50, 5_000))
            .unwrap_or(450);
        let max_entries = std::env::var("CHAMP_REPO_MAP_MAX_ENTRIES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(100, 100_000))
            .unwrap_or(4_000);
        Self::new(ms, max_entries)
    }

    /// Bounded budget for interactive/tool fallback walks (`file_search`, `grep_search`, `repo_inventory`).
    pub fn default_walk() -> Self {
        let ms = std::env::var("CHAMP_WALK_BUDGET_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|n| n.clamp(100, 30_000))
            .unwrap_or(3_000);
        let max_entries = std::env::var("CHAMP_WALK_MAX_ENTRIES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(500, 500_000))
            .unwrap_or(50_000);
        Self::new(ms, max_entries)
    }

    /// Record one visited entry and return `false` when the budget is exhausted.
    #[inline]
    pub fn step(&mut self) -> bool {
        self.visited += 1;
        if self.visited > self.max_entries {
            self.truncated = true;
            return false;
        }
        // Check wall-clock every 64 entries to avoid syscall overhead in tight loops.
        if (self.visited & 63) == 0 && std::time::Instant::now() >= self.deadline {
            self.truncated = true;
            return false;
        }
        true
    }
}

pub fn build_repo_map(
    workspace: &Path,
    sub: &str,
    max_files: usize,
    max_chars: usize,
    session_rules: &[crate::policy_cmd::PolicyRule],
    headless: bool,
    auto_approve: bool,
) -> Result<String, String> {
    build_repo_map_with_budget(
        workspace,
        sub,
        max_files,
        max_chars,
        session_rules,
        headless,
        auto_approve,
        TraversalBudget::default_walk(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_repo_map_with_budget(
    workspace: &Path,
    sub: &str,
    max_files: usize,
    max_chars: usize,
    session_rules: &[crate::policy_cmd::PolicyRule],
    headless: bool,
    auto_approve: bool,
    mut budget: TraversalBudget,
) -> Result<String, String> {
    let root = resolve_in_workspace(workspace, sub)?;
    let layers = load_search_policy_layers(workspace, session_rules)?;
    let mut ws_ignore = crate::gitignore::WorkspaceIgnore::load(workspace, &[]);
    let mut entries: Vec<crate::ast_symbols::FileSymbolEntry> = Vec::new();
    let mut scanned_files = 0usize;

    let mut iter = WalkDir::new(&root).sort_by_file_name().into_iter();
    while let Some(entry_res) = iter.next() {
        if !budget.step() || scanned_files >= max_files {
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        let path = entry.path();
        if entry.file_type().is_dir() {
            if path != root.as_path() {
                let rel_d = strip_prefix(workspace, path).replace('\\', "/");
                if should_skip_dir(path, &root)
                    || ws_ignore.is_ignored(&rel_d, true)
                    || !entry_readable_under_policy(
                        &layers,
                        workspace,
                        path,
                        true,
                        headless,
                        auto_approve,
                    )
                {
                    iter.skip_current_dir();
                    continue;
                }
                ws_ignore.ensure_dir_loaded(path, &rel_d);
            }
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        if !crate::index_cmd::is_indexable_text_file(path) {
            continue;
        }
        let rel = path
            .strip_prefix(workspace)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.display().to_string());
        if ws_ignore.is_ignored(&rel, false) {
            continue;
        }
        if !entry_readable_under_policy(&layers, workspace, path, false, headless, auto_approve) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() == 0 || meta.len() > 256 * 1024 {
            continue;
        }
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        scanned_files += 1;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let symbols = crate::ast_symbols::extract_ast_symbols(&ext, &content);
        if !symbols.is_empty() {
            let referenced_idents = crate::ast_symbols::extract_referenced_identifiers(&ext, &content);
            entries.push(crate::ast_symbols::FileSymbolEntry {
                rel_path: rel,
                symbols,
                referenced_idents,
            });
        }
    }

    let mut out =
        crate::ast_symbols::rank_and_format_repo_map(sub, scanned_files, entries, max_chars);
    if budget.truncated {
        out.push_str(
            "\n... [directory traversal capped by monorepo budget; pass a narrower `path` for deeper symbol maps]\n",
        );
    }
    Ok(out)
}

fn build_architecture_overview(
    workspace: &Path,
    session_rules: &[crate::policy_cmd::PolicyRule],
    headless: bool,
    auto_approve: bool,
) -> Result<String, String> {
    let layers = load_search_policy_layers(workspace, session_rules)?;
    let mut dir_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut manifests: Vec<String> = Vec::new();
    let mut total_files = 0usize;

    for entry in WalkDir::new(workspace)
        .max_depth(3)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            !should_skip_dir(e.path(), workspace)
                && (!e.file_type().is_dir()
                    || e.path() == workspace
                    || entry_readable_under_policy(
                        &layers,
                        workspace,
                        e.path(),
                        true,
                        headless,
                        auto_approve,
                    ))
        })
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        if !entry_readable_under_policy(
            &layers,
            workspace,
            entry.path(),
            false,
            headless,
            auto_approve,
        ) {
            continue;
        }
        let Ok(rel_path) = entry.path().strip_prefix(workspace) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        total_files += 1;
        let top = rel.split('/').next().unwrap_or(".").to_string();
        if rel.contains('/') {
            *dir_counts.entry(top).or_insert(0) += 1;
        }
        if let Some(name) = entry.file_name().to_str() {
            let lower = name.to_ascii_lowercase();
            let is_manifest = matches!(
                lower.as_str(),
                "cargo.toml"
                    | "package.json"
                    | "pyproject.toml"
                    | "go.mod"
                    | "makefile"
                    | "dockerfile"
                    | "containerfile"
                    | "jenkinsfile"
                    | "pom.xml"
                    | "build.gradle"
            ) || lower.ends_with(".tf");
            if is_manifest && manifests.len() < 30 {
                manifests.push(rel);
            }
        }
    }

    let mut out = format!(
        "Code-derived architecture overview ({total_files} readable file(s) scanned up to depth 3):\n"
    );
    if !dir_counts.is_empty() {
        out.push_str("\nTop-level modules/directories:\n");
        for (dir, count) in dir_counts {
            out.push_str(&format!("  {dir}/ ({count} file(s))\n"));
        }
    }
    if !manifests.is_empty() {
        out.push_str("\nDetected build/infra manifests:\n");
        for m in manifests {
            out.push_str(&format!("  {m}\n"));
        }
    }
    if let Ok(symbol_map) = build_repo_map(
        workspace,
        ".",
        150,
        4_000,
        session_rules,
        headless,
        auto_approve,
    ) {
        out.push('\n');
        out.push_str(&symbol_map);
    }
    if let Ok(doc) = read_contained_text(workspace, "docs/ARCHITECTURE.md") {
        let preview: String = doc.chars().take(4_000).collect();
        out.push_str("\n--- Supplementary docs/ARCHITECTURE.md ---\n");
        out.push_str(&preview);
        if doc.chars().count() > 4_000 {
            out.push_str("\n... [docs/ARCHITECTURE.md truncated at 4000 chars]");
        }
        out.push('\n');
    }
    if let Some(blurb) = crate::index_cmd::index_metadata_blurb(workspace) {
        out.push('\n');
        out.push_str(&blurb);
        out.push('\n');
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrepOutputMode {
    Content,
    FilesWithMatches,
    Count,
}

impl GrepOutputMode {
    fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("content") => Ok(Self::Content),
            Some("files_with_matches") | Some("files") => Ok(Self::FilesWithMatches),
            Some("count") => Ok(Self::Count),
            Some(other) => Err(format!(
                "invalid grep_search output_mode '{other}' (expected content|files_with_matches|count)"
            )),
        }
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn try_ripgrep_search(
    workspace: &Path,
    root: &Path,
    pattern: &str,
    case_insensitive: bool,
    context_lines: usize,
    glob: Option<&str>,
    layers: &crate::policy_cmd::PolicyLayers,
    headless: bool,
    auto_approve: bool,
) -> Option<String> {
    crate::runtime::block_on(try_ripgrep_search_with_options(
        workspace,
        root,
        pattern,
        case_insensitive,
        context_lines,
        glob,
        GrepOutputMode::Content,
        0,
        MAX_GREP_MATCHES,
        layers,
        headless,
        auto_approve,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn try_ripgrep_search_with_options(
    workspace: &Path,
    root: &Path,
    pattern: &str,
    case_insensitive: bool,
    context_lines: usize,
    glob: Option<&str>,
    output_mode: GrepOutputMode,
    offset: usize,
    limit: usize,
    layers: &crate::policy_cmd::PolicyLayers,
    headless: bool,
    auto_approve: bool,
) -> Option<String> {
    use tokio::io::AsyncBufReadExt;

    let mut ws_ignore = crate::gitignore::WorkspaceIgnore::load(workspace, &[]);
    let mut cmd = tokio::process::Command::new("rg");
    cmd.arg("--color=never");
    match output_mode {
        GrepOutputMode::Content => {
            cmd.arg("--no-heading")
                .arg("--line-number")
                .arg("--max-count")
                .arg("50");
            if context_lines > 0 {
                cmd.arg("-C").arg(context_lines.to_string());
            }
        }
        GrepOutputMode::FilesWithMatches => {
            cmd.arg("--files-with-matches");
        }
        GrepOutputMode::Count => {
            cmd.arg("--count");
        }
    }
    if case_insensitive {
        cmd.arg("-i");
    }
    if let Some(g) = glob.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("--glob").arg(g);
    }
    cmd.arg("--")
        .arg(pattern)
        .arg(root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let mut reader = tokio::io::BufReader::new(stdout);
    let mut raw_line = Vec::new();
    let mut kept = Vec::new();
    let mut seen = 0usize;
    let mut truncated = false;
    loop {
        raw_line.clear();
        let n = match reader.read_until(b'\n', &mut raw_line).await {
            Ok(n) => n,
            Err(_) => break,
        };
        if n == 0 {
            break;
        }
        if raw_line.last() == Some(&b'\n') {
            raw_line.pop();
        }
        if raw_line.last() == Some(&b'\r') {
            raw_line.pop();
        }
        let Ok(line) = String::from_utf8(raw_line.clone()) else {
            continue;
        };
        if output_mode == GrepOutputMode::Content && line == "--" {
            if seen >= offset {
                kept.push(line);
            }
            continue;
        }
        let (raw_path, rest_opt) = match output_mode {
            GrepOutputMode::FilesWithMatches => (line.as_str(), None),
            GrepOutputMode::Content | GrepOutputMode::Count => {
                let Some((p, r)) = line.split_once(':') else {
                    continue;
                };
                (p, Some(r))
            }
        };
        let p = Path::new(raw_path);
        if is_binary_name(p)
            || p.file_name()
                .and_then(|s| s.to_str())
                .is_some_and(is_ignored_artifact_file_name)
        {
            continue;
        }
        let rel_p = strip_prefix(workspace, p).replace('\\', "/");
        if ws_ignore.is_ignored(&rel_p, false) {
            continue;
        }
        if !entry_readable_under_policy(layers, workspace, p, false, headless, auto_approve) {
            continue;
        }
        if seen < offset {
            seen += 1;
            continue;
        }
        seen += 1;
        let formatted = match rest_opt {
            Some(rest) => format!("{rel_p}:{rest}"),
            None => rel_p,
        };
        kept.push(formatted);
        if kept.len() >= limit {
            kept.push("… (truncated)".into());
            truncated = true;
            let _ = child.kill().await;
            break;
        }
    }
    let status = child.wait().await.ok();
    // Exit code 0 = matches found, 1 = no matches, anything else = fallback to WalkDir.
    // If killed early after hitting limit, return the truncated results.
    if !truncated && !matches!(status.and_then(|s| s.code()), Some(0 | 1)) {
        return None;
    }
    if kept.is_empty() {
        Some("no matches\n".into())
    } else {
        Some(kept.join("\n") + "\n")
    }
}

fn file_mtime_ns(path: &Path) -> u128 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
async fn try_ripgrep_file_search(
    workspace: &Path,
    root: &Path,
    pattern: &str,
    offset: usize,
    limit: usize,
    layers: &crate::policy_cmd::PolicyLayers,
    headless: bool,
    auto_approve: bool,
) -> Option<String> {
    use tokio::io::AsyncBufReadExt;

    let mut ws_ignore = crate::gitignore::WorkspaceIgnore::load(workspace, &[]);
    let mut child = tokio::process::Command::new("rg")
        .arg("--files")
        .arg("--null")
        .arg("--glob")
        .arg(pattern)
        .arg("--")
        .arg(root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let mut reader = tokio::io::BufReader::new(stdout);
    let mut buf = Vec::new();
    let mut matches: Vec<(u128, String)> = Vec::new();
    let collect_cap = (offset.saturating_add(limit).saturating_mul(4)).clamp(limit, 4_000);
    let mut budget = TraversalBudget::default_walk();
    while reader.read_until(0, &mut buf).await.ok()? > 0 {
        if !budget.step() {
            let _ = child.kill().await;
            break;
        }
        if buf.last() == Some(&0) {
            buf.pop();
        }
        let raw = String::from_utf8_lossy(&buf).into_owned();
        buf.clear();
        let p = Path::new(&raw);
        let rel_p = strip_prefix(workspace, p).replace('\\', "/");
        if ws_ignore.is_ignored(&rel_p, false) {
            continue;
        }
        if !entry_readable_under_policy(layers, workspace, p, false, headless, auto_approve) {
            continue;
        }
        matches.push((file_mtime_ns(p), rel_p));
        if matches.len() >= collect_cap {
            let _ = child.kill().await;
            break;
        }
    }
    let status = child.wait().await.ok()?;
    // If killed early at cap/budget, we already have bounded results.
    if !budget.truncated && matches.len() < collect_cap && !matches!(status.code(), Some(0 | 1)) {
        return None;
    }
    if matches.is_empty() {
        return Some("no matching files\n".into());
    }
    // Sort by descending mtime (most recently modified first), tie-breaking alphabetically.
    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let total = matches.len();
    let start = offset.min(total);
    let end = (start + limit).min(total);
    let mut out: Vec<String> = matches[start..end].iter().map(|(_, p)| p.clone()).collect();
    if end < total || budget.truncated {
        out.push("… (truncated)".into());
    }
    if out.is_empty() {
        Some("no matching files\n".into())
    } else {
        Some(out.join("\n") + "\n")
    }
}

fn load_search_policy_layers(
    workspace: &Path,
    session_rules: &[crate::policy_cmd::PolicyRule],
) -> Result<crate::policy_cmd::PolicyLayers, String> {
    Ok(
        crate::policy_cmd::load_policy_layers_struct(workspace, None)?
            .with_session_rules(session_rules),
    )
}

fn entry_readable_under_policy(
    layers: &crate::policy_cmd::PolicyLayers,
    workspace: &Path,
    entry_path: &Path,
    is_dir: bool,
    headless: bool,
    auto_approve: bool,
) -> bool {
    let rel_raw = strip_prefix(workspace, entry_path).replace('\\', "/");
    let rel = rel_raw.trim_start_matches("./");
    if rel.is_empty() || rel == "." {
        return true;
    }
    if resolve_in_workspace(workspace, rel).is_err() {
        return false;
    }
    if !crate::policy_cmd::is_path_readable_under_policy(
        layers,
        workspace,
        rel,
        headless,
        auto_approve,
    ) {
        return false;
    }
    if is_dir
        && !crate::policy_cmd::is_path_readable_under_policy(
            layers,
            workspace,
            &format!("{rel}/"),
            headless,
            auto_approve,
        )
    {
        return false;
    }
    true
}

pub type OutputChunkCallback = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default, Clone)]
pub(super) struct ToolExecRuntimeOptions<'a> {
    pub cancel: Option<crate::cancel::CancelHandle>,
    pub job_owner_id: Option<&'a str>,
    pub on_output_chunk: Option<OutputChunkCallback>,
}

struct ToolExecContext<'a> {
    workspace: &'a Path,
    auto_approve: bool,
    headless: bool,
    session_rules: &'a [crate::policy_cmd::PolicyRule],
    pending_edits: &'a mut Vec<crate::review_cmd::PendingEdit>,
    mcp: Option<&'a crate::mcp_client::McpHub>,
    allowed_write_paths: Option<&'a [String]>,
    cancel: Option<crate::cancel::CancelHandle>,
    job_owner_id: Option<&'a str>,
    on_output_chunk: Option<OutputChunkCallback>,
}

/// Validate and resolve a workspace-relative working directory for `run_terminal_cmd`.
/// Rejects absolute paths, parent-directory escapes, symlinks along any walked
/// component, and non-directory targets.
pub fn resolve_in_workspace_dir(workspace: &Path, rel: &str) -> Result<PathBuf, String> {
    let trimmed = rel.trim();
    let ws_canon = workspace
        .canonicalize()
        .map_err(|e| format!("workspace error: {e}"))?;
    if trimmed.is_empty() || trimmed == "." {
        return Ok(ws_canon);
    }
    if Path::new(trimmed).is_absolute() || !is_safe_rel(trimmed) {
        return Err(format!("cwd escapes workspace: {trimmed}"));
    }
    let mut walk = ws_canon.clone();
    for comp in Path::new(trimmed).components() {
        let std::path::Component::Normal(part) = comp else {
            return Err(format!("invalid cwd component: {trimmed}"));
        };
        walk.push(part);
        let meta = fs::symlink_metadata(&walk)
            .map_err(|e| format!("cwd not found ({trimmed}): {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("refusing symlink in cwd: {trimmed}"));
        }
    }
    let canon = walk
        .canonicalize()
        .map_err(|e| format!("invalid cwd ({trimmed}): {e}"))?;
    if !canon.starts_with(&ws_canon) {
        return Err(format!("cwd escapes workspace: {trimmed}"));
    }
    if !canon.is_dir() {
        return Err(format!("cwd is not a directory: {trimmed}"));
    }
    Ok(canon)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_inner_with_context(
    workspace: &Path,
    name: &str,
    args: &Value,
    auto_approve: bool,
    headless: bool,
    session_rules: &[crate::policy_cmd::PolicyRule],
    pending_edits: &mut Vec<crate::review_cmd::PendingEdit>,
    mcp: Option<&crate::mcp_client::McpHub>,
    allowed_write_paths: Option<&[String]>,
) -> Result<String, String> {
    execute_inner_with_options(
        workspace,
        name,
        args,
        auto_approve,
        headless,
        session_rules,
        pending_edits,
        mcp,
        allowed_write_paths,
        ToolExecRuntimeOptions::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_inner_with_options(
    workspace: &Path,
    name: &str,
    args: &Value,
    auto_approve: bool,
    headless: bool,
    session_rules: &[crate::policy_cmd::PolicyRule],
    pending_edits: &mut Vec<crate::review_cmd::PendingEdit>,
    mcp: Option<&crate::mcp_client::McpHub>,
    allowed_write_paths: Option<&[String]>,
    runtime_opts: ToolExecRuntimeOptions<'_>,
) -> Result<String, String> {
    let mut ctx = ToolExecContext {
        workspace,
        auto_approve,
        headless,
        session_rules,
        pending_edits,
        mcp,
        allowed_write_paths,
        cancel: runtime_opts.cancel,
        job_owner_id: runtime_opts.job_owner_id,
        on_output_chunk: runtime_opts.on_output_chunk,
    };
    dispatch_tool(&mut ctx, name, args).await
}

async fn dispatch_tool(
    ctx: &mut ToolExecContext<'_>,
    name: &str,
    args: &Value,
) -> Result<String, String> {
    if name.starts_with("mcp_") {
        let hub = ctx
            .mcp
            .ok_or_else(|| "MCP tools are not configured".to_string())?;
        return hub.call_tool(name, args).await.map_err(String::from);
    }
    if let Some(output) = exec_fs_read_tool(ctx, name, args)? {
        return Ok(output);
    }
    if let Some(output) = exec_fs_write_tool(ctx, name, args)? {
        return Ok(output);
    }
    if let Some(output) = exec_search_tool(ctx, name, args).await? {
        return Ok(output);
    }
    if let Some(output) = exec_integration_tool(ctx, name, args).await? {
        return Ok(output);
    }
    if let Some(output) = exec_runtime_tool(ctx, name, args).await? {
        return Ok(output);
    }
    Err(format!("unknown tool: {name}"))
}

fn exec_fs_read_tool(
    ctx: &ToolExecContext<'_>,
    name: &str,
    args: &Value,
) -> Result<Option<String>, String> {
    let result: Result<String, String> = match name {
        "read_file" => exec_read_file(ctx, args),
        "read_files" => exec_read_files(ctx, args),
        "repo_inventory" => exec_repo_inventory(ctx, args),
        "list_directory" => {
            let rel = arg_str(args, "path").unwrap_or_else(|_| ".".into());
            let path = resolve_in_workspace(ctx.workspace, &rel)?;
            let layers = load_search_policy_layers(ctx.workspace, ctx.session_rules)?;
            let mut names = Vec::new();
            for entry in fs::read_dir(&path).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let is_dir = entry.file_type().is_ok_and(|t| t.is_dir())
                    || (entry.file_type().is_ok_and(|t| t.is_symlink()) && entry.path().is_dir());
                if !entry_readable_under_policy(
                    &layers,
                    ctx.workspace,
                    &entry.path(),
                    is_dir,
                    ctx.headless,
                    ctx.auto_approve,
                ) {
                    continue;
                }
                let suffix = if is_dir { "/" } else { "" };
                names.push(format!("{}{}", entry.file_name().to_string_lossy(), suffix));
            }
            names.sort();
            Ok(names.join("\n") + "\n")
        }
        "repo_map" => {
            let sub = arg_str(args, "path").unwrap_or_else(|_| ".".into());
            let max_files = args
                .get("max_files")
                .and_then(|v| v.as_u64())
                .map(|n| (n as usize).clamp(1, 1_000))
                .unwrap_or(300);
            let max_chars = args
                .get("max_tokens")
                .and_then(|v| v.as_u64())
                .map(|t| (t.saturating_mul(4) as usize).clamp(1_000, 32_000))
                .unwrap_or_else(|| {
                    args.get("max_chars")
                        .and_then(|v| v.as_u64())
                        .map(|n| (n as usize).clamp(1_000, 32_000))
                        .unwrap_or(12_000)
                });
            build_repo_map(
                ctx.workspace,
                &sub,
                max_files,
                max_chars,
                ctx.session_rules,
                ctx.headless,
                ctx.auto_approve,
            )
        }
        "architecture_overview" => build_architecture_overview(
            ctx.workspace,
            ctx.session_rules,
            ctx.headless,
            ctx.auto_approve,
        ),
        "fetch_rules" => exec_fetch_rules(ctx, args),
        _ => return Ok(None),
    };
    result.map(Some)
}

fn exec_read_file(ctx: &ToolExecContext<'_>, args: &Value) -> Result<String, String> {
    use std::io::Read;

    let rel = arg_str(args, "path")?;
    let contained = super::contained_fs::ContainedPath::open_read(ctx.workspace, &rel)?;
    let start_line = args
        .get("start_line")
        .or_else(|| args.get("startLine"))
        .and_then(|v| v.as_u64())
        .map(|n| n.max(1) as usize);
    let end_line = args
        .get("end_line")
        .or_else(|| args.get("endLine"))
        .and_then(|v| v.as_u64())
        .map(|n| n.max(1) as usize);
    if start_line.is_some() || end_line.is_some() {
        let s = start_line.unwrap_or(1);
        let e = end_line.unwrap_or(usize::MAX);
        if e < s {
            return Err("end_line must be >= start_line".into());
        }
        let file = contained.open_read_file()?;
        let mut reader = std::io::BufReader::with_capacity(8192, file);
        let mut out = Vec::new();
        let mut out_bytes = 0usize;
        let mut line_no = 0usize;
        let mut checked_bytes = 0usize;
        let mut line_buf = Vec::new();
        loop {
            line_buf.clear();
            let read_n =
                read_line_bounded(&mut reader, &mut line_buf, MAX_READ + 1, line_no + 1 >= s)
                    .map_err(|err| err.to_string())?;
            if read_n == 0 {
                break;
            }
            if checked_bytes < 512 {
                let check_len = (512 - checked_bytes).min(line_buf.len());
                if line_buf[..check_len].contains(&0) {
                    return Err("binary file cannot be read as UTF-8 text".into());
                }
                checked_bytes += check_len;
            }
            line_no += 1;
            if line_no > e {
                break;
            }
            if line_no >= s {
                while matches!(line_buf.last(), Some(b'\n' | b'\r')) {
                    line_buf.pop();
                }
                let capped_len = line_buf.len().min(MAX_READ);
                let line_text = String::from_utf8_lossy(&line_buf[..capped_len]);
                let formatted = format!("{line_no}: {line_text}");
                out_bytes += formatted.len() + 1;
                out.push(formatted);
                if out_bytes >= MAX_READ {
                    break;
                }
            }
        }
        if out.is_empty() && s > line_no {
            return Ok(format!("(start_line {s} exceeds file length {line_no})\n"));
        }
        let joined = out.join("\n") + "\n";
        return Ok(if joined.len() > MAX_READ {
            truncate_utf8(&joined, MAX_READ)
        } else {
            joined
        });
    }

    let file = contained.open_read_file()?;
    let mut buf = Vec::with_capacity(8192);
    file.take((MAX_READ + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.iter().take(512).any(|&b| b == 0) {
        return Err("binary file cannot be read as UTF-8 text".into());
    }
    if buf.len() > MAX_READ {
        let mut end = MAX_READ;
        while end > 0 && (buf[end] & 0b1100_0000) == 0b1000_0000 {
            end -= 1;
        }
        if end == 0 {
            end = MAX_READ;
        }
        let numbered = format_with_line_numbers(&String::from_utf8_lossy(&buf[..end]), 1);
        return Ok(format!(
            "(truncated {} bytes)\n{}",
            MAX_READ,
            if numbered.len() > MAX_READ {
                truncate_utf8(&numbered, MAX_READ)
            } else {
                numbered
            }
        ));
    }
    let numbered = format_with_line_numbers(&String::from_utf8_lossy(&buf), 1);
    Ok(if numbered.len() > MAX_READ {
        truncate_utf8(&numbered, MAX_READ)
    } else {
        numbered
    })
}

enum ReadFileAttempt {
    Data(Vec<u8>),
    OpenError,
    ReadError(String),
    Binary,
}

fn read_single_file_raw(workspace: &Path, rel: &str, per_file_cap: usize) -> ReadFileAttempt {
    use std::io::Read;

    let Ok(contained) = super::contained_fs::ContainedPath::open_read(workspace, rel) else {
        return ReadFileAttempt::OpenError;
    };
    let Ok(file) = contained.open_read_file() else {
        return ReadFileAttempt::OpenError;
    };
    let mut buf = Vec::with_capacity(per_file_cap.min(8192));
    if let Err(e) = file.take((per_file_cap + 1) as u64).read_to_end(&mut buf) {
        return ReadFileAttempt::ReadError(e.to_string());
    }
    if buf.iter().take(512).any(|&b| b == 0) {
        return ReadFileAttempt::Binary;
    }
    ReadFileAttempt::Data(buf)
}

enum PreparedReadSlot<'a> {
    InvalidPath,
    ResolveError(&'a str, String),
    PolicyDenied(&'a str),
    Ready(&'a str, Option<ReadFileAttempt>),
}

fn exec_read_files(ctx: &ToolExecContext<'_>, args: &Value) -> Result<String, String> {
    let paths_arr = args
        .get("paths")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "missing arg paths array".to_string())?;
    if paths_arr.is_empty() {
        return Err("paths array must not be empty".into());
    }
    const MAX_BATCH_FILES: usize = 25;
    const MAX_CONCURRENT_READS: usize = 8;
    let per_file_cap = args
        .get("max_chars_per_file")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(500, 32_000))
        .unwrap_or(8_000);
    let layers = load_search_policy_layers(ctx.workspace, ctx.session_rules)?;
    let batch_len = paths_arr.len().min(MAX_BATCH_FILES);
    let mut slots: Vec<PreparedReadSlot<'_>> = Vec::with_capacity(batch_len);
    let mut readable: Vec<(usize, &str)> = Vec::new();

    for (idx, item) in paths_arr.iter().take(batch_len).enumerate() {
        let Some(rel) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            slots.push(PreparedReadSlot::InvalidPath);
            continue;
        };
        let resolved = match resolve_in_workspace(ctx.workspace, rel) {
            Ok(p) => p,
            Err(e) => {
                slots.push(PreparedReadSlot::ResolveError(rel, e));
                continue;
            }
        };
        if !entry_readable_under_policy(
            &layers,
            ctx.workspace,
            &resolved,
            false,
            ctx.headless,
            ctx.auto_approve,
        ) {
            slots.push(PreparedReadSlot::PolicyDenied(rel));
            continue;
        }
        readable.push((idx, rel));
        slots.push(PreparedReadSlot::Ready(rel, None));
    }

    if readable.len() == 1 {
        let (slot_idx, rel) = readable[0];
        let attempt = read_single_file_raw(ctx.workspace, rel, per_file_cap);
        if let PreparedReadSlot::Ready(_, ref mut slot) = slots[slot_idx] {
            *slot = Some(attempt);
        }
    } else {
        for chunk in readable.chunks(MAX_CONCURRENT_READS) {
            let chunk_results: Vec<(usize, ReadFileAttempt)> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|&(slot_idx, rel)| {
                        let ws = ctx.workspace;
                        scope.spawn(move || (slot_idx, read_single_file_raw(ws, rel, per_file_cap)))
                    })
                    .collect();
                let mut chunk_results = Vec::with_capacity(handles.len());
                for h in handles {
                    match h.join() {
                        Ok(v) => chunk_results.push(v),
                        Err(_) => {
                            chunk_results.clear();
                            chunk_results.push((
                                usize::MAX,
                                ReadFileAttempt::ReadError(
                                    "read_files worker thread panicked".into(),
                                ),
                            ));
                            break;
                        }
                    }
                }
                chunk_results
            });
            for (slot_idx, attempt) in chunk_results {
                if let PreparedReadSlot::Ready(_, ref mut slot) = slots[slot_idx] {
                    *slot = Some(attempt);
                }
            }
        }
    }

    let mut sections: Vec<String> = Vec::with_capacity(batch_len);
    let mut total_bytes = 0usize;
    let mut omitted_files = paths_arr.len().saturating_sub(MAX_BATCH_FILES);

    for (idx, slot) in slots.into_iter().enumerate() {
        match slot {
            PreparedReadSlot::InvalidPath => {
                sections.push(format!("=== paths[{idx}] ===\n[error: invalid path]"));
            }
            PreparedReadSlot::ResolveError(rel, e) => {
                if total_bytes >= MAX_READ {
                    omitted_files = paths_arr.len() - idx;
                    break;
                }
                sections.push(format!("=== {rel} ===\n[error: {e}]"));
            }
            PreparedReadSlot::PolicyDenied(rel) => {
                if total_bytes >= MAX_READ {
                    omitted_files = paths_arr.len() - idx;
                    break;
                }
                sections.push(format!("=== {rel} ===\n[error: denied by policy]"));
            }
            PreparedReadSlot::Ready(rel, attempt) => {
                if total_bytes >= MAX_READ {
                    omitted_files = paths_arr.len() - idx;
                    break;
                }
                let remaining = MAX_READ.saturating_sub(total_bytes);
                let read_cap = remaining.min(per_file_cap);
                let mut buf = match attempt {
                    Some(ReadFileAttempt::Data(buf)) => buf,
                    Some(ReadFileAttempt::OpenError) | None => {
                        sections.push(format!("=== {rel} ===\n[error: unable to open file]"));
                        continue;
                    }
                    Some(ReadFileAttempt::ReadError(e)) => {
                        sections.push(format!("=== {rel} ===\n[error: {e}]"));
                        continue;
                    }
                    Some(ReadFileAttempt::Binary) => {
                        sections.push(format!(
                            "=== {rel} ===\n[skipped: binary file cannot be read as UTF-8 text]"
                        ));
                        continue;
                    }
                };
                let truncated = buf.len() > read_cap;
                if truncated {
                    let mut end = read_cap;
                    while end > 0 && (buf[end] & 0b1100_0000) == 0b1000_0000 {
                        end -= 1;
                    }
                    if end == 0 {
                        end = read_cap;
                    }
                    buf.truncate(end);
                }
                let body = format_with_line_numbers(&String::from_utf8_lossy(&buf), 1);
                let section = if truncated {
                    format!("=== {rel} (truncated to {read_cap} bytes) ===\n{body}")
                } else {
                    format!("=== {rel} ===\n{body}")
                };
                total_bytes += section.len();
                sections.push(section);
            }
        }
    }
    if omitted_files > 0 {
        sections.push(format!(
            "... [{omitted_files} additional file(s) omitted due to batch/size cap; call read_files again for the remaining paths]"
        ));
    }
    Ok(sections.join("\n\n") + "\n")
}

fn exec_repo_inventory(ctx: &ToolExecContext<'_>, args: &Value) -> Result<String, String> {
    let sub = arg_str(args, "path").unwrap_or_else(|_| ".".into());
    let max_files = args
        .get("max_files")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, 500))
        .unwrap_or(200);
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(0);
    let root = resolve_in_workspace(ctx.workspace, &sub)?;
    let layers = load_search_policy_layers(ctx.workspace, ctx.session_rules)?;
    let mut ws_ignore = crate::gitignore::WorkspaceIgnore::load(ctx.workspace, &[]);
    let mut budget = TraversalBudget::default_walk();
    let mut ext_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut files: Vec<(String, u64)> = Vec::new();
    let mut total_files = 0usize;

    let mut iter = WalkDir::new(&root).into_iter();
    while let Some(entry_res) = iter.next() {
        if !budget.step() {
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        if entry.file_type().is_dir() {
            if entry.path() != root.as_path() {
                let rel_d = strip_prefix(ctx.workspace, entry.path()).replace('\\', "/");
                if should_skip_dir(entry.path(), &root)
                    || ws_ignore.is_ignored(&rel_d, true)
                    || !entry_readable_under_policy(
                        &layers,
                        ctx.workspace,
                        entry.path(),
                        true,
                        ctx.headless,
                        ctx.auto_approve,
                    )
                {
                    iter.skip_current_dir();
                    continue;
                }
                ws_ignore.ensure_dir_loaded(entry.path(), &rel_d);
            }
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let fname = entry
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if is_ignored_artifact_file_name(fname) {
            continue;
        }
        let rel_p = strip_prefix(ctx.workspace, entry.path()).replace('\\', "/");
        if ws_ignore.is_ignored(&rel_p, false) {
            continue;
        }
        if !entry_readable_under_policy(
            &layers,
            ctx.workspace,
            entry.path(),
            false,
            ctx.headless,
            ctx.auto_approve,
        ) {
            continue;
        }
        total_files += 1;
        let ext = entry
            .path()
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| format!(".{}", s.to_ascii_lowercase()))
            .unwrap_or_else(|| "(no-ext)".into());
        *ext_counts.entry(ext).or_insert(0) += 1;
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        files.push((rel_p, size));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut ext_vec: Vec<(String, usize)> = ext_counts.into_iter().collect();
    ext_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let ext_summary = ext_vec
        .iter()
        .take(12)
        .map(|(ext, count)| format!("{ext}: {count}"))
        .collect::<Vec<_>>()
        .join(", ");

    let mut out = String::new();
    out.push_str(&format!("Total files: {total_files}\n"));
    if !ext_summary.is_empty() {
        out.push_str(&format!("By extension: {ext_summary}\n"));
    }
    out.push_str("Files:\n");
    let page_start = offset.min(files.len());
    let page_end = (page_start + max_files).min(files.len());
    for (rel_p, size) in &files[page_start..page_end] {
        out.push_str(&format!("  {rel_p} ({size}B)\n"));
    }
    if page_end < files.len() {
        out.push_str(&format!(
            "  ... ({} more files omitted; pass offset={page_end}, path, or higher max_files)\n",
            files.len() - page_end
        ));
    }
    Ok(out)
}

fn exec_fetch_rules(ctx: &ToolExecContext<'_>, args: &Value) -> Result<String, String> {
    let name_filter = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_ascii_lowercase());
    let query_filter = args
        .get("query")
        .and_then(|v| v.as_str())
        .map(|s| s.to_ascii_lowercase());
    let mut candidates: Vec<(String, PathBuf)> = vec![
        ("AGENTS.md".into(), ctx.workspace.join("AGENTS.md")),
        ("CLAUDE.md".into(), ctx.workspace.join("CLAUDE.md")),
        (".cursorrules".into(), ctx.workspace.join(".cursorrules")),
    ];
    let rules_dir = ctx.workspace.join(".champ").join("rules");
    if let Ok(entries) = fs::read_dir(&rules_dir) {
        let mut rule_paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
            .collect();
        rule_paths.sort();
        for p in rule_paths {
            let label = format!(
                ".champ/rules/{}",
                p.file_name().and_then(|s| s.to_str()).unwrap_or("rule.md")
            );
            candidates.push((label, p));
        }
    }
    let mut sections = Vec::new();
    for (label, path) in candidates {
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            continue;
        }
        let Ok(canon) = resolve_in_workspace(ctx.workspace, &path.to_string_lossy()) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&canon) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        if let Some(ref nf) = name_filter {
            if !label.to_ascii_lowercase().contains(nf) {
                continue;
            }
        }
        if let Some(ref qf) = query_filter {
            if !label.to_ascii_lowercase().contains(qf) && !text.to_ascii_lowercase().contains(qf) {
                continue;
            }
        }
        let capped: String = text.trim().chars().take(4_000).collect();
        sections.push(format!("=== {label} ===\n{capped}"));
    }
    Ok(if sections.is_empty() {
        "no matching rules found\n".into()
    } else {
        sections.join("\n\n") + "\n"
    })
}

fn exec_fs_write_tool(
    ctx: &mut ToolExecContext<'_>,
    name: &str,
    args: &Value,
) -> Result<Option<String>, String> {
    let result: Result<String, String> = match name {
        "write_file" => {
            let rel = arg_str(args, "path")?;
            let content = arg_str(args, "content")?;
            let path = resolve_in_workspace_for_write(ctx.workspace, &rel)?;
            check_protected_write_path(ctx.workspace, &path)?;
            check_allowed_write_path(ctx.workspace, &path, ctx.allowed_write_paths)?;
            let contained = super::contained_fs::ContainedPath::open_write(ctx.workspace, &rel)?;
            let old_content = match contained.read_existing_to_string() {
                Ok(text) => text,
                Err(error) if error.contains("No such file or directory") => String::new(),
                Err(error) => return Err(error),
            };
            contained.write_bytes(content.as_bytes())?;
            let rel_stored = strip_prefix(ctx.workspace, &path);
            ctx.pending_edits.push(crate::review_cmd::PendingEdit {
                path: rel_stored.clone(),
                old_content,
                new_content: content,
            });
            Ok(format!("wrote {}\n", rel_stored))
        }
        "edit_file" => {
            let rel = arg_str(args, "path")?;
            let old = arg_str(args, "old_string")?;
            if old.is_empty() {
                return Err("old_string cannot be empty".into());
            }
            let new = arg_str(args, "new_string")?;
            let replace_all = args
                .get("replace_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let path = resolve_in_workspace_for_write(ctx.workspace, &rel)?;
            check_protected_write_path(ctx.workspace, &path)?;
            check_allowed_write_path(ctx.workspace, &path, ctx.allowed_write_paths)?;
            let contained = super::contained_fs::ContainedPath::open_write(ctx.workspace, &rel)?;
            let text = contained.read_existing_to_string()?;
            let (updated, match_tier) =
                super::tool_preview::plan_edit(&text, &old, &new, replace_all)?;
            contained.write_bytes(updated.as_bytes())?;
            let rel_stored = strip_prefix(ctx.workspace, &path);
            ctx.pending_edits.push(crate::review_cmd::PendingEdit {
                path: rel_stored.clone(),
                old_content: text,
                new_content: updated,
            });
            if match_tier == "exact" {
                Ok(format!("edited {}\n", rel_stored))
            } else {
                Ok(format!(
                    "edited {} (matched via {match_tier})\n",
                    rel_stored
                ))
            }
        }
        "apply_patch" => {
            let patch_text = arg_str(args, "patch")?;
            let parsed = super::tool_preview::parse_unified_patch(&patch_text)?;
            // Phase 1: Validate all paths and compute all new contents in memory before touching disk.
            enum PlannedWrite {
                Write {
                    rel: String,
                    rel_stored: String,
                    old_content: String,
                    new_content: String,
                },
                Delete {
                    rel: String,
                    rel_stored: String,
                    old_content: String,
                },
            }
            let mut plan = Vec::with_capacity(parsed.len());
            for fp in parsed {
                let path = resolve_in_workspace_for_write(ctx.workspace, &fp.path)?;
                check_protected_write_path(ctx.workspace, &path)?;
                check_allowed_write_path(ctx.workspace, &path, ctx.allowed_write_paths)?;
                let rel_stored = strip_prefix(ctx.workspace, &path);
                match fp.op {
                    super::tool_preview::PatchOp::Add(content) => {
                        let contained = super::contained_fs::ContainedPath::open_write(
                            ctx.workspace,
                            &fp.path,
                        )?;
                        let old_content = match contained.read_existing_to_string() {
                            Ok(t) => t,
                            Err(e) if e.contains("No such file or directory") => String::new(),
                            Err(e) => return Err(e),
                        };
                        plan.push(PlannedWrite::Write {
                            rel: fp.path,
                            rel_stored,
                            old_content,
                            new_content: content,
                        });
                    }
                    super::tool_preview::PatchOp::Update(hunks) => {
                        let contained = super::contained_fs::ContainedPath::open_write(
                            ctx.workspace,
                            &fp.path,
                        )?;
                        let orig = contained.read_existing_to_string()?;
                        let updated = super::tool_preview::apply_unified_hunks(&orig, &hunks)
                            .map_err(|e| format!("{}: {e}", fp.path))?;
                        plan.push(PlannedWrite::Write {
                            rel: fp.path,
                            rel_stored,
                            old_content: orig,
                            new_content: updated,
                        });
                    }
                    super::tool_preview::PatchOp::Delete => {
                        let contained = super::contained_fs::ContainedPath::open_unlink(
                            ctx.workspace,
                            &fp.path,
                        )?;
                        let old_content = contained.read_existing_to_string().unwrap_or_default();
                        plan.push(PlannedWrite::Delete {
                            rel: fp.path,
                            rel_stored,
                            old_content,
                        });
                    }
                }
            }
            // Phase 2: Commit validated changes atomically per file.
            let mut summary = Vec::with_capacity(plan.len());
            for item in plan {
                match item {
                    PlannedWrite::Write {
                        rel,
                        rel_stored,
                        old_content,
                        new_content,
                    } => {
                        let contained =
                            super::contained_fs::ContainedPath::open_write(ctx.workspace, &rel)?;
                        contained.write_bytes(new_content.as_bytes())?;
                        ctx.pending_edits.push(crate::review_cmd::PendingEdit {
                            path: rel_stored.clone(),
                            old_content,
                            new_content,
                        });
                        summary.push(format!("patched {rel_stored}"));
                    }
                    PlannedWrite::Delete {
                        rel,
                        rel_stored,
                        old_content,
                    } => {
                        let contained =
                            super::contained_fs::ContainedPath::open_unlink(ctx.workspace, &rel)?;
                        contained.unlink_file()?;
                        ctx.pending_edits.push(crate::review_cmd::PendingEdit {
                            path: rel_stored.clone(),
                            old_content,
                            new_content: String::new(),
                        });
                        summary.push(format!("deleted {rel_stored}"));
                    }
                }
            }
            Ok(format!(
                "applied patch ({} file(s)):\n{}\n",
                summary.len(),
                summary.join("\n")
            ))
        }
        "apply_hunks" => {
            let rel = arg_str(args, "path")?;
            let hunks = args
                .get("hunks")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "missing arg hunks".to_string())?;
            if hunks.is_empty() {
                return Err("hunks array cannot be empty".into());
            }
            let path = resolve_in_workspace_for_write(ctx.workspace, &rel)?;
            check_protected_write_path(ctx.workspace, &path)?;
            check_allowed_write_path(ctx.workspace, &path, ctx.allowed_write_paths)?;
            let contained = super::contained_fs::ContainedPath::open_write(ctx.workspace, &rel)?;
            let orig = contained.read_existing_to_string()?;
            let updated = super::tool_preview::plan_hunks(&orig, hunks)?;
            contained.write_bytes(updated.as_bytes())?;
            let rel_stored = strip_prefix(ctx.workspace, &path);
            let old_lines = orig.lines().count();
            let new_lines = updated.lines().count();
            let added = new_lines.saturating_sub(old_lines).max(1);
            let removed = old_lines.saturating_sub(new_lines);
            ctx.pending_edits.push(crate::review_cmd::PendingEdit {
                path: rel_stored.clone(),
                old_content: orig,
                new_content: updated,
            });
            Ok(format!(
                "applied {} hunk(s) to {}\n[fileEditDiff: path={} -{} +{} lines]\n",
                hunks.len(),
                rel_stored,
                rel_stored,
                removed,
                added
            ))
        }
        "delete_file" => {
            let rel = arg_str(args, "path")?;
            let path = resolve_in_workspace_for_write(ctx.workspace, &rel)?;
            check_protected_write_path(ctx.workspace, &path)?;
            check_allowed_write_path(ctx.workspace, &path, ctx.allowed_write_paths)?;
            let contained = super::contained_fs::ContainedPath::open_unlink(ctx.workspace, &rel)?;
            let old_content = contained.read_existing_to_string().unwrap_or_default();
            contained.unlink_file()?;
            let rel_stored = strip_prefix(ctx.workspace, &path);
            ctx.pending_edits.push(crate::review_cmd::PendingEdit {
                path: rel_stored.clone(),
                old_content,
                new_content: String::new(),
            });
            Ok(format!("deleted {}\n", rel_stored))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}

async fn exec_search_tool(
    ctx: &ToolExecContext<'_>,
    name: &str,
    args: &Value,
) -> Result<Option<String>, String> {
    let result: Result<String, String> = match name {
        "file_search" => exec_file_search(ctx, args).await,
        "grep_search" => exec_grep_search(ctx, args).await,
        "codebase_search" => {
            let query = arg_str(args, "query")?;
            let top_k = args.get("topK").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            let layers = load_search_policy_layers(ctx.workspace, ctx.session_rules)?;
            crate::index_search::codebase_search_filtered(
                ctx.workspace,
                &query,
                top_k,
                false,
                |rel| {
                    let Ok(resolved) = resolve_in_workspace(ctx.workspace, rel) else {
                        return false;
                    };
                    entry_readable_under_policy(
                        &layers,
                        ctx.workspace,
                        &resolved,
                        false,
                        ctx.headless,
                        ctx.auto_approve,
                    )
                },
            )
            .await
        }
        "search_docs" => {
            let query = arg_str(args, "query")?.to_lowercase();
            let mut hits = Vec::new();
            for rel in ["docs", ".champ/rules", ".champ/skills", "ARCHITECTURE.md"] {
                let Ok(root) = resolve_in_workspace(ctx.workspace, rel) else {
                    continue;
                };
                if root.is_file() {
                    let parent = root.parent().unwrap_or(ctx.workspace).to_path_buf();
                    let name = root
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    grep_name_under(&parent, &name, &query, ctx.workspace, &mut hits)?;
                } else {
                    grep_tree(&root, &query, ctx.workspace, &mut hits)?;
                }
            }
            Ok(if hits.is_empty() {
                "no doc matches\n".into()
            } else {
                hits.join("\n") + "\n"
            })
        }
        _ => return Ok(None),
    };
    result.map(Some)
}

async fn exec_file_search(ctx: &ToolExecContext<'_>, args: &Value) -> Result<String, String> {
    let pattern = arg_str(args, "pattern")?;
    let sub = arg_str(args, "path").unwrap_or_else(|_| ".".into());
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, MAX_FILE_SEARCH))
        .unwrap_or(MAX_FILE_SEARCH);
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(0);
    let root = resolve_in_workspace(ctx.workspace, &sub)?;
    let layers = load_search_policy_layers(ctx.workspace, ctx.session_rules)?;
    // Fast path: stream file list from ripgrep (`rg --files --null`) when available.
    if let Some(rg_out) = try_ripgrep_file_search(
        ctx.workspace,
        &root,
        &pattern,
        offset,
        limit,
        &layers,
        ctx.headless,
        ctx.auto_approve,
    )
    .await
    {
        return Ok(rg_out);
    }
    let glob_re = glob_to_regex(&pattern)?;
    let mut ws_ignore = crate::gitignore::WorkspaceIgnore::load(ctx.workspace, &[]);
    let mut budget = TraversalBudget::default_walk();
    let collect_cap = (offset.saturating_add(limit).saturating_mul(4)).clamp(limit, 4_000);
    let mut matches: Vec<(u128, String)> = Vec::new();
    let mut iter = WalkDir::new(&root).into_iter();
    while let Some(entry_res) = iter.next() {
        if !budget.step() {
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        if entry.file_type().is_dir() {
            if entry.path() != root.as_path() {
                let rel_d = strip_prefix(ctx.workspace, entry.path()).replace('\\', "/");
                if should_skip_dir(entry.path(), &root)
                    || ws_ignore.is_ignored(&rel_d, true)
                    || !entry_readable_under_policy(
                        &layers,
                        ctx.workspace,
                        entry.path(),
                        true,
                        ctx.headless,
                        ctx.auto_approve,
                    )
                {
                    iter.skip_current_dir();
                    continue;
                }
                ws_ignore.ensure_dir_loaded(entry.path(), &rel_d);
            }
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let rel_p = strip_prefix(ctx.workspace, entry.path()).replace('\\', "/");
        if ws_ignore.is_ignored(&rel_p, false) {
            continue;
        }
        if !entry_readable_under_policy(
            &layers,
            ctx.workspace,
            entry.path(),
            false,
            ctx.headless,
            ctx.auto_approve,
        ) {
            continue;
        }
        let fname = entry
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if is_ignored_artifact_file_name(fname) {
            continue;
        }
        if glob_re.is_match(&rel_p) || glob_re.is_match(fname) {
            matches.push((file_mtime_ns(entry.path()), rel_p));
            if matches.len() >= collect_cap {
                budget.truncated = true;
                break;
            }
        }
    }
    if matches.is_empty() {
        return Ok("no files matched\n".into());
    }
    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let total = matches.len();
    let start = offset.min(total);
    let end = (start + limit).min(total);
    let mut out: Vec<String> = matches[start..end].iter().map(|(_, p)| p.clone()).collect();
    if end < total || budget.truncated {
        out.push("… (truncated)".into());
    }
    Ok(if out.is_empty() {
        "no files matched\n".into()
    } else {
        out.join("\n") + "\n"
    })
}

async fn exec_grep_search(ctx: &ToolExecContext<'_>, args: &Value) -> Result<String, String> {
    let pattern = arg_str(args, "pattern")?;
    let sub = arg_str(args, "path").unwrap_or_else(|_| ".".into());
    let root = resolve_in_workspace(ctx.workspace, &sub)?;
    let layers = load_search_policy_layers(ctx.workspace, ctx.session_rules)?;
    let output_mode = GrepOutputMode::parse(args.get("output_mode").and_then(|v| v.as_str()))?;
    let offset = args
        .get("offset")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(0);
    let limit = args
        .get("limit")
        .or_else(|| args.get("head_limit"))
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, 500))
        .unwrap_or(MAX_GREP_MATCHES);
    let case_insensitive = args
        .get("case_insensitive")
        .and_then(|v| v.as_bool())
        .or_else(|| {
            args.get("caseSensitive")
                .and_then(|v| v.as_bool())
                .map(|cs| !cs)
        })
        .unwrap_or(false);
    let context_lines = args
        .get("context_lines")
        .or_else(|| args.get("contextLines"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .min(5) as usize;
    let glob_re = args
        .get("glob")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(glob_to_regex)
        .transpose()?;
    let re = RegexBuilder::new(&pattern)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|e| format!("bad regex: {e}"))?;
    // Fast path: use ripgrep (`rg`) when available, filtering every match through path policy + ignore.
    if let Some(rg_out) = try_ripgrep_search_with_options(
        ctx.workspace,
        &root,
        &pattern,
        case_insensitive,
        context_lines,
        args.get("glob").and_then(|v| v.as_str()),
        output_mode,
        offset,
        limit,
        &layers,
        ctx.headless,
        ctx.auto_approve,
    )
    .await
    {
        return Ok(rg_out);
    }
    let mut ws_ignore = crate::gitignore::WorkspaceIgnore::load(ctx.workspace, &[]);
    let mut budget = TraversalBudget::default_walk();
    let mut out = Vec::new();
    let mut seen = 0usize;
    let mut truncated = false;
    let mut iter = WalkDir::new(&root).into_iter();
    while let Some(entry_res) = iter.next() {
        if !budget.step() {
            truncated = true;
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        if entry.file_type().is_dir() {
            if entry.path() != root.as_path() {
                let rel_d = strip_prefix(ctx.workspace, entry.path()).replace('\\', "/");
                if should_skip_dir(entry.path(), &root)
                    || ws_ignore.is_ignored(&rel_d, true)
                    || !entry_readable_under_policy(
                        &layers,
                        ctx.workspace,
                        entry.path(),
                        true,
                        ctx.headless,
                        ctx.auto_approve,
                    )
                {
                    iter.skip_current_dir();
                    continue;
                }
                ws_ignore.ensure_dir_loaded(entry.path(), &rel_d);
            }
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        if is_binary_name(p)
            || p.file_name()
                .and_then(|s| s.to_str())
                .is_some_and(is_ignored_artifact_file_name)
        {
            continue;
        }
        let rel_p = strip_prefix(ctx.workspace, p).replace('\\', "/");
        if ws_ignore.is_ignored(&rel_p, false) {
            continue;
        }
        if !entry_readable_under_policy(
            &layers,
            ctx.workspace,
            p,
            false,
            ctx.headless,
            ctx.auto_approve,
        ) {
            continue;
        }
        if let Some(ref gre) = glob_re {
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !gre.is_match(&rel_p) && !gre.is_match(fname) {
                continue;
            }
        }
        let Ok(text) = fs::read_to_string(p) else {
            continue;
        };
        match output_mode {
            GrepOutputMode::FilesWithMatches => {
                if text.lines().any(|line| re.is_match(line)) {
                    if seen >= offset {
                        out.push(rel_p);
                        if out.len() >= limit {
                            truncated = true;
                            break;
                        }
                    }
                    seen += 1;
                }
            }
            GrepOutputMode::Count => {
                let count = text.lines().filter(|line| re.is_match(line)).count();
                if count > 0 {
                    if seen >= offset {
                        out.push(format!("{rel_p}:{count}"));
                        if out.len() >= limit {
                            truncated = true;
                            break;
                        }
                    }
                    seen += 1;
                }
            }
            GrepOutputMode::Content => {
                let lines: Vec<&str> = text.lines().collect();
                if context_lines == 0 {
                    for (i, line) in lines.iter().enumerate() {
                        if re.is_match(line) {
                            if seen >= offset {
                                out.push(format!("{rel_p}:{}:{}", i + 1, line));
                                if out.len() >= limit {
                                    truncated = true;
                                    break;
                                }
                            }
                            seen += 1;
                        }
                    }
                    if truncated {
                        break;
                    }
                } else {
                    let mut matched_indices = Vec::new();
                    for (i, line) in lines.iter().enumerate() {
                        if re.is_match(line) {
                            matched_indices.push(i);
                        }
                    }
                    if !matched_indices.is_empty() {
                        let matched_set: std::collections::HashSet<usize> =
                            matched_indices.iter().copied().collect();
                        let mut windows: Vec<(usize, usize)> = Vec::new();
                        for &i in &matched_indices {
                            let lo = i.saturating_sub(context_lines);
                            let hi = (i + context_lines).min(lines.len().saturating_sub(1));
                            if let Some(last) = windows.last_mut() {
                                if lo <= last.1 + 1 {
                                    last.1 = last.1.max(hi);
                                    continue;
                                }
                            }
                            windows.push((lo, hi));
                        }
                        for (w_idx, (lo, hi)) in windows.into_iter().enumerate() {
                            if w_idx > 0 && seen >= offset {
                                out.push("--".into());
                            }
                            for (idx, line_text) in lines.iter().enumerate().take(hi + 1).skip(lo) {
                                let sep = if matched_set.contains(&idx) { ':' } else { '-' };
                                if seen >= offset {
                                    out.push(format!("{rel_p}{sep}{}{sep}{line_text}", idx + 1));
                                    if out.len() >= limit {
                                        truncated = true;
                                        break;
                                    }
                                }
                                seen += 1;
                            }
                            if truncated {
                                break;
                            }
                        }
                        if truncated {
                            break;
                        }
                    }
                }
            }
        }
    }
    if truncated {
        out.push("… (truncated)".into());
    }
    Ok(if out.is_empty() {
        "no matches\n".into()
    } else {
        out.join("\n") + "\n"
    })
}

async fn exec_integration_tool(
    ctx: &ToolExecContext<'_>,
    name: &str,
    args: &Value,
) -> Result<Option<String>, String> {
    let result: Result<String, String> = match name {
        "jira_search" => {
            let jql = arg_str(args, "jql")?;
            let max = args
                .get("max_results")
                .and_then(|v| v.as_u64())
                .unwrap_or(10) as u32;
            jira_search(&jql, max).await
        }
        "confluence_search" => {
            let cql = arg_str(args, "cql")?;
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as u32;
            confluence_search(&cql, limit).await
        }
        "web_search" => {
            let query = arg_str(args, "query")?;
            let count = args.get("count").and_then(|v| v.as_u64()).unwrap_or(5) as u32;
            web_search(&query, count).await
        }
        "web_fetch" => {
            let url = arg_str(args, "url")?;
            let max_bytes = args
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(16_384) as usize;
            web_fetch(&url, max_bytes).await
        }
        "trivy_summarize" => {
            let rel = arg_str(args, "path")?;
            let min_sev = args
                .get("min_severity")
                .and_then(|v| v.as_str())
                .unwrap_or("LOW");
            let contained = super::contained_fs::ContainedPath::open_read(ctx.workspace, &rel)?;
            let raw = contained.read_to_string()?;
            summarize_trivy_json(&raw, min_sev)
        }
        "quay_get_security_report" => {
            let repo = arg_str(args, "repository")?;
            let digest = args.get("digest").and_then(|v| v.as_str());
            let tag = args.get("tag").and_then(|v| v.as_str());
            let min_sev = args
                .get("min_severity")
                .and_then(|v| v.as_str())
                .unwrap_or("LOW");
            quay_get_security_report_with_tag(&repo, digest, tag, min_sev).await
        }
        "jenkins_build_status" => {
            let job = arg_str(args, "job")?;
            let build = args
                .get("build")
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                })
                .unwrap_or_default();
            jenkins_build_status(&job, &build).await
        }
        "jenkins_console_log" => {
            let job = arg_str(args, "job")?;
            let build = args
                .get("build")
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .or_else(|| v.as_u64().map(|n| n.to_string()))
                })
                .unwrap_or_default();
            let tail = args
                .get("tail_lines")
                .and_then(|v| v.as_u64())
                .unwrap_or(100) as usize;
            jenkins_console_log(&job, &build, tail).await
        }
        "jira_create_issue" => {
            let project_key = arg_str(args, "project_key")?;
            let summary = arg_str(args, "summary")?;
            let description = args
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let issue_type = args
                .get("issue_type")
                .and_then(|v| v.as_str())
                .unwrap_or("Task");
            jira_create_issue(&project_key, &summary, description, issue_type).await
        }
        "jira_update_issue" => {
            let issue_key = arg_str(args, "issue_key")?;
            let summary = args.get("summary").and_then(|v| v.as_str());
            let description = args.get("description").and_then(|v| v.as_str());
            jira_update_issue(&issue_key, summary, description).await
        }
        "jira_add_comment" => {
            let issue_key = arg_str(args, "issue_key")?;
            let body = arg_str(args, "body")?;
            jira_add_comment(&issue_key, &body).await
        }
        _ => return Ok(None),
    };
    result.map(Some)
}

async fn exec_runtime_tool(
    ctx: &ToolExecContext<'_>,
    name: &str,
    args: &Value,
) -> Result<Option<String>, String> {
    let result: Result<String, String> = match name {
        "save_note" => {
            let key = arg_str(args, "key")?;
            let content = arg_str(args, "content")?;
            let tags: Vec<String> = args
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            save_note(ctx.workspace, &key, &content, &tags)
        }
        "recall_note" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            recall_note(ctx.workspace, query)
        }
        "memory_read" => {
            let scope = match args.get("scope").and_then(|v| v.as_str()) {
                Some("global") => Some(crate::memory_bank::MemoryScope::Global),
                Some("workspace") => Some(crate::memory_bank::MemoryScope::Workspace),
                Some(other) => {
                    return Ok(Some(format!(
                        "Error: invalid memory scope \"{other}\" (expected \"global\" or \"workspace\")"
                    )))
                }
                None => None,
            };
            let slug = args
                .get("slug")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match slug {
                Some(s) => match crate::memory_bank::read_entry(ctx.workspace, s, scope) {
                    Ok(Some(entry)) => Ok(format!(
                        "[{} memory: {}]\n{}",
                        entry.scope.as_str(),
                        entry.slug,
                        entry.content
                    )),
                    Ok(None) => Ok(format!("Memory entry \"{s}\" not found.")),
                    Err(e) => Err(e),
                },
                None => match crate::memory_bank::list_entries(ctx.workspace, scope) {
                    Ok(list) if list.is_empty() => Ok("No memory entries found.".to_string()),
                    Ok(list) => Ok(list
                        .into_iter()
                        .map(|e| {
                            format!(
                                "- [{}] {} ({}B): {}",
                                e.scope.as_str(),
                                e.slug,
                                e.bytes,
                                e.preview
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")),
                    Err(e) => Err(e),
                },
            }
        }
        "memory_save" => {
            let slug = arg_str(args, "slug")?;
            let content = arg_str(args, "content")?;
            let scope = match args.get("scope").and_then(|v| v.as_str()) {
                Some("global") => crate::memory_bank::MemoryScope::Global,
                Some("workspace") => crate::memory_bank::MemoryScope::Workspace,
                Some(other) => {
                    return Err(format!(
                        "invalid memory scope \"{other}\" (expected \"global\" or \"workspace\")"
                    ))
                }
                None => {
                    if crate::security::is_workspace_trusted(ctx.workspace) {
                        crate::memory_bank::MemoryScope::Workspace
                    } else {
                        crate::memory_bank::MemoryScope::Global
                    }
                }
            };
            crate::memory_bank::save_entry(ctx.workspace, &slug, &content, scope).map(|entry| {
                format!(
                    "Saved memory \"{}\" ({} scope, {} bytes).",
                    entry.slug,
                    entry.scope.as_str(),
                    entry.content.len()
                )
            })
        }
        "todo_write" => {
            let items = parse_todo_items(args)?;
            let done = items.iter().filter(|i| i.status == "completed").count();
            let active = items.iter().filter(|i| i.status == "in_progress").count();
            let summary_lines: Vec<String> = items
                .iter()
                .map(|i| format!("- [{}] {}: {}", i.status, i.id, i.content))
                .collect();
            Ok(format!(
                "Updated {} plan item(s) ({done} completed, {active} in progress):\n{}\n",
                items.len(),
                summary_lines.join("\n")
            ))
        }
        "ask_user" => {
            let question = arg_str(args, "question")?;
            let options = args
                .get("options")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            Ok(format!(
                "[ask_user: ctx.headless fallback] Interactive prompt unavailable for \"{question}\"{}. Proceed using repository conventions and state assumptions clearly.\n",
                if options.is_empty() {
                    String::new()
                } else {
                    format!(" (options: {options})")
                }
            ))
        }
        "git_status" => run_git_args(ctx.workspace, &["status", "--short"]).await,
        "git_diff" => {
            let rel = arg_str(args, "path").unwrap_or_else(|_| ".".into());
            let path = resolve_in_workspace(ctx.workspace, &rel)?;
            let rel_path = strip_prefix(ctx.workspace, &path);
            let target_arg = if rel_path.is_empty() {
                "."
            } else {
                rel_path.as_str()
            };
            let stat = run_git_args(ctx.workspace, &["diff", "--stat"]).await?;
            let diff = run_git_args(ctx.workspace, &["diff", "--", target_arg]).await?;
            let mut combined =
                format!("=== diff --stat ===\n{stat}=== diff {rel_path} ===\n{diff}");
            if combined.len() > MAX_GIT_DIFF {
                combined = truncate_utf8(&combined, MAX_GIT_DIFF);
            }
            Ok(combined)
        }
        "git_log" => {
            let n = args
                .get("n")
                .and_then(|v| v.as_u64())
                .unwrap_or(20)
                .min(500);
            let n_str = n.to_string();
            run_git_args(ctx.workspace, &["log", "--oneline", "-n", &n_str]).await
        }
        "run_terminal_cmd" => {
            let _ = ctx.auto_approve;
            let command = arg_str(args, "command")?;
            let SandboxCheck { allowed, reason } = check_command(&command);
            if !allowed {
                return Err(reason.unwrap_or_else(|| "blocked".into()));
            }
            let resolved_cwd = match args.get("cwd").and_then(|v| v.as_str()) {
                Some(raw) if !raw.trim().is_empty() => {
                    Some(resolve_in_workspace_dir(ctx.workspace, raw)?)
                }
                _ => None,
            };
            let background = args
                .get("background")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if background {
                let snap = JobManager::global()
                    .start_owned_in_dir(
                        ctx.workspace,
                        resolved_cwd.as_deref(),
                        ctx.job_owner_id,
                        &command,
                    )
                    .await?;
                return Ok(Some(format!(
                    "Started background job {} (pid={:?}): {}\nUse read_terminal_job or kill_terminal_job with jobId=\"{}\".\n",
                    snap.id, snap.pid, snap.command, snap.id
                )));
            }
            let use_pty = args.get("pty").and_then(|v| v.as_bool()).unwrap_or(false);
            let timeout = args
                .get("timeout_secs")
                .and_then(|v| v.as_u64())
                .map(|s| std::time::Duration::from_secs(s.clamp(1, 600)))
                .unwrap_or_else(shell_timeout_duration);
            if use_pty {
                let cb_ref = ctx.on_output_chunk.clone();
                let res = super::pty::run_pty_command(
                    ctx.workspace,
                    resolved_cwd.as_deref(),
                    &command,
                    timeout,
                    ctx.cancel.as_ref(),
                    move |chunk| {
                        if let Some(ref cb) = cb_ref {
                            cb(chunk);
                        }
                    },
                )
                .await?;
                if res.cancelled {
                    let mut text = res.output;
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str("command cancelled and its process group was terminated\nexit=cancelled\n");
                    Err(text)
                } else {
                    let mut text = format!("exit {}\n{}", res.exit_code, res.output);
                    if res.timed_out {
                        text.push_str("\n(command timed out)\n");
                    }
                    if res.exit_code == 0 && !res.timed_out {
                        Ok(text)
                    } else {
                        Err(text)
                    }
                }
            } else {
                let opts = ShellExecOptions {
                    timeout,
                    cancel: ctx.cancel.as_ref(),
                    on_chunk: ctx.on_output_chunk.clone(),
                    cwd: resolved_cwd.as_deref(),
                };
                run_shell_with_options(ctx.workspace, &command, opts).await
            }
        }
        "list_terminal_jobs" => {
            let jobs = JobManager::global().list(Some(ctx.workspace));
            if jobs.is_empty() {
                return Ok(Some("No background terminal jobs.\n".into()));
            }
            let lines: Vec<String> = jobs
                .iter()
                .map(|j| {
                    format!(
                        "{} [{}] pid={:?} exit={:?} bytes={} cmd={}",
                        j.id, j.status, j.pid, j.exit_code, j.output_bytes, j.command
                    )
                })
                .collect();
            Ok(lines.join("\n") + "\n")
        }
        "read_terminal_job" => {
            let job_id = arg_str(args, "jobId")?;
            let tail_lines = args
                .get("tailLines")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            let offset_bytes = args
                .get("offsetBytes")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            let (snap, out) = JobManager::global().read_in_workspace(
                ctx.workspace,
                &job_id,
                tail_lines,
                offset_bytes,
            )?;
            Ok(format!(
                "Job {} [{}] exit={:?} truncated={}\n\n{}",
                snap.id,
                snap.status,
                snap.exit_code,
                snap.truncated,
                if out.is_empty() {
                    "(no output yet)\n"
                } else {
                    &out
                }
            ))
        }
        "kill_terminal_job" => {
            let job_id = arg_str(args, "jobId")?;
            let snap = JobManager::global().kill_in_workspace(ctx.workspace, &job_id)?;
            Ok(format!("Job {} [{}]\n", snap.id, snap.status))
        }
        _ => return Ok(None),
    };
    result.map(Some)
}

/// Central directory exclusion list shared by file_search, grep_search,
/// repo_inventory, LSP workspace discovery, and keyword indexing.
/// Deliberately does NOT exclude `vendor/` since many repositories keep real source there.
pub fn is_ignored_dir_name(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".champ"
            | "node_modules"
            | "target"
            | ".next"
            | "dist"
            | "__pycache__"
            | ".terraform"
            | ".terragrunt-cache"
            | ".venv"
            | "venv"
            | ".worktrees"
    )
}

/// Central exclusion list for generated/sensitive infrastructure state and plan artifacts
/// that should never enter recursive repository scans or keyword indexes.
pub fn is_ignored_artifact_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "tfplan"
        || lower == "crash.log"
        || lower.ends_with(".tfstate")
        || lower.contains(".tfstate.")
        || lower.ends_with(".tfplan")
}

fn should_skip_dir(path: &Path, root: &Path) -> bool {
    if path == root {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    is_ignored_dir_name(name)
}

fn glob_to_regex(glob: &str) -> Result<Regex, String> {
    let mut re = String::from("^");
    let normalized = glob.trim();
    let normalized = normalized.strip_prefix("./").unwrap_or(normalized);
    let chars: Vec<char> = normalized.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    if i + 2 < chars.len() && chars[i + 2] == '/' {
                        re.push_str("(?:.*/)?");
                        i += 3;
                    } else {
                        re.push_str(".*");
                        i += 2;
                    }
                } else {
                    re.push_str("[^/]*");
                    i += 1;
                }
            }
            '?' => {
                re.push_str("[^/]");
                i += 1;
            }
            c => {
                re.push_str(&regex::escape(&c.to_string()));
                i += 1;
            }
        }
    }
    re.push('$');
    Regex::new(&re).map_err(|e| format!("invalid glob: {e}"))
}

fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("missing arg {key}"))
}

fn is_binary_name(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("png" | "jpg" | "jpeg" | "gif" | "wasm" | "zip" | "gz" | "bin" | "node")
    )
}

fn strip_prefix(workspace: &Path, path: &Path) -> String {
    let ws = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    path.strip_prefix(&ws)
        .or_else(|_| path.strip_prefix(workspace))
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn grep_tree(
    root: &Path,
    query: &str,
    workspace: &Path,
    hits: &mut Vec<String>,
) -> Result<(), String> {
    for entry in WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        if p.extension().and_then(|x| x.to_str()) != Some("md") {
            continue;
        }
        let text = match fs::read_to_string(p) {
            Ok(t) => t,
            Err(_) => continue,
        };
        for (i, line) in text.lines().enumerate() {
            if line.to_lowercase().contains(query) {
                hits.push(format!(
                    "{}:{}:{}",
                    strip_prefix(workspace, p),
                    i + 1,
                    line.trim()
                ));
                if hits.len() >= 40 {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

fn grep_name_under(
    parent: &Path,
    name: &str,
    query: &str,
    workspace: &Path,
    hits: &mut Vec<String>,
) -> Result<(), String> {
    let p = parent.join(name);
    if !p.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(&p).map_err(|e| e.to_string())?;
    for (i, line) in text.lines().enumerate() {
        if line.to_lowercase().contains(query) {
            hits.push(format!(
                "{}:{}:{}",
                strip_prefix(workspace, &p),
                i + 1,
                line.trim()
            ));
        }
    }
    Ok(())
}

fn shell_timeout_duration() -> std::time::Duration {
    let secs = std::env::var("CHAMP_SHELL_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(120);
    std::time::Duration::from_secs(secs)
}

/// Head + tail byte budgets per stream (stdout / stderr) for foreground commands (512 KiB total).
const FOREGROUND_HEAD_OUTPUT_BYTES: usize = 128 * 1024;
const FOREGROUND_TAIL_OUTPUT_BYTES: usize = 384 * 1024;
const STREAM_CHUNK_COALESCE_BYTES: usize = 4096;
const STREAM_CHUNK_COALESCE_MS: u64 = 50;

/// Options controlling foreground shell execution (timeout, cancellation, live output streaming, cwd).
pub struct ShellExecOptions<'a> {
    pub timeout: std::time::Duration,
    pub cancel: Option<&'a crate::cancel::CancelHandle>,
    pub on_chunk: Option<OutputChunkCallback>,
    pub cwd: Option<&'a Path>,
}

async fn read_async_bounded_into<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    capture: std::sync::Arc<std::sync::Mutex<super::output_buffer::BoundedOutputBuffer>>,
    on_chunk: Option<OutputChunkCallback>,
) {
    use tokio::io::AsyncReadExt;
    let mut buf = [0u8; 8192];
    let mut decoder = super::pty::Utf8StreamDecoder::default();
    let mut pending_emit = String::new();
    let mut last_emit = std::time::Instant::now();
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                let slice = &buf[..n];
                {
                    let mut guard = capture.lock().unwrap_or_else(|e| e.into_inner());
                    guard.push(slice);
                }
                if let Some(ref cb) = on_chunk {
                    let decoded = decoder.push(slice);
                    if !decoded.is_empty() {
                        pending_emit.push_str(&decoded);
                        let should_flush = pending_emit.contains('\n')
                            || pending_emit.len() >= STREAM_CHUNK_COALESCE_BYTES
                            || last_emit.elapsed()
                                >= std::time::Duration::from_millis(STREAM_CHUNK_COALESCE_MS);
                        if should_flush {
                            cb(&pending_emit);
                            pending_emit.clear();
                            last_emit = std::time::Instant::now();
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    if let Some(ref cb) = on_chunk {
        let tail = decoder.finish();
        if !tail.is_empty() {
            pending_emit.push_str(&tail);
        }
        if !pending_emit.is_empty() {
            cb(&pending_emit);
        }
    }
}

fn take_capture(
    capture: &std::sync::Arc<std::sync::Mutex<super::output_buffer::BoundedOutputBuffer>>,
) -> (String, usize, bool) {
    let guard = capture.lock().unwrap_or_else(|e| e.into_inner());
    (
        guard.render_lossy(),
        guard.total_bytes(),
        guard.is_truncated(),
    )
}

/// Structured result for foreground shell and git command execution.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ShellExecutionResult {
    pub stdout: String,
    pub stdout_total_bytes: usize,
    pub stdout_truncated: bool,
    pub stderr: String,
    pub stderr_total_bytes: usize,
    pub stderr_truncated: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub timeout_secs: u64,
    pub isolation: super::jobs::ShellIsolationInfo,
}

impl ShellExecutionResult {
    pub fn succeeded(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out && !self.cancelled
    }

    pub fn format_output(&self) -> String {
        let mut text = String::new();
        text.push_str(&self.stdout);
        if !self.stderr.is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str("stderr:\n");
            text.push_str(&self.stderr);
        }
        if self.cancelled {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str("command cancelled and its process group was terminated\n");
        } else if self.timed_out {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&format!(
                "command timed out after {}s and its process group was terminated\n",
                self.timeout_secs
            ));
        }
        if !self.succeeded()
            && self.isolation.sandboxed
            && !self.isolation.network_allowed
            && super::loop_guard::classify_infrastructure_failure(&text)
                == Some("dns_resolution_failed")
        {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(
                "Hint: shell sandbox has network disabled (set CHAMP_ISOLATION_ALLOW_NETWORK=1 to allow outbound access).\n",
            );
        }
        if !self.succeeded() && text.contains("cannot skip downloading DB") {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(
                "Hint: Trivy has no cached vulnerability DB here. For Quay images, call quay_get_security_report (accepts quay.io/ns/repo:tag and runs outside the sandbox), or drop --skip-db-update with network enabled.\n",
            );
        }
        let exit_label = match self.exit_code {
            Some(code) => code.to_string(),
            None if self.cancelled => "cancelled".to_string(),
            None if self.timed_out => "timeout".to_string(),
            None => "-1".to_string(),
        };
        text.push_str(&format!("\nexit={exit_label}\n"));
        text
    }
}

async fn run_command_structured(
    cmd: tokio::process::Command,
    timeout: std::time::Duration,
    isolation: super::jobs::ShellIsolationInfo,
) -> Result<ShellExecutionResult, String> {
    let opts = ShellExecOptions {
        timeout,
        cancel: None,
        on_chunk: None,
        cwd: None,
    };
    run_command_structured_with_options(cmd, opts, isolation).await
}

async fn run_command_structured_with_options(
    mut cmd: tokio::process::Command,
    opts: ShellExecOptions<'_>,
    isolation: super::jobs::ShellIsolationInfo,
) -> Result<ShellExecutionResult, String> {
    if opts.cancel.is_some_and(crate::cancel::CancelHandle::is_cancelled) {
        return Ok(ShellExecutionResult {
            stdout: String::new(),
            stdout_total_bytes: 0,
            stdout_truncated: false,
            stderr: String::new(),
            stderr_total_bytes: 0,
            stderr_truncated: false,
            exit_code: None,
            timed_out: false,
            cancelled: true,
            timeout_secs: opts.timeout.as_secs(),
            isolation,
        });
    }

    cmd.kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let child_pid = child.id();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_capture = std::sync::Arc::new(std::sync::Mutex::new(
        super::output_buffer::BoundedOutputBuffer::new(
            FOREGROUND_HEAD_OUTPUT_BYTES,
            FOREGROUND_TAIL_OUTPUT_BYTES,
        ),
    ));
    let err_capture = std::sync::Arc::new(std::sync::Mutex::new(
        super::output_buffer::BoundedOutputBuffer::new(
            FOREGROUND_HEAD_OUTPUT_BYTES,
            FOREGROUND_TAIL_OUTPUT_BYTES,
        ),
    ));
    let out_cb = opts.on_chunk.clone();
    let err_cb = opts.on_chunk.clone();
    let mut out_task = stdout_pipe.map(|r| {
        let cap = std::sync::Arc::clone(&out_capture);
        tokio::spawn(read_async_bounded_into(r, cap, out_cb))
    });
    let mut err_task = stderr_pipe.map(|r| {
        let cap = std::sync::Arc::clone(&err_capture);
        tokio::spawn(read_async_bounded_into(r, cap, err_cb))
    });

    let cancel_fut = async {
        if let Some(c) = opts.cancel {
            c.cancelled().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    tokio::pin!(cancel_fut);

    enum WaitOutcome {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let outcome = tokio::select! {
        res = child.wait() => WaitOutcome::Exited(res),
        _ = tokio::time::sleep(opts.timeout) => WaitOutcome::TimedOut,
        _ = &mut cancel_fut => WaitOutcome::Cancelled,
    };

    match outcome {
        WaitOutcome::Exited(status_res) => {
            let status = status_res.map_err(|e| e.to_string())?;
            let drain = std::time::Duration::from_millis(500);
            if let Some(task) = out_task.take() {
                let abort = task.abort_handle();
                if tokio::time::timeout(drain, task).await.is_err() {
                    abort.abort();
                }
            }
            if let Some(task) = err_task.take() {
                let abort = task.abort_handle();
                if tokio::time::timeout(drain, task).await.is_err() {
                    abort.abort();
                }
            }
            let (stdout, stdout_total_bytes, stdout_truncated) = take_capture(&out_capture);
            let (stderr, stderr_total_bytes, stderr_truncated) = take_capture(&err_capture);
            Ok(ShellExecutionResult {
                stdout,
                stdout_total_bytes,
                stdout_truncated,
                stderr,
                stderr_total_bytes,
                stderr_truncated,
                exit_code: status.code(),
                timed_out: false,
                cancelled: false,
                timeout_secs: opts.timeout.as_secs(),
                isolation,
            })
        }
        WaitOutcome::TimedOut | WaitOutcome::Cancelled => {
            let cancelled = matches!(outcome, WaitOutcome::Cancelled);
            let timed_out = matches!(outcome, WaitOutcome::TimedOut);
            super::jobs::terminate_process_group(child_pid);
            let _ = child.kill().await;
            let _ = tokio::time::timeout(std::time::Duration::from_millis(250), child.wait()).await;
            let drain = std::time::Duration::from_millis(250);
            if let Some(task) = out_task.take() {
                let abort = task.abort_handle();
                if tokio::time::timeout(drain, task).await.is_err() {
                    abort.abort();
                }
            }
            if let Some(task) = err_task.take() {
                let abort = task.abort_handle();
                if tokio::time::timeout(drain, task).await.is_err() {
                    abort.abort();
                }
            }
            let (stdout, stdout_total_bytes, stdout_truncated) = take_capture(&out_capture);
            let (stderr, stderr_total_bytes, stderr_truncated) = take_capture(&err_capture);
            Ok(ShellExecutionResult {
                stdout,
                stdout_total_bytes,
                stdout_truncated,
                stderr,
                stderr_total_bytes,
                stderr_truncated,
                exit_code: None,
                timed_out,
                cancelled,
                timeout_secs: opts.timeout.as_secs(),
                isolation,
            })
        }
    }
}

fn shell_result_to_tool_output(result: ShellExecutionResult) -> Result<String, String> {
    let text = result.format_output();
    if result.succeeded() {
        Ok(text)
    } else {
        Err(text)
    }
}

async fn run_git_args(workspace: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args).current_dir(workspace);
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }
    crate::security::strip_sensitive_env_tokio(&mut cmd);
    let isolation = super::jobs::ShellIsolationInfo {
        sandboxed: false,
        status: "git subprocess".into(),
        network_allowed: true,
    };
    let result = run_command_structured(cmd, shell_timeout_duration(), isolation).await?;
    shell_result_to_tool_output(result)
}

#[cfg(test)]
async fn run_shell(workspace: &Path, command: &str) -> Result<String, String> {
    let result = run_shell_structured(workspace, command).await?;
    shell_result_to_tool_output(result)
}

async fn run_shell_with_options(
    workspace: &Path,
    command: &str,
    opts: ShellExecOptions<'_>,
) -> Result<String, String> {
    let result = run_shell_structured_with_options(workspace, command, opts).await?;
    shell_result_to_tool_output(result)
}

pub async fn run_shell_structured(
    workspace: &Path,
    command: &str,
) -> Result<ShellExecutionResult, String> {
    let opts = ShellExecOptions {
        timeout: shell_timeout_duration(),
        cancel: None,
        on_chunk: None,
        cwd: None,
    };
    run_shell_structured_with_options(workspace, command, opts).await
}

pub async fn run_shell_structured_with_options(
    workspace: &Path,
    command: &str,
    opts: ShellExecOptions<'_>,
) -> Result<ShellExecutionResult, String> {
    let cmd = super::jobs::build_shell_command_in_dir(workspace, opts.cwd, command)?;
    let isolation = super::jobs::current_shell_isolation_info();
    run_command_structured_with_options(cmd, opts, isolation).await
}

fn read_line_bounded<R: std::io::BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
    stop_when_capped: bool,
) -> std::io::Result<usize> {
    let mut total = 0usize;
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = (pos + 1).min(max_bytes.saturating_sub(buf.len()));
            buf.extend_from_slice(&avail[..take]);
            reader.consume(pos + 1);
            total += pos + 1;
            return Ok(total);
        }
        let n = avail.len();
        if buf.len() < max_bytes {
            let take = n.min(max_bytes - buf.len());
            buf.extend_from_slice(&avail[..take]);
        }
        reader.consume(n);
        total += n;
        if stop_when_capped && buf.len() >= max_bytes {
            return Ok(total);
        }
    }
}

/// Returns true when relative path stays strictly inside workspace (no `..`, root, or Windows drive prefix).
pub fn is_safe_rel(rel: &str) -> bool {
    let p = Path::new(rel);
    !p.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::Prefix(_) | Component::RootDir
        )
    })
}

fn truncate_utf8(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… (truncated, {} bytes total)\n", &s[..end], s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_traversal_dangling_symlinks_and_protected_files() {
        let ws = std::env::temp_dir().join(format!("champ-sec-tools-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let abs_escape = format!("{}/missing/../../outside.txt", ws.display());
        assert!(resolve_in_workspace_for_write(&ws, &abs_escape).is_err());
        assert!(!is_safe_rel("/abs"));

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                "/tmp/dangling-target-should-never-write",
                ws.join("dangling"),
            )
            .unwrap();
            assert!(resolve_in_workspace_for_write(&ws, "dangling").is_err());
        }

        let audit = resolve_in_workspace_for_write(&ws, ".champ/audit.jsonl").unwrap();
        assert!(check_protected_write_path(&ws, &audit).is_err());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn tool_specs_include_git_read_only_tools() {
        let names: Vec<String> = tool_specs(true, None)
            .iter()
            .filter_map(|t| {
                t.get("function")?
                    .get("name")?
                    .as_str()
                    .map(|s| s.to_string())
            })
            .collect();
        assert!(names.contains(&"git_status".into()));
        assert!(names.contains(&"git_diff".into()));
        assert!(names.contains(&"git_log".into()));
        assert!(names.contains(&"file_search".into()));
        assert!(!names.contains(&"delete_file".into()));
    }

    #[test]
    fn run_terminal_cmd_spec_describes_cli_tools_and_runtime_checks() {
        let specs = tool_specs(false, None);
        let desc = specs
            .iter()
            .find_map(|t| {
                let f = t.get("function")?;
                if f.get("name")?.as_str()? == "run_terminal_cmd" {
                    f.get("description")?.as_str()
                } else {
                    None
                }
            })
            .expect("run_terminal_cmd tool must be present when read_only is false");
        assert!(desc.contains("installed CLI tools"));
        assert!(desc.contains("runtime checks"));
    }

    #[test]
    fn read_file_lines_write_new_file_apply_hunks_and_delete() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-tools-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        let mut pending = Vec::new();
        let rt = crate::runtime::shared_handle();
        rt.block_on(async {
            execute_inner(
                &ws,
                "write_file",
                &json!({ "path": "nested/demo.rs", "content": "line1\nline2\nline3\n" }),
                true,
                &mut pending,
                None,
            )
            .await
            .unwrap();

            let ranged = execute_inner(
                &ws,
                "read_file",
                &json!({ "path": "nested/demo.rs", "start_line": 2, "end_line": 3 }),
                true,
                &mut pending,
                None,
            )
            .await
            .unwrap();
            assert!(ranged.contains("2: line2"));
            assert!(ranged.contains("3: line3"));
            assert!(!ranged.contains("1: line1"));

            execute_inner(
                &ws,
                "apply_hunks",
                &json!({
                    "path": "nested/demo.rs",
                    "hunks": [
                        { "old_string": "line1", "new_string": "alpha" },
                        { "old_string": "line3", "new_string": "omega" }
                    ]
                }),
                true,
                &mut pending,
                None,
            )
            .await
            .unwrap();
            let text = fs::read_to_string(ws.join("nested/demo.rs")).unwrap();
            assert_eq!(text, "alpha\nline2\nomega\n");

            let found = execute_inner(
                &ws,
                "file_search",
                &json!({ "pattern": "**/*.rs" }),
                true,
                &mut pending,
                None,
            )
            .await
            .unwrap();
            assert!(found.contains("nested/demo.rs"));

            execute_inner(
                &ws,
                "delete_file",
                &json!({ "path": "nested/demo.rs" }),
                true,
                &mut pending,
                None,
            )
            .await
            .unwrap();
            assert!(!ws.join("nested/demo.rs").exists());
        });

        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn apply_hunks_rejects_ambiguous_and_overlapping_matches_without_writing() {
        let ws = std::env::temp_dir().join(format!("champ-tools-hunks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        let orig = "timeout = 30\nkeep\ntimeout = 30\n";
        fs::write(ws.join("cfg.txt"), orig).unwrap();
        let mut pending = Vec::new();

        let ambiguous = execute_inner(
            &ws,
            "apply_hunks",
            &json!({"path": "cfg.txt", "hunks": [
                {"old_string": "timeout = 30", "new_string": "timeout = 60"}
            ]}),
            true,
            &mut pending,
            None,
        )
        .await
        .unwrap_err();
        assert!(ambiguous.contains("Ambiguous match"), "got: {ambiguous}");
        assert_eq!(fs::read_to_string(ws.join("cfg.txt")).unwrap(), orig);

        // Overlapping hunks: second hunk is made ambiguous/unmatched by the first.
        let overlapping = execute_inner(
            &ws,
            "apply_hunks",
            &json!({"path": "cfg.txt", "hunks": [
                {"old_string": "timeout = 30\nkeep", "new_string": "changed"},
                {"old_string": "timeout = 30", "new_string": "timeout = 60"}
            ]}),
            true,
            &mut pending,
            None,
        )
        .await;
        assert!(
            overlapping.is_ok(),
            "one remaining unique match should succeed: {overlapping:?}"
        );
        assert_eq!(
            fs::read_to_string(ws.join("cfg.txt")).unwrap(),
            "changed\ntimeout = 60\n"
        );

        // Zero matches rejects deterministically and leaves bytes unchanged.
        let before = fs::read_to_string(ws.join("cfg.txt")).unwrap();
        let missing = execute_inner(
            &ws,
            "apply_hunks",
            &json!({"path": "cfg.txt", "hunks": [
                {"old_string": "NOPE", "new_string": "X"}
            ]}),
            true,
            &mut pending,
            None,
        )
        .await
        .unwrap_err();
        assert!(missing.contains("old_string not found"), "got: {missing}");
        assert_eq!(fs::read_to_string(ws.join("cfg.txt")).unwrap(), before);
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn output_budget_spills_oversized_and_new_tools_work() {
        assert_eq!(tool_output_budget_for_context(None), 8_000);
        assert_eq!(tool_output_budget_for_context(Some(8_000)), 8_000);
        assert_eq!(tool_output_budget_for_context(Some(16_000)), 8_000);
        assert_eq!(tool_output_budget_for_context(Some(128_000)), 48_000);
        assert_eq!(tool_output_budget_for_context(Some(200_000)), 48_000);
        let mid = tool_output_budget_for_context(Some(72_000));
        assert!(mid > 8_000 && mid < 48_000);

        let fresh = tool_output_budget_for_turn(Some(128_000), 1_000, 4.0);
        assert_eq!(fresh, 48_000);
        let tight = tool_output_budget_for_turn(Some(32_000), 28_000, 4.0);
        assert!(tight < 48_000);
        assert!(tight >= DEFAULT_TOOL_OUTPUT_BUDGET_CHARS.max(2_000));

        let ws = std::env::temp_dir().join(format!("champ-tools-ext-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ/rules")).unwrap();
        fs::write(ws.join("CLAUDE.md"), "Claude repo instruction").unwrap();
        fs::write(ws.join(".champ/rules/security.md"), "Never print tokens.").unwrap();

        let small = budget_tool_output_with_spill(Some(&ws), "c1", "ok", 4_000);
        assert_eq!(small, "ok");
        assert!(!ws.join(".champ/tool-outputs").exists());

        let big = "line\n".repeat(1_500);
        let spilled = budget_tool_output_with_spill(Some(&ws), "c2", &big, 500);
        assert!(spilled.contains(".champ/tool-outputs/"));
        assert!(ws.join(".champ/tool-outputs").is_dir());

        let mut pending = Vec::new();
        let todo_out = execute_inner(
            &ws,
            "todo_write",
            &json!({ "todos": [{ "id": "t1", "content": "Migrate UI", "status": "in_progress" }] }),
            true,
            &mut pending,
            None,
        )
        .await
        .unwrap();
        assert!(todo_out.contains("Migrate UI"));

        let rules_out = execute_inner(
            &ws,
            "fetch_rules",
            &json!({ "query": "tokens" }),
            true,
            &mut pending,
            None,
        )
        .await
        .unwrap();
        assert!(rules_out.contains("Never print tokens."));

        let ask_out = execute_inner(
            &ws,
            "ask_user",
            &json!({ "question": "Proceed?", "options": ["yes", "no"] }),
            true,
            &mut pending,
            None,
        )
        .await
        .unwrap();
        assert!(ask_out.contains("headless fallback"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn repo_inventory_and_read_files_exclude_terraform_artifacts_and_preserve_vendor() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-tf-explore-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".terraform/providers")).unwrap();
        fs::create_dir_all(ws.join(".terragrunt-cache/abc")).unwrap();
        fs::create_dir_all(ws.join("modules/vpc")).unwrap();
        fs::create_dir_all(ws.join("vendor/helper")).unwrap();

        fs::write(ws.join("main.tf"), "resource \"aws_s3_bucket\" \"b\" {}\n").unwrap();
        fs::write(ws.join("variables.tf"), "variable \"env\" {}\n").unwrap();
        fs::write(
            ws.join("modules/vpc/main.tf"),
            "resource \"aws_vpc\" \"v\" {}\n",
        )
        .unwrap();
        fs::write(ws.join("vendor/helper/lib.go"), "package helper\n").unwrap();
        fs::write(ws.join(".terraform/providers/bin"), "secret-provider-bin").unwrap();
        fs::write(ws.join(".terragrunt-cache/abc/main.tf"), "cached").unwrap();
        fs::write(ws.join("terraform.tfstate"), "{\"secret\":true}").unwrap();
        fs::write(ws.join("terraform.tfstate.backup"), "{\"secret\":true}").unwrap();
        fs::write(ws.join("prod.tfplan"), "binary-plan").unwrap();

        let mut pending = Vec::new();
        let inv = execute_inner(&ws, "repo_inventory", &json!({}), true, &mut pending, None)
            .await
            .unwrap();

        assert!(inv.contains("Total files: 4"), "inv={inv}");
        assert!(inv.contains(".tf: 3"), "inv={inv}");
        assert!(inv.contains("main.tf"));
        assert!(inv.contains("modules/vpc/main.tf"));
        assert!(inv.contains("vendor/helper/lib.go"));
        assert!(!inv.contains(".terraform"));
        assert!(!inv.contains(".terragrunt-cache"));
        assert!(!inv.contains("tfstate"));
        assert!(!inv.contains("tfplan"));

        let batch = execute_inner(
            &ws,
            "read_files",
            &json!({ "paths": ["main.tf", "variables.tf", "../escape.txt"] }),
            true,
            &mut pending,
            None,
        )
        .await
        .unwrap();
        assert!(batch.contains("=== main.tf ==="));
        assert!(batch.contains("aws_s3_bucket"));
        assert!(batch.contains("=== variables.tf ==="));
        assert!(batch.contains("variable \"env\""));
        assert!(batch.contains("path escapes workspace"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn run_shell_returns_err_on_nonzero_exit_and_ok_on_zero() {
        let ws = std::env::temp_dir().join(format!("champ-shell-exit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let ok = run_shell(&ws, "echo hello").await;
        assert!(ok.is_ok(), "expected Ok on exit=0, got {ok:?}");
        let ok_text = ok.unwrap();
        assert!(ok_text.contains("hello"));
        assert!(ok_text.contains("exit=0"));

        #[cfg(windows)]
        let fail_cmd = "echo oops 1>&2 & exit /b 2";
        #[cfg(not(windows))]
        let fail_cmd = "echo oops >&2; exit 2";
        let err = run_shell(&ws, fail_cmd).await;
        assert!(err.is_err(), "expected Err on exit=2, got {err:?}");
        let err_text = err.unwrap_err();
        assert!(err_text.contains("stderr:"));
        assert!(err_text.contains("oops"));
        assert!(err_text.contains("exit=2"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn run_command_structured_preserves_stdout_stderr_and_timeout() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", "echo out; echo err >&2; exit 7"]);
        let iso = super::super::jobs::ShellIsolationInfo {
            sandboxed: false,
            status: "test".into(),
            network_allowed: true,
        };
        let res = run_command_structured(cmd, std::time::Duration::from_secs(5), iso.clone())
            .await
            .unwrap();
        assert!(!res.succeeded());
        assert_eq!(res.exit_code, Some(7));
        assert!(!res.timed_out);
        assert!(res.stdout.contains("out"));
        assert!(res.stderr.contains("err"));

        let mut slow_cmd = tokio::process::Command::new("sh");
        slow_cmd.args(["-c", "echo partial-out; echo partial-err >&2; sleep 30"]);
        #[cfg(unix)]
        unsafe {
            slow_cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
        let timeout_res =
            run_command_structured(slow_cmd, std::time::Duration::from_millis(200), iso)
                .await
                .unwrap();
        assert!(!timeout_res.succeeded());
        assert!(timeout_res.timed_out);
        assert_eq!(timeout_res.exit_code, None);
        assert!(timeout_res.stdout.contains("partial-out"));
        assert!(timeout_res.stderr.contains("partial-err"));
        assert!(timeout_res.format_output().contains("exit=timeout"));
    }

    #[tokio::test]
    async fn run_command_structured_cancels_immediately_and_preserves_head_and_tail() {
        let cancel = crate::cancel::CancelHandle::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            cancel_trigger.cancel();
        });
        let mut slow_cmd = tokio::process::Command::new("sh");
        slow_cmd.args(["-c", "echo before-cancel; sleep 30"]);
        #[cfg(unix)]
        unsafe {
            slow_cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
        let iso = super::super::jobs::ShellIsolationInfo {
            sandboxed: false,
            status: "test".into(),
            network_allowed: true,
        };
        let started = std::time::Instant::now();
        let res = run_command_structured_with_options(
            slow_cmd,
            ShellExecOptions {
                timeout: std::time::Duration::from_secs(30),
                cancel: Some(&cancel),
                on_chunk: None,
                cwd: None,
            },
            iso.clone(),
        )
        .await
        .unwrap();
        assert!(!res.succeeded());
        assert!(res.cancelled);
        assert!(!res.timed_out);
        assert!(res.format_output().contains("exit=cancelled"));
        assert!(
            started.elapsed() < std::time::Duration::from_millis(1500),
            "cancel stalled: {:?}",
            started.elapsed()
        );

        // Verify >512 KiB output preserves BOTH leading head banner and trailing failure line.
        let mut big_cmd = tokio::process::Command::new("sh");
        big_cmd.args([
            "-c",
            "printf 'HEAD_BANNER_START\\n'; head -c 700000 /dev/zero | tr '\\0' 'X'; printf '\\nTAIL_FAILURE_LINE\\n'",
        ]);
        let chunks = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let chunks_cb = std::sync::Arc::clone(&chunks);
        let big_res = run_command_structured_with_options(
            big_cmd,
            ShellExecOptions {
                timeout: std::time::Duration::from_secs(10),
                cancel: None,
                on_chunk: Some(std::sync::Arc::new(move |c: &str| {
                    chunks_cb.lock().unwrap().push(c.to_string());
                })),
                cwd: None,
            },
            iso,
        )
        .await
        .unwrap();
        assert!(big_res.succeeded());
        assert!(big_res.stdout_truncated);
        assert!(big_res.stdout.starts_with("HEAD_BANNER_START"));
        assert!(big_res.stdout.contains("TAIL_FAILURE_LINE"));
        assert!(big_res.stdout.contains("output truncated:"));
        // Ensure no duplicate legacy truncation footer.
        let formatted = big_res.format_output();
        assert!(!formatted.contains("stdout truncated at"));
        assert!(!chunks.lock().unwrap().is_empty());
    }

    #[test]
    fn resolve_in_workspace_dir_allows_subdir_and_blocks_escapes() {
        let ws = std::env::temp_dir().join(format!("champ-cwd-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        let sub = ws.join("nested").join("pkg");
        fs::create_dir_all(&sub).unwrap();
        fs::write(ws.join("plain.txt"), "hi").unwrap();

        let ok = resolve_in_workspace_dir(&ws, "nested/pkg").expect("subdir allowed");
        assert_eq!(ok, sub.canonicalize().unwrap());
        assert!(resolve_in_workspace_dir(&ws, "../escape").is_err());
        assert!(resolve_in_workspace_dir(&ws, "/tmp").is_err());
        assert!(resolve_in_workspace_dir(&ws, "plain.txt").is_err());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn format_output_adds_network_hint_only_when_sandboxed_offline_dns_fails() {
        let offline = ShellExecutionResult {
            stdout: String::new(),
            stdout_total_bytes: 0,
            stdout_truncated: false,
            stderr: "curl: (6) Could not resolve host: quay.io\n".into(),
            stderr_total_bytes: 42,
            stderr_truncated: false,
            exit_code: Some(6),
            timed_out: false,
            cancelled: false,
            timeout_secs: 60,
            isolation: super::super::jobs::ShellIsolationInfo {
                sandboxed: true,
                status: "bwrap".into(),
                network_allowed: false,
            },
        };
        assert!(offline
            .format_output()
            .contains("CHAMP_ISOLATION_ALLOW_NETWORK=1"));

        let mut online = offline.clone();
        online.isolation.network_allowed = true;
        assert!(!online
            .format_output()
            .contains("CHAMP_ISOLATION_ALLOW_NETWORK=1"));
    }

    #[test]
    fn budget_tool_output_with_spill_puts_spill_path_in_tail() {
        let ws = std::env::temp_dir().join(format!("champ-spill-tail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        let big = "line\n".repeat(2_000);
        let out = budget_tool_output_with_spill(Some(&ws), "call-1", &big, 1_000);
        let spill_pos = out
            .find(".champ/tool-outputs/")
            .expect("spill path present");
        assert!(spill_pos > out.len() / 2);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn budget_tool_output_preserves_all_batch_file_headers_on_spill() {
        let ws = std::env::temp_dir().join(format!("champ-batch-spill-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        let big = format!(
            "=== src/a.rs ===\n{}\n=== src/b.rs ===\n{}\n=== src/c.rs ===\n{}",
            "a".repeat(800),
            "b".repeat(800),
            "c".repeat(800)
        );
        let out = budget_tool_output_with_spill(Some(&ws), "batch-1", &big, 1_000);
        assert!(out.contains("=== src/a.rs ==="));
        assert!(out.contains("=== src/b.rs ==="));
        assert!(out.contains("=== src/c.rs ==="));
        assert!(out.contains("all 3 sections preserved"));
        assert!(out.contains(".champ/tool-outputs/"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn read_files_schema_matches_executor_batch_limit() {
        let specs = tool_specs(true, None);
        let read_files = specs
            .iter()
            .find(|s| s["function"]["name"] == "read_files")
            .expect("read_files spec");
        let desc = read_files["function"]["description"].as_str().unwrap_or("");
        assert!(
            desc.contains("25"),
            "expected schema to mention 25, got: {desc}"
        );
    }

    #[tokio::test]
    async fn repo_map_lists_declarations_and_skips_env() {
        let ws = std::env::temp_dir().join(format!("champ-repo-map-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/auth.rs"), "pub fn verify_token() {}\n").unwrap();
        fs::write(
            ws.join("src/api.ts"),
            "export const handleReq = () => {};\n",
        )
        .unwrap();
        fs::write(ws.join("production.env"), "SECRET=123\n").unwrap();

        let mut pending = Vec::new();
        let out = execute_with_session_rules(
            &ws,
            "repo_map",
            &json!({}),
            true,
            true,
            &[],
            None,
            &mut pending,
            None,
        )
        .await
        .expect("repo_map succeeds");
        assert!(out.contains("src/auth.rs"));
        assert!(out.contains("[function] verify_token"));
        assert!(out.contains("src/api.ts"));
        assert!(out.contains("[function] handleReq"));
        assert!(!out.contains("production.env"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn architecture_overview_derives_layout_manifests_and_symbols_without_doc() {
        let ws = std::env::temp_dir().join(format!("champ-arch-overview-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        fs::write(ws.join("src/main.rs"), "pub fn start_server() {}\n").unwrap();

        let mut pending = Vec::new();
        let out = execute_with_session_rules(
            &ws,
            "architecture_overview",
            &json!({}),
            true,
            true,
            &[],
            None,
            &mut pending,
            None,
        )
        .await
        .expect("architecture_overview succeeds without docs/ARCHITECTURE.md");
        assert!(out.contains("Code-derived architecture overview"));
        assert!(out.contains("src/"));
        assert!(out.contains("Cargo.toml"));
        assert!(out.contains("start_server"));
        assert!(!out.contains("Supplementary docs/ARCHITECTURE.md"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn repo_inventory_supports_offset_pagination() {
        let ws = std::env::temp_dir().join(format!("champ-inv-page-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        for name in ["a.rs", "b.rs", "c.rs"] {
            fs::write(ws.join(name), "fn x() {}\n").unwrap();
        }
        let mut pending = Vec::new();
        let page1 = execute_with_session_rules(
            &ws,
            "repo_inventory",
            &json!({ "max_files": 2, "offset": 0 }),
            true,
            true,
            &[],
            None,
            &mut pending,
            None,
        )
        .await
        .unwrap();
        assert!(page1.contains("a.rs"));
        assert!(page1.contains("b.rs"));
        assert!(page1.contains("offset=2"));

        let page2 = execute_with_session_rules(
            &ws,
            "repo_inventory",
            &json!({ "max_files": 2, "offset": 2 }),
            true,
            true,
            &[],
            None,
            &mut pending,
            None,
        )
        .await
        .unwrap();
        assert!(page2.contains("c.rs"));
        assert!(!page2.contains("a.rs"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn codebase_search_filters_out_policy_denied_paths() {
        let ws = std::env::temp_dir().join(format!("champ-search-acl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::create_dir_all(ws.join("secrets")).unwrap();
        fs::write(ws.join("src/ok.rs"), "pub fn unique_needle_token() {}\n").unwrap();
        fs::write(
            ws.join("secrets/hidden.rs"),
            "pub fn unique_needle_token() {}\n",
        )
        .unwrap();
        let rules = vec![crate::policy_cmd::PolicyRule {
            scope: "session".into(),
            kind: "path".into(),
            target: "secrets/**".into(),
            decision: "deny".into(),
            reason: Some("test deny secrets".into()),
        }];
        let mut pending = Vec::new();
        let out = execute_with_session_rules(
            &ws,
            "codebase_search",
            &json!({ "query": "unique_needle_token" }),
            true,
            true,
            &rules,
            None,
            &mut pending,
            None,
        )
        .await
        .unwrap();
        assert!(out.contains("src/ok.rs"));
        assert!(!out.contains("secrets/hidden.rs"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn read_files_preserves_input_order_across_concurrent_batch() {
        let ws =
            std::env::temp_dir().join(format!("champ-read-files-order-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        let names: Vec<String> = (0..12).map(|i| format!("file_{i:02}.txt")).collect();
        for (i, name) in names.iter().enumerate() {
            fs::write(ws.join(name), format!("line-{i}\n")).unwrap();
        }
        let ordered: Vec<String> = names.iter().rev().cloned().collect();
        let mut pending = Vec::new();
        let out = execute_with_session_rules(
            &ws,
            "read_files",
            &json!({ "paths": ordered }),
            true,
            true,
            &[],
            None,
            &mut pending,
            None,
        )
        .await
        .unwrap();
        let mut last_pos = 0usize;
        for name in &ordered {
            let header = format!("=== {name} ===");
            let pos = out
                .find(&header)
                .unwrap_or_else(|| panic!("missing header {header} in:\n{out}"));
            assert!(
                pos >= last_pos,
                "expected {name} after byte offset {last_pos}, got {pos}"
            );
            last_pos = pos + header.len();
        }
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn try_ripgrep_search_respects_max_grep_matches_cap() {
        let ws = std::env::temp_dir().join(format!("champ-rg-cap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        for i in 0..5 {
            let body = "NEEDLE_CAP_TOKEN\n".repeat(30);
            fs::write(ws.join(format!("f{i}.txt")), body).unwrap();
        }
        let layers = crate::policy_cmd::PolicyLayers::default();
        let Some(out) = try_ripgrep_search(
            &ws,
            &ws,
            "NEEDLE_CAP_TOKEN",
            false,
            0,
            None,
            &layers,
            true,
            true,
        ) else {
            // `rg` not installed in environment; skip cleanly.
            let _ = fs::remove_dir_all(&ws);
            return;
        };
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.last().copied(), Some("… (truncated)"));
        assert_eq!(lines.len(), MAX_GREP_MATCHES + 1);
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn file_search_respects_gitignore_champignore_and_sorts_by_mtime() {
        let ws = std::env::temp_dir().join(format!("champ-filesearch-ig-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::create_dir_all(ws.join("gen")).unwrap();
        fs::write(ws.join(".gitignore"), "gen/\n").unwrap();
        fs::write(ws.join(".champignore"), "src/excluded.rs\n").unwrap();
        fs::write(ws.join("gen/ignored.rs"), "fn g() {}\n").unwrap();
        fs::write(ws.join("src/excluded.rs"), "fn e() {}\n").unwrap();
        fs::write(ws.join("src/older.rs"), "fn old() {}\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(ws.join("src/newer.rs"), "fn newer() {}\n").unwrap();

        let mut pending = Vec::new();
        let out = execute_inner(
            &ws,
            "file_search",
            &json!({ "pattern": "*.rs" }),
            true,
            &mut pending,
            None,
        )
        .await
        .expect("file_search");
        assert!(!out.contains("gen/ignored.rs"), "got:\n{out}");
        assert!(!out.contains("src/excluded.rs"), "got:\n{out}");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines, vec!["src/newer.rs", "src/older.rs"]);
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn grep_search_supports_files_with_matches_count_and_offset() {
        let ws = std::env::temp_dir().join(format!("champ-grep-modes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/a.rs"), "needle\nother\nneedle\n").unwrap();
        fs::write(ws.join("src/b.rs"), "needle\n").unwrap();

        let mut pending = Vec::new();
        let files_out = execute_inner(
            &ws,
            "grep_search",
            &json!({ "pattern": "needle", "output_mode": "files_with_matches" }),
            true,
            &mut pending,
            None,
        )
        .await
        .expect("files_with_matches");
        assert!(files_out.contains("src/a.rs"), "got:\n{files_out}");
        assert!(files_out.contains("src/b.rs"), "got:\n{files_out}");
        assert!(!files_out.contains(":1:"), "files_with_matches should omit line numbers");

        let count_out = execute_inner(
            &ws,
            "grep_search",
            &json!({ "pattern": "needle", "output_mode": "count" }),
            true,
            &mut pending,
            None,
        )
        .await
        .expect("count mode");
        assert!(count_out.contains("src/a.rs:2"), "got:\n{count_out}");
        assert!(count_out.contains("src/b.rs:1"), "got:\n{count_out}");

        let paged = execute_inner(
            &ws,
            "grep_search",
            &json!({ "pattern": "needle", "output_mode": "content", "offset": 1, "limit": 1 }),
            true,
            &mut pending,
            None,
        )
        .await
        .expect("paged grep");
        let non_trunc: Vec<&str> = paged
            .lines()
            .filter(|l| !l.contains("truncated"))
            .collect();
        assert_eq!(non_trunc.len(), 1, "got:\n{paged}");

        let _ = fs::remove_dir_all(&ws);
    }
}
