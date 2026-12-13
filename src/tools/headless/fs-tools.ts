/**
 * Headless (VSCode-free) implementations of the seven fs/search tools.
 *
 * These are the CLI's counterparts to `src/tools/{read,edit,create,delete}-file`,
 * `list-directory`, `grep-search` and `file-search`, which depend on the VS Code
 * workspace API (`vscode.workspace.fs`, `findFiles`, `vscode.env.appRoot`) and
 * therefore cannot run outside the editor.
 *
 * Design notes:
 * - Tool names, parameter schemas and messages mirror the VS Code tools so the
 *   model sees one consistent surface in both environments.
 * - Path validation reuses `resolveInWorkspace` (symlink-aware boundary check).
 * - `grep_search` is a pure-Node walk: it must not depend on `rg` or VS Code's
 *   bundled ripgrep, so it works on a bare `champ` install. Output keeps the
 *   `path:line:content` shape ripgrep produces.
 * - `delete_file` enforces the documented "files only" rule (the VS Code tool
 *   never did), keeping the blast radius small.
 *
 * Must not import `vscode` — `src/cli.ts` bundles this module.
 */

import * as fs from "fs";
import * as fsp from "fs/promises";
import * as path from "path";
import type {
  Tool,
  ToolResult,
  ToolExecutionContext,
  ToolPreview,
} from "../types";
import { applyFileHunks, type FileHunk } from "../apply-file-hunks";
import {
  resolveCanonicalInWorkspace,
  resolveInWorkspace,
} from "../../utils/workspace-path";
import { atomicWriteFile } from "../../utils/atomic-write";
import { formatNumberedLines } from "../../utils/line-numbering";
import {
  MAX_READ_FILE_BYTES,
  countLines,
  prefixReadNote,
  prefixReadRangeError,
  readFilePrefix,
} from "../../utils/bounded-read";
import {
  buildCreatePreview,
  buildDeletePreview,
  buildEditPreview,
  buildMultiHunkEditPreview,
  findFuzzyMatch,
  formatNotFoundError,
} from "../../utils/edit-match";

const MAX_FUZZY_TARGET_CHARS = 2000;

function fuzzyDisabledError(
  relativePath: string,
  text: string,
  oldContent: string,
): string {
  return (
    formatNotFoundError(relativePath, text, oldContent) +
    "\n\nFuzzy matching is disabled. Re-read the file and supply exact old_content, or set allow_fuzzy_match: true to request a fuzzy edit."
  );
}

/** Directory names never walked or searched. */
const SKIP_DIRS = new Set([
  "node_modules",
  ".git",
  ".hg",
  ".svn",
  "dist",
  "out",
  "build",
  "coverage",
  ".next",
  ".nuxt",
  ".cache",
  "target",
  ".venv",
  "venv",
  "__pycache__",
  ".worktrees",
  "graphify-out",
  ".superpowers",
  ".champ",
]);

/** Hard cap on directories traversed by a single `grep_search` / `file_search` call. */
const MAX_DIRS_SCANNED = 20_000;
/** Hard cap on files touched by a single `grep_search` / `file_search` call. */
const MAX_FILES_SCANNED = 50_000;
/** Hard cap on grep matches reported back to the model. */
const MAX_GREP_RESULTS = 100;
/** Hard cap on grep output bytes (matches the VS Code tool's cap). */
const MAX_GREP_BYTES = 20_000;
/** Files larger than this are skipped by grep. */
const MAX_GREP_FILE_BYTES = 2_000_000;
/** Max files returned by `file_search` (matches the VS Code tool). */
const MAX_FILE_SEARCH_RESULTS = 10;

