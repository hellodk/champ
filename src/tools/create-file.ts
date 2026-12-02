/**
 * create_file tool: creates a new file with given content.
 *
 * Requires approval since it's a destructive operation. Intermediate
 * directories are created automatically.
 */
import * as vscode from "vscode";
import * as path from "path";
import * as fs from "fs";
import type {
  Tool,
  ToolResult,
  ToolExecutionContext,
  ToolPreview,
} from "./types";
import { resolveInWorkspace } from "../utils/workspace-path";
import { buildCreatePreview } from "../utils/edit-match";

const MAX_FILE_SIZE_BYTES = 10 * 1024 * 1024; // 10 MB

export const createFileTool: Tool = {
  name: "create_file",
  description:
    "Create a new file with the given content. Parent directories are created if needed. Fails if the file already exists unless overwrite is true.",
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
          "Whether to overwrite if the file already exists (default: false)",
      },
    },
    required: ["path", "content"],
  },
  requiresApproval: true,
  mutationPaths: (args) => (typeof args.path === "string" ? [args.path] : []),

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

    if (typeof content !== "string") {
      return {
        success: false,
        output: 'Failed: "content" must be a string.',
      };
    }

    if (Buffer.byteLength(content, "utf-8") > MAX_FILE_SIZE_BYTES) {
      return {
        success: false,
        output: `Refused: Content size (${Buffer.byteLength(content, "utf-8")} bytes) exceeds the 10MB limit.`,
      };
    }

    const resolved = resolveInWorkspace(context.workspaceRoot, relativePath);
    if (!resolved) {
      return {
        success: false,
        output: `Refused: "${relativePath}" is outside workspace`,
      };
    }

    // Protection against unintended overwrite. In staging mode, the staged
    // state of the file is authoritative: a staged delete means the path is
    // free, while a staged create/edit means it is occupied this turn.
    let fileExists = false;
    let originalContent: string | undefined;
    try {
      originalContent = await fs.promises.readFile(resolved, "utf-8");
      fileExists = true;
    } catch {
      try {
        fileExists = fs.existsSync(resolved);
      } catch {
        fileExists = false;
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
    if (stagedDeleted) fileExists = false;
    if (stagedPresent) fileExists = true;

    if (fileExists && !overwrite) {
      return {
        success: false,
        output: `Refused: File "${relativePath}" already exists. Set overwrite: true if you intended to replace it.`,
      };
    }

    try {
      if (staged && typeof staged.stageCreate === "function") {
        // One transaction: buffer the creation until the turn's flush.
        staged.stageCreate(resolved, content, relativePath, originalContent);
      } else {
        const uri = vscode.Uri.file(resolved);
        // Ensure parent directory exists.
        const parent = path.dirname(resolved);
        try {
          await vscode.workspace.fs.createDirectory(vscode.Uri.file(parent));
        } catch {
          // Directory might already exist; ignore.
        }

        await vscode.workspace.fs.writeFile(
          uri,
          new TextEncoder().encode(content),
        );
      }

      context.auditLog?.record("file_edit", `create:${relativePath}`);
      return {
        success: true,
        output: staged?.stageCreate
          ? `Staged create for ${relativePath} (will write when turn completes)`
          : `Created ${relativePath}`,
        metadata: { filesCreated: [relativePath] },
      };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      return {
        success: false,
        output: `Failed to create ${relativePath}: ${message}`,
      };
    }
  },
};
