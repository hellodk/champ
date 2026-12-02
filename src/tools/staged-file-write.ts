/**
 * Shared transactional file-write helper for generator tools (`generate_doc`,
 * `generate_diagram`). Mirrors `create_file` / `edit_file`:
 *   1. Resolve and validate realpath inside workspaceRoot.
 *   2. Capture original disk state (and respect turn-local StagedEdits).
 *   3. Enforce explicit `overwrite` when target already exists.
 *   4. Stage into `context.stagedEdits` when active, or verify unchanged disk
 *      state immediately before writing atomically.
 *   5. Return consistent diff/audit metadata.
 */
import * as fs from "fs/promises";
import * as path from "path";
import type { ToolExecutionContext, ToolPreview, ToolResult } from "./types";
import { resolveInWorkspace } from "../utils/workspace-path";
import { atomicWriteFile } from "../utils/atomic-write";
import { splitIntoHunks } from "../utils/diff-utils";

export interface TransactionalWriteInput {
  toolName: string;
  filename: string;
  content: string;
  overwrite: boolean;
  successLabel: string;
  context: ToolExecutionContext;
}

export function buildGeneratedFilePreview(
  label: string,
  content: string,
): ToolPreview {
  const lines = content
    .split("\n")
    .slice(0, 30)
    .map((line) => `+${line}`);
  if (content.split("\n").length > 30) {
    lines.push("… (truncated)");
  }
  return {
    type: "diff",
    label,
    content: lines.join("\n"),
  };
}

export async function writeGeneratedWorkspaceFile(
  input: TransactionalWriteInput,
): Promise<ToolResult> {
  const { toolName, filename, content, overwrite, successLabel, context } =
    input;

  if (!context.workspaceRoot || context.workspaceRoot.trim() === "") {
    return {
      success: false,
      output:
        "No workspace folder is open. Open a folder in VS Code first before writing files.",
    };
  }

  const resolved =
    typeof filename === "string" && filename.trim() !== ""
      ? resolveInWorkspace(context.workspaceRoot, filename)
      : null;
  if (!resolved || resolved === path.resolve(context.workspaceRoot)) {
    return {
      success: false,
      output: `Path "${filename}" is outside the workspace — not allowed.`,
    };
  }

  const relativePath = path
    .relative(path.resolve(context.workspaceRoot), resolved)
    .split(path.sep)
    .join("/");

  let originalContent: string | undefined;
  let existedOnDisk = false;
  try {
    originalContent = await fs.readFile(resolved, "utf-8");
    existedOnDisk = true;
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    if (code !== "ENOENT") {
      return {
        success: false,
        output: `${toolName}: unable to read existing "${filename}": ${err instanceof Error ? err.message : String(err)}`,
      };
    }
  }

  const staged = context.stagedEdits;
  const stagedHas = Boolean(
    staged && typeof staged.has === "function" && staged.has(resolved),
  );
  const stagedDeleted = Boolean(
    stagedHas &&
    typeof staged?.isDeleted === "function" &&
    staged.isDeleted(resolved),
  );
  const stagedPresent = stagedHas && !stagedDeleted;

  const effectiveExists = stagedDeleted
    ? false
    : stagedPresent
      ? true
      : existedOnDisk;
  const priorContent = stagedPresent
    ? (staged!.getCurrent(resolved) ?? "")
    : (originalContent ?? "");

  if (effectiveExists && !overwrite) {
    return {
      success: false,
      output: `Refused: File "${filename}" already exists. Set overwrite: true if you intended to replace it.`,
    };
  }

  if (staged && typeof staged.stageCreate === "function") {
    staged.stageCreate(resolved, content, relativePath, originalContent);
    context.auditLog?.record("file_edit", `${toolName}:${relativePath}`);
    context.reportProgress(`Staged ${successLabel.toLowerCase()} ${filename}`);
    return {
      success: true,
      output: `Staged ${successLabel.toLowerCase()} for ${filename} (will write when turn completes)`,
      metadata: {
        ...(effectiveExists
          ? { filesModified: [resolved] }
          : { filesCreated: [resolved] }),
        fileEditDiff: {
          path: relativePath,
          oldContent: priorContent,
          newContent: content,
        },
      },
    };
  }

  // Direct write path (when no turn StagedEdits buffer is active): verify the
  // disk state did not change unexpectedly between read and write.
  let currentDisk: string | undefined;
  try {
    currentDisk = await fs.readFile(resolved, "utf-8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "ENOENT") {
      return {
        success: false,
        output: `${toolName}: failed pre-write check for ${filename}: ${err instanceof Error ? err.message : String(err)}`,
      };
    }
  }
  if (currentDisk !== originalContent) {
    return {
      success: false,
      output: `Refused: "${filename}" changed on disk before write; aborting to avoid overwriting concurrent edits.`,
    };
  }

  await atomicWriteFile(resolved, content);
  try {
    await fs.access(resolved);
  } catch {
    return {
      success: false,
      output: `${toolName}: file write appeared to succeed but ${filename} is not readable. Check disk space and permissions.`,
    };
  }

  if (effectiveExists) {
    const hunks = splitIntoHunks(priorContent, content);
    void hunks;
  }
  context.editReviewTracker?.record({
    path: relativePath,
    oldContent: priorContent,
    newContent: content,
  });
  context.auditLog?.record("file_edit", `${toolName}:${relativePath}`);
  context.reportProgress(`${successLabel} written to ${filename}`);

  return {
    success: true,
    output: `${successLabel} written to ${filename}`,
    metadata: {
      ...(effectiveExists
        ? { filesModified: [resolved] }
        : { filesCreated: [resolved] }),
      fileEditDiff: {
        path: relativePath,
        oldContent: priorContent,
        newContent: content,
      },
    },
  };
}