function refused(relativePath: string): ToolResult {
  return {
    success: false,
    output: `Refused: "${relativePath}" is outside workspace`,
  };
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Resolve a relative path against the workspace root or reject it. */
function resolveOrRefuse(
  context: ToolExecutionContext,
  relativePath: string,
): string | null {
  return resolveInWorkspace(context.workspaceRoot, relativePath);
}

/** True for directory entries, following symlinks to their target. */
function isDirectoryEntry(dir: string, entry: fs.Dirent): boolean {
  if (entry.isDirectory()) return true;
  if (!entry.isSymbolicLink()) return false;
  try {
    return fs.statSync(path.join(dir, entry.name)).isDirectory();
  } catch {
    return false;
  }
}

/**
 * Convert a glob pattern to a RegExp over a workspace-relative path.
 * Supports `*` (no slash), `**` (crossing directories), `?`, and escapes
 * regex metacharacters. A pattern with no `/` matches at any depth, and a
 * pattern with a `/` is anchored to the root of the workspace.
 */
export function globToRegExp(pattern: string): RegExp {
  let source = "";
  for (let i = 0; i < pattern.length; i++) {
    const c = pattern[i];
    if (c === "*") {
      if (pattern[i + 1] === "*") {
        i++;
        // Consume a following slash so `**/*.ts` == `**` + `*.ts`.
        if (pattern[i + 1] === "/") i++;
        source += ".*";
      } else {
        source += "[^/]*";
      }
    } else if (c === "?") {
      source += "[^/]";
    } else if ("\\^$.|+()[]{}".includes(c)) {
      source += "\\" + c;
    } else {
      source += c;
    }
  }
  // A bare `*.ts` should match `src/a.ts` as well as `a.ts`, but not `a.tsx`.
  const hasWildcard = /[*?]/.test(pattern);
  if (!hasWildcard) {
    // Plain names (e.g. `node_modules`) act as a path-segment prefix.
    return new RegExp(`^(?:.*[\\/])?${source}`);
  }
  if (!pattern.includes("/")) return new RegExp(`^(?:.*[\\/])?${source}$`);
  return new RegExp(`^${source}$`);
}

// ---------------------------------------------------------------------------
// read_file
// ---------------------------------------------------------------------------

export const headlessReadFileTool: Tool = {
  name: "read_file",
  description:
    "Read the contents of a file at a given path. Returns the file content with line numbers prefixed.",
  parameters: {
    type: "object",
    properties: {
      path: {
        type: "string",
        description: "Relative path to the file from workspace root",
      },
      startLine: {
        type: "number",
        description: "Optional start line (1-based, inclusive)",
      },
      endLine: {
        type: "number",
        description: "Optional end line (1-based, inclusive)",
      },
    },
    required: ["path"],
  },
  requiresApproval: false,

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const relativePath = args.path as string;
    const resolved = resolveOrRefuse(context, relativePath);
    if (!resolved) return refused(relativePath);

    try {
      // Staged content (already edited this turn) is the ground truth.
      const staged = context.stagedEdits?.getCurrent(resolved);
      let content: string;
      let sizeNote = "";
      if (staged !== undefined) {
        content = staged;
      } else {
        const stat = await fsp.stat(resolved);
        if (stat.size > MAX_READ_FILE_BYTES) {
          // Read a bounded prefix rather than the whole file: the formatter
          // emits at most DEFAULT_READ_MAX_LINES lines anyway, so a huge file
          // would only cost memory (see external review 4b).
          content = await readFilePrefix(resolved);
          const linesRead = countLines(content);
          const startLine = args.startLine as number | undefined;
          if (typeof startLine === "number" && startLine > linesRead) {
            // Saying "success" here would hand the model an empty result and
            // let it conclude the range is empty.
            return {
              success: false,
              output: prefixReadRangeError(
                relativePath,
                stat.size,
                linesRead,
                startLine,
              ),
            };
          }
          sizeNote = prefixReadNote(relativePath, stat.size, linesRead);
        } else {
          content = await fsp.readFile(resolved, "utf-8");
        }
      }

      const output =
        formatNumberedLines(
          content,
          args.startLine as number | undefined,
          args.endLine as number | undefined,
        ) + sizeNote;
      return { success: true, output };
    } catch (err) {
      return {
        success: false,
        output: `File not found or unreadable: ${relativePath} (${errorMessage(err)})`,
      };
    }
  },
};

