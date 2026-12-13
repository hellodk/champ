import * as vscode from "vscode";
import * as fsp from "fs/promises";
import type {
  Tool,
  ToolResult,
  ToolExecutionContext,
  ToolPreview,
} from "./types";
import { applyFileHunks, type FileHunk } from "./apply-file-hunks";
import { buildMultiHunkEditPreview } from "../utils/edit-match";

export const applyHunksTool: Tool = {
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
    (Array.isArray(args.hunks) ? args.hunks : [])
      .map((h) => (h as FileHunk).path)
      .filter((p) => typeof p === "string"),

  getPreview(args: Record<string, unknown>): ToolPreview | undefined {
    const hunks = args.hunks as FileHunk[] | undefined;
    return hunks ? buildMultiHunkEditPreview(hunks) : undefined;
  },

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const hunks = args.hunks as FileHunk[] | undefined;
    const result = await applyFileHunks(
      hunks ?? [],
      context,
      async (absolute) => {
        try {
          const uri = vscode.Uri.file(absolute);
          const doc = await vscode.workspace.openTextDocument(uri);
          return doc.getText();
        } catch {
          return fsp.readFile(absolute, "utf-8");
        }
      },
    );
    if (!result.ok) return { success: false, output: result.output };
    context.auditLog?.record(
      "file_edit",
      `apply_hunks:${result.paths.join(",")}`,
    );
    return {
      success: true,
      output: `Applied ${hunks?.length ?? 0} hunk(s) across ${result.paths.length} file(s): ${result.paths.join(", ")}`,
      metadata: {
        filesModified: result.paths,
        ...(result.diffs.length === 1 ? { fileEditDiff: result.diffs[0] } : {}),
      },
    };
  },
};
