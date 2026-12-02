/**
 * delete_file tool: deletes a file from the workspace.
 *
 * Always requires approval. Only deletes files (not directories) to
 * keep the blast radius small. When a staging buffer is present the deletion
 * is staged with the file's original content so the whole turn can be
 * verified and flushed atomically.
 */
import * as vscode from "vscode";
import * as fs from "fs/promises";
import type {
  Tool,
  ToolResult,
  ToolExecutionContext,
  ToolPreview,
} from "./types";
import { resolveInWorkspace } from "../utils/workspace-path";
import { buildDeletePreview } from "../utils/edit-match";

export const deleteFileTool: Tool = {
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
  mutationPaths: (args) => (typeof args.path === "string" ? [args.path] : []),

  getPreview(args: Record<string, unknown>): ToolPreview | undefined {
    return buildDeletePreview((args.path as string) ?? "");
  },

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const relativePath = args.path as string;

    const resolved = resolveInWorkspace(context.workspaceRoot, relativePath);
    if (!resolved) {
      return {
        success: false,
        output: `Refused: "${relativePath}" is outside workspace`,
      };
    }

    const staged = context.stagedEdits;
    const canStage = Boolean(
      staged && typeof staged.stageDelete === "function",
    );
    const alreadyStagedDeleted = Boolean(
      canStage &&
      staged?.has(resolved) &&
      typeof staged.isDeleted === "function" &&
      staged.isDeleted(resolved),
    );
    if (alreadyStagedDeleted) {
      return {
        success: true,
        output: `${relativePath} is already staged for deletion`,
        metadata: { filesDeleted: [relativePath] },
      };
    }

    let originalContent: string | undefined;
    if (canStage) {
      let found = false;
      try {
        originalContent = await fs.readFile(resolved, "utf-8");
        found = true;
      } catch {
        // A file created earlier in this turn has no disk content yet, but
        // its staged entry still records that it did not exist on disk.
        if (staged?.has(resolved)) {
          originalContent = staged.getOriginal(resolved);
          found = true;
        }
      }

      if (!found) {
        return {
          success: false,
          output: `Failed to delete ${relativePath}: file not found`,
        };
      }
    }

    try {
      if (canStage) {
        staged!.stageDelete(resolved, originalContent, relativePath);
      } else {
        await vscode.workspace.fs.delete(vscode.Uri.file(resolved), {
          useTrash: false,
        });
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
      const message = err instanceof Error ? err.message : String(err);
      return {
        success: false,
        output: `Failed to delete ${relativePath}: ${message}`,
      };
    }
  },
};