function isMissingFileError(err: unknown): boolean {
  return (err as { code?: string }).code === "ENOENT";
}

// ---------------------------------------------------------------------------
// edit_file
// ---------------------------------------------------------------------------

export const headlessEditFileTool: Tool = {
  name: "edit_file",
  description:
    "Edit a file by replacing specific content. Provide the exact old content to find and the new content to replace it with.",
  parameters: {
    type: "object",
    properties: {
      path: {
        type: "string",
        description: "File path relative to workspace root",
      },
      old_content: {
        type: "string",
        description: "Exact content to find and replace",
      },
      new_content: {
        type: "string",
        description: "New content to replace with",
      },
      allow_fuzzy_match: {
        type: "boolean",
        description:
          "Opt in to finding a close match when old_content is not found exactly. The fuzzy target is shown for approval before any edit is applied.",
      },
    },
    required: ["path", "old_content", "new_content"],
  },
  requiresApproval: true,

  getPreview(args: Record<string, unknown>): ToolPreview | undefined {
    return buildEditPreview(
      (args.old_content as string) ?? "",
      (args.new_content as string) ?? "",
      (args.path as string) ?? "file",
    );
  },

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const relativePath = args.path as string;
    const oldContent = args.old_content as string;
    const newContent = args.new_content as string;
    const allowFuzzy = args.allow_fuzzy_match === true;

    const resolved = resolveOrRefuse(context, relativePath);
    if (!resolved) return refused(relativePath);

    try {
      const staging = context.stagedEdits;
      const text =
        staging?.getCurrent(resolved) ??
        (await fsp.readFile(resolved, "utf-8"));

      let matchStart: number;
      let matchEnd: number;
      let fuzzyWarning: string | undefined;

      const firstIdx = text.indexOf(oldContent);
      if (firstIdx === -1) {
        if (oldContent.length > MAX_FUZZY_TARGET_CHARS) {
          return {
            success: false,
            output:
              formatNotFoundError(relativePath, text, oldContent) +
              `\n\n(Fuzzy matching disabled for large target snippets > ${MAX_FUZZY_TARGET_CHARS} chars to prevent unintended edits.)`,
          };
        }
        if (!allowFuzzy) {
          return {
            success: false,
            output: fuzzyDisabledError(relativePath, text, oldContent),
          };
        }

        const fuzzyMatch = findFuzzyMatch(text, oldContent);
        if (fuzzyMatch === null) {
          return {
            success: false,
            output: formatNotFoundError(relativePath, text, oldContent),
          };
        }
        matchStart = fuzzyMatch.start;
        matchEnd = fuzzyMatch.end;
        const matchLine = text.slice(0, matchStart).split("\n").length;
        const approved = await context.requestApproval(
          `Apply a fuzzy match at line ${matchLine} in ${relativePath}? The exact old_content was not found, so this would edit a nearby block.`,
          buildEditPreview(
            text.slice(matchStart, matchEnd),
            newContent,
            relativePath,
          ),
        );
        if (!approved) {
          return {
            success: false,
            output: "Refused: fuzzy edit was not approved.",
          };
        }
        fuzzyWarning = `Note: exact match not found — applied fuzzy match at line ${matchLine}. Review carefully.`;
      } else {
        if (text.indexOf(oldContent, firstIdx + 1) !== -1) {
          return {
            success: false,
            output: `Ambiguous match: old_content appears multiple times in ${relativePath}. Provide a longer, unique snippet that includes more surrounding context.`,
          };
        }
        matchStart = firstIdx;
        matchEnd = firstIdx + oldContent.length;
      }

      const newText =
        text.slice(0, matchStart) + newContent + text.slice(matchEnd);

      if (staging) {
        // Buffer: flushed to disk once the turn completes.
        staging.stage(resolved, text, newText, relativePath);
      } else {
        await atomicWriteFile(resolved, newText);
        context.editReviewTracker?.record({
          path: relativePath,
          oldContent: text,
          newContent: newText,
        });
      }

      const base = staging
        ? `Staged edit for ${relativePath} (will write when turn completes)`
        : `Successfully edited ${relativePath}`;
      const successMsg = fuzzyWarning ? `${base}\n${fuzzyWarning}` : base;

      context.auditLog?.record("file_edit", `edit:${relativePath}`);
      return {
        success: true,
        output: successMsg,
        metadata: {
          filesModified: [relativePath],
          fileEditDiff: {
            path: relativePath,
            oldContent: text,
            newContent: newText,
          },
        },
      };
    } catch (err) {
      return {
        success: false,
        output: `Error editing ${relativePath}: ${errorMessage(err)}`,
      };
    }
  },
};

