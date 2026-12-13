/**
 * Pure per-family field renderers for typed TUI tool cards (#358).
 *
 * Each renderer reads strictly from structured `ToolRecord` + optional
 * `ToolPreview` objects — never by parsing presentation strings.
 */
import type { ToolPreview } from "../../tools/types";
import { buildEditPreview } from "../../utils/edit-match";
import type { ActivityCategory } from "../activity";
import { redactToolText, type ToolRecord } from "../tool-events";
import { capRedacted, firstArgString, type ToolRendererField } from "./shared";

export interface FamilyRenderContext {
  record: ToolRecord;
  args: Record<string, unknown> | null;
  preview?: ToolPreview;
  maxOutputChars: number;
  testsSummaryLabel?: string;
}

export type FamilyFieldRenderer = (
  ctx: FamilyRenderContext,
) => ToolRendererField[];

export function renderFileReadFields(
  ctx: FamilyRenderContext,
): ToolRendererField[] {
  const fields: ToolRendererField[] = [];
  const filePath =
    firstArgString(ctx.args, [
      "path",
      "file_path",
      "filePath",
      "target_file",
      "directory",
    ]) ??
    (ctx.preview?.targetPaths?.[0]
      ? redactToolText(ctx.preview.targetPaths[0])
      : undefined);
  if (filePath) fields.push({ label: "target", value: filePath });
  return fields;
}

export function renderFileEditFields(
  ctx: FamilyRenderContext,
): ToolRendererField[] {
  const fields: ToolRendererField[] = [];
  const result = ctx.record.result;
  const filePath =
    redactToolText(result?.fileEditDiff?.path ?? "") ||
    firstArgString(ctx.args, [
      "path",
      "file_path",
      "filePath",
      "target_file",
    ]) ||
    (ctx.preview?.targetPaths?.[0]
      ? redactToolText(ctx.preview.targetPaths[0])
      : undefined);
  if (filePath) fields.push({ label: "file", value: filePath });
  if (result?.fileEditDiff) {
    const diffPreview = buildEditPreview(
      result.fileEditDiff.oldContent,
      result.fileEditDiff.newContent,
      result.fileEditDiff.path,
    );
    fields.push({
      label: "diff",
      value: capRedacted(
        diffPreview?.content ?? "(no textual change)",
        ctx.maxOutputChars,
      ),
    });
  } else if (ctx.preview?.type === "diff" && ctx.preview.content.trim()) {
    fields.push({
      label: "diff",
      value: capRedacted(ctx.preview.content, ctx.maxOutputChars),
    });
  }
  return fields;
}

export function renderSearchFields(
  ctx: FamilyRenderContext,
): ToolRendererField[] {
  const fields: ToolRendererField[] = [];
  const query = firstArgString(ctx.args, [
    "query",
    "pattern",
    "Query",
    "Pattern",
  ]);
  const scope = firstArgString(ctx.args, [
    "path",
    "SearchPath",
    "directory",
    "glob",
  ]);
  if (query) fields.push({ label: "query", value: query });
  if (scope) fields.push({ label: "scope", value: scope });
  return fields;
}

export function renderShellFields(
  ctx: FamilyRenderContext,
): ToolRendererField[] {
  const fields: ToolRendererField[] = [];
  const cmd =
    firstArgString(ctx.args, ["command", "cmd", "CommandLine", "script"]) ??
    (ctx.preview?.type === "command" && ctx.preview.content.trim()
      ? redactToolText(ctx.preview.content.trim())
      : undefined);
  if (cmd) fields.push({ label: "command", value: cmd });
  if (ctx.record.start.args.trim()) {
    fields.push({
      label: "arguments",
      value: capRedacted(ctx.record.start.args, 320),
    });
  }
  return fields;
}

export function renderTestFields(
  ctx: FamilyRenderContext,
): ToolRendererField[] {
  const fields: ToolRendererField[] = [];
  if (ctx.testsSummaryLabel) {
    fields.push({ label: "outcome", value: ctx.testsSummaryLabel });
  }
  const suite = firstArgString(ctx.args, ["command", "test", "suite", "path"]);
  if (suite) fields.push({ label: "target", value: suite });
  return fields;
}

export function renderGitFields(ctx: FamilyRenderContext): ToolRendererField[] {
  const fields: ToolRendererField[] = [];
  const sub = firstArgString(ctx.args, [
    "subcommand",
    "action",
    "command",
    "args",
  ]);
  if (sub) fields.push({ label: "git", value: sub });
  return fields;
}

export function renderDelegateFields(
  ctx: FamilyRenderContext,
): ToolRendererField[] {
  const fields: ToolRendererField[] = [];
  const role = firstArgString(ctx.args, ["role", "Role", "agent", "TypeName"]);
  const task = firstArgString(ctx.args, [
    "task",
    "prompt",
    "Prompt",
    "description",
  ]);
  if (role) fields.push({ label: "agent", value: role });
  if (task) fields.push({ label: "task", value: capRedacted(task, 240) });
  return fields;
}

export function renderMcpFields(ctx: FamilyRenderContext): ToolRendererField[] {
  const fields: ToolRendererField[] = [];
  const mcpParts = ctx.record.start.name
    .replace(/^mcp[_.-]/, "")
    .split(/[_.-]/);
  const server = firstArgString(ctx.args, ["server"]) ?? (mcpParts[0] || "mcp");
  fields.push({ label: "server", value: server });
  if (ctx.record.start.args.trim()) {
    fields.push({
      label: "arguments",
      value: capRedacted(ctx.record.start.args, 320),
    });
  }
  return fields;
}

export function renderFallbackFields(
  ctx: FamilyRenderContext,
): ToolRendererField[] {
  const fields: ToolRendererField[] = [];
  if (ctx.record.start.args.trim()) {
    fields.push({
      label: "arguments",
      value: capRedacted(ctx.record.start.args, 320),
    });
  }
  return fields;
}

export const FAMILY_FIELD_RENDERERS: Record<
  ActivityCategory,
  FamilyFieldRenderer
> = {
  read: renderFileReadFields,
  edit: renderFileEditFields,
  search: renderSearchFields,
  command: renderShellFields,
  test: renderTestFields,
  git: renderGitFields,
  delegate: renderDelegateFields,
  mcp: renderMcpFields,
  web: renderFallbackFields,
  thinking: renderFallbackFields,
  other: renderFallbackFields,
};