// ---------------------------------------------------------------------------
// create_file
// ---------------------------------------------------------------------------

export const headlessCreateFileTool: Tool = {
  name: "create_file",
  description:
    "Create a new file with the given content. Parent directories are created if needed.",
  parameters: {
    type: "object",
    properties: {
      path: {
        type: "string",
        description: "File path relative to workspace root",
      },
      content: {
        type: "string",
        description: "Content to write to the new file",
      },
      overwrite: {
        type: "boolean",
        description:
          "Explicitly allow replacing an existing file. The current content is shown for approval before any overwrite.",
      },
    },
    required: ["path", "content"],
  },
  requiresApproval: true,

  getPreview(args: Record<string, unknown>): ToolPreview | undefined {
    return buildCreatePreview(
      (args.path as string) ?? "",
      (args.content as string) ?? "",
    );
  },

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const relativePath = args.path as string;
    const content = args.content as string;
    const overwrite = args.overwrite === true;

    const resolved = resolveOrRefuse(context, relativePath);
    if (!resolved) return refused(relativePath);

    try {
      let existing: string | undefined;
      try {
        existing = await fsp.readFile(resolved, "utf-8");
      } catch (err) {
        if (!isMissingFileError(err)) throw err;
      }
      const staged = context.stagedEdits;
      const stagedHas = Boolean(staged && staged.has(resolved));
      const stagedDeleted = Boolean(stagedHas && staged?.isDeleted(resolved));
      const effectiveExisting = stagedDeleted
        ? undefined
        : stagedHas
          ? (staged!.getCurrent(resolved) ?? existing ?? "")
          : existing;

      if (effectiveExisting !== undefined) {
        if (!overwrite) {
          return {
            success: false,
            output: `${relativePath} already exists. Set overwrite: true to replace it explicitly.`,
          };
        }
        const preview = buildEditPreview(
          effectiveExisting,
          content,
          relativePath,
        ) ?? {
          type: "diff" as const,
          content: `Old:\n${effectiveExisting}\nNew:\n${content}`,
          label: `Overwrite: ${relativePath}`,
        };
        const approved = await context.requestApproval(
          `Overwrite existing file ${relativePath}?`,
          { type: "diff", content: preview.content, label: preview.label },
        );
        if (!approved) {
          return {
            success: false,
            output: "Refused: overwrite was not approved.",
          };
        }
      }

      const canStage = Boolean(
        staged && typeof staged.stageCreate === "function",
      );
      if (canStage) {
        staged!.stageCreate(resolved, content, relativePath, existing);
      } else {
        await atomicWriteFile(resolved, content);
      }
      context.auditLog?.record("file_edit", `create:${relativePath}`);
      return {
        success: true,
        output: canStage
          ? `Staged ${effectiveExisting === undefined ? "create" : "overwrite"} for ${relativePath} (will apply when turn completes)`
          : effectiveExisting === undefined
            ? `Created ${relativePath}`
            : `Overwrote ${relativePath}`,
        metadata: { filesCreated: [relativePath] },
      };
    } catch (err) {
      return {
        success: false,
        output: `Failed to create ${relativePath}: ${errorMessage(err)}`,
      };
    }
  },
};

// ---------------------------------------------------------------------------
// delete_file
// ---------------------------------------------------------------------------

export const headlessDeleteFileTool: Tool = {
  name: "delete_file",
  description: "Delete a file from the workspace.",
  parameters: {
    type: "object",
    properties: {
      path: {
        type: "string",
        description: "File path relative to workspace root",
      },
    },
    required: ["path"],
  },
  requiresApproval: true,

  getPreview(args: Record<string, unknown>): ToolPreview | undefined {
    return buildDeletePreview((args.path as string) ?? "");
  },

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const relativePath = args.path as string;

    const resolved = resolveOrRefuse(context, relativePath);
    if (!resolved) return refused(relativePath);

    try {
      const stat = await fsp.stat(resolved).catch((err) => {
        if (isMissingFileError(err)) return null;
        throw err;
      });
      if (stat?.isDirectory()) {
        return {
          success: false,
          output: `Refused: "${relativePath}" is a directory. delete_file only removes files.`,
        };
      }
      const staged = context.stagedEdits;
      const canStage = Boolean(
        staged && typeof staged.stageDelete === "function",
      );
      let originalContent: string | undefined;
      let found = false;
      if (stat) {
        originalContent = await fsp.readFile(resolved, "utf-8");
        found = true;
      } else if (staged?.has(resolved) && !staged.isDeleted(resolved)) {
        originalContent = staged.getOriginal(resolved);
        found = true;
      }
      if (!found) {
        return {
          success: false,
          output: `Failed to delete ${relativePath}: file not found`,
        };
      }
      if (canStage) {
        staged!.stageDelete(resolved, originalContent, relativePath);
      } else {
        await fsp.unlink(resolved);
      }
      context.auditLog?.record("file_edit", `delete:${relativePath}`);
      return {
        success: true,
        output: canStage
          ? `Staged delete for ${relativePath} (will apply when turn completes)`
          : `Deleted ${relativePath}`,
        metadata: { filesDeleted: [relativePath] },
      };
    } catch (err) {
      return {
        success: false,
        output: `Failed to delete ${relativePath}: ${errorMessage(err)}`,
      };
    }
  },
};

// ---------------------------------------------------------------------------
// list_directory
// ---------------------------------------------------------------------------

export const headlessListDirectoryTool: Tool = {
  name: "list_directory",
  description:
    "List files and subdirectories at a given path. Returns entries with type indicators.",
  parameters: {
    type: "object",
    properties: {
      path: {
        type: "string",
        description:
          'Directory path relative to workspace root (use "." for root)',
      },
    },
    required: ["path"],
  },
  requiresApproval: false,

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const relativePath = args.path as string;

    const resolved = resolveOrRefuse(context, relativePath);
    if (!resolved) return refused(relativePath);

    try {
      const entries = await fsp.readdir(resolved, { withFileTypes: true });

      if (entries.length === 0) {
        return { success: true, output: `${relativePath} is empty` };
      }

      const formatted = entries
        .map((entry) =>
          isDirectoryEntry(resolved, entry) ? `${entry.name}/` : entry.name,
        )
        .sort()
        .join("\n");

      return { success: true, output: formatted };
    } catch (err) {
      return {
        success: false,
        output: `Could not list ${relativePath}: ${errorMessage(err)}`,
      };
    }
  },
};

// ---------------------------------------------------------------------------
// Shared workspace file walker (no symlink traversal)
// ---------------------------------------------------------------------------

/**
 * Walk regular files within `root` without following symlinks.
 *
 * Security policy: symlinks (both directory and file) are never followed
 * during recursive search so traversal cannot escape the canonical workspace
 * root or get trapped in symlink cycles. Canonical directory paths and a
 * directory budget provide defence-in-depth against filesystem races.
 */
async function walkWorkspaceFiles(
  root: string,
  abortSignal: AbortSignal,
  onFile: (fullPath: string, relPath: string) => Promise<boolean> | boolean,
): Promise<void> {
  if (!resolveCanonicalInWorkspace(root, root)) return;

  const visitedDirs = new Set<string>();
  const queue: string[] = [root];
  let dirsScanned = 0;

  while (queue.length > 0) {
    if (abortSignal.aborted) break;
    const dir = queue.pop()!;

    const realDir = resolveCanonicalInWorkspace(root, dir);
    if (!realDir || visitedDirs.has(realDir)) continue;
    visitedDirs.add(realDir);
    if (++dirsScanned > MAX_DIRS_SCANNED) break;

    let entries: fs.Dirent[];
    try {
      entries = await fsp.readdir(dir, { withFileTypes: true });
    } catch {
      continue; // unreadable or vanished dir — skip, don't fail the search
    }

    for (const entry of entries) {
      if (abortSignal.aborted) return;
      if (entry.isSymbolicLink()) continue;

      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (!SKIP_DIRS.has(entry.name)) queue.push(full);
        continue;
      }
      if (!entry.isFile()) continue;

      const rel = path.relative(root, full).split(path.sep).join("/");
      if (rel.startsWith("..") || path.isAbsolute(rel)) continue;

      const shouldContinue = await onFile(full, rel);
      if (!shouldContinue) return;
    }
  }
}

// ---------------------------------------------------------------------------
// grep_search
// ---------------------------------------------------------------------------

export const headlessGrepSearchTool: Tool = {
  name: "grep_search",
  description:
    "Fast regex search across the workspace using ripgrep. Returns file:line:match entries.",
  parameters: {
    type: "object",
    properties: {
      query: {
        type: "string",
        description: "Regex pattern to search for",
      },
      includePattern: {
        type: "string",
        description: 'Glob of files to include (e.g., "*.ts")',
      },
      excludePattern: {
        type: "string",
        description: 'Glob of files to exclude (e.g., "node_modules")',
      },
      caseSensitive: {
        type: "boolean",
        description: "Whether the search is case-sensitive (default: true)",
      },
      contextLines: {
        type: "number",
        description:
          "Optional number of surrounding context lines to include before and after each match (0..5).",
      },
    },
    required: ["query"],
  },
  requiresApproval: false,

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const query = args.query as string;
    if (!query) return { success: true, output: "No matches found" };

    let regex: RegExp;
    try {
      regex = new RegExp(query, args.caseSensitive === false ? "i" : "");
    } catch (err) {
      return {
        success: false,
        output: `Invalid regex: ${errorMessage(err)}`,
      };
    }

    const includeRe = args.includePattern
      ? globToRegExp(args.includePattern as string)
      : null;
    const excludeRe = args.excludePattern
      ? globToRegExp(args.excludePattern as string)
      : null;

    const root = context.workspaceRoot;
    const matches: string[] = [];
    let truncated = false;
    let scanned = 0;

    await walkWorkspaceFiles(root, context.abortSignal, async (full, rel) => {
      if (includeRe && !includeRe.test(rel)) return true;
      if (excludeRe && excludeRe.test(rel)) return true;
      if (++scanned > MAX_FILES_SCANNED) return false;

      let text: string;
      try {
        if (fs.statSync(full).size > MAX_GREP_FILE_BYTES) return true;
        text = await fsp.readFile(full, "utf-8");
      } catch {
        return true;
      }
      if (text.includes("\0")) return true; // binary

      const lines = text.split("\n");
      const ctxLines =
        typeof args.contextLines === "number" && args.contextLines > 0
          ? Math.min(5, Math.floor(args.contextLines))
          : 0;
      for (let i = 0; i < lines.length; i++) {
        if (regex.test(lines[i])) {
          if (ctxLines > 0) {
            const start = Math.max(0, i - ctxLines);
            const end = Math.min(lines.length - 1, i + ctxLines);
            for (let j = start; j <= end; j++) {
              const sep = j === i ? ":" : "-";
              matches.push(`${rel}${sep}${j + 1}${sep}${lines[j]}`);
            }
          } else {
            matches.push(`${rel}:${i + 1}:${lines[i]}`);
          }
          if (matches.length >= MAX_GREP_RESULTS) {
            truncated = true;
            return false;
          }
        }
      }
      return true;
    });

    if (matches.length === 0)
      return { success: true, output: "No matches found" };

    const joined = matches.join("\n");
    const capped =
      joined.length > MAX_GREP_BYTES
        ? joined.slice(0, MAX_GREP_BYTES) + "\n\n[truncated]"
        : joined;
    return {
      success: true,
      output: truncated ? `${capped}\n\n[truncated]` : capped,
    };
  },
};

// ---------------------------------------------------------------------------
// file_search
// ---------------------------------------------------------------------------

export const headlessFileSearchTool: Tool = {
  name: "file_search",
  description:
    "Search for files by name or glob pattern (fuzzy/substring or glob match). Returns matching file paths.",
  parameters: {
    type: "object",
    properties: {
      query: {
        type: "string",
        description: "Partial file name or glob pattern to search for",
      },
      limit: {
        type: "number",
        description:
          "Optional maximum number of results to return (default 10, max 50)",
      },
    },
    required: ["query"],
  },
  requiresApproval: false,

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const query = String(args.query ?? "").trim();
    if (!query) {
      return { success: true, output: "No files found for empty query" };
    }

    const maxResults =
      typeof args.limit === "number" && args.limit > 0
        ? Math.min(50, Math.floor(args.limit))
        : MAX_FILE_SEARCH_RESULTS;
    const isGlob = /[*?]/.test(query);
    const globRe = isGlob ? globToRegExp(query) : null;
    const needle = query.toLowerCase();
    const root = context.workspaceRoot;
    const found: string[] = [];
    let scanned = 0;

    await walkWorkspaceFiles(root, context.abortSignal, (_full, rel) => {
      if (++scanned > MAX_FILES_SCANNED) return false;
      const matched = globRe
        ? globRe.test(rel)
        : rel.toLowerCase().includes(needle);
      if (matched) {
        found.push(rel);
        if (found.length >= maxResults) return false;
      }
      return true;
    });

    if (found.length === 0) {
      return { success: true, output: `No files found matching "${query}"` };
    }
    return { success: true, output: found.join("\n") };
  },
};

export const headlessApplyHunksTool: Tool = {
  name: "apply_hunks",
  description:
    "Apply multiple exact search-and-replace hunks atomically. All hunks must match uniquely or none are applied.",
  parameters: {
    type: "object",
    properties: {
      hunks: {
        type: "array",
        description: "Ordered list of {path, old_content, new_content} objects",
        items: { type: "object" },
      },
    },
    required: ["hunks"],
  },
  requiresApproval: true,
  mutationPaths: (args) =>
    (Array.isArray(args.hunks) ? (args.hunks as FileHunk[]) : [])
      .map((h) => h.path)
      .filter((p) => typeof p === "string"),

  getPreview(args: Record<string, unknown>): ToolPreview | undefined {
    const hunks = args.hunks as FileHunk[] | undefined;
    return hunks ? buildMultiHunkEditPreview(hunks) : undefined;
  },

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const hunks = (args.hunks as FileHunk[] | undefined) ?? [];
    const result = await applyFileHunks(hunks, context, (absolute) =>
      fsp.readFile(absolute, "utf-8"),
    );
    if (!result.ok) return { success: false, output: result.output };
    context.auditLog?.record(
      "file_edit",
      `apply_hunks:${result.paths.join(",")}`,
    );
    return {
      success: true,
      output: `Applied ${hunks.length} hunk(s) across ${result.paths.length} file(s): ${result.paths.join(", ")}`,
      metadata: {
        filesModified: result.paths,
        ...(result.diffs.length === 1 ? { fileEditDiff: result.diffs[0] } : {}),
      },
    };
  },
};

/** Fs/search tools implemented against Node `fs`. */
export const headlessFsTools: Tool[] = [
  headlessReadFileTool,
  headlessEditFileTool,
  headlessApplyHunksTool,
  headlessCreateFileTool,
  headlessDeleteFileTool,
  headlessListDirectoryTool,
  headlessGrepSearchTool,
  headlessFileSearchTool,
];
