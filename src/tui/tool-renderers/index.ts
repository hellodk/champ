/**
 * Typed tool-renderer registry and detail-line adapter (#358).
 */
import type { ToolPreview } from "../../tools/types";
import {
  categorizeTool,
  extractToolTarget,
  formatCompactDuration,
  type ActivityCategory,
} from "../activity";
import {
  redactToolText,
  type ToolDetailLine,
  type ToolRecord,
} from "../tool-events";
import { FAMILY_FIELD_RENDERERS } from "./families";
import {
  capRedacted,
  parseToolArgs,
  resolveStatusLabel,
  resolveToolStatus,
  type RenderedToolCardData,
  type ToolRendererInput,
} from "./shared";

export type {
  RenderedToolCardData,
  ToolRendererField,
  ToolRendererInput,
  ToolRendererStatus,
} from "./shared";
export * from "./families";

const CATEGORY_TITLES: Record<ActivityCategory, string> = {
  read: "File Read",
  edit: "File Edit",
  search: "Search",
  command: "Command",
  test: "Tests",
  git: "Git",
  delegate: "Delegation",
  mcp: "MCP Tool",
  web: "Web",
  thinking: "Reasoning",
  other: "Tool",
};

/**
 * Build typed card metadata and bounded, redacted fields from a `ToolRecord`
 * and optional `ToolPreview`.
 */
export function renderToolCardData({
  record,
  preview,
  maxOutputChars = 800,
}: ToolRendererInput): RenderedToolCardData {
  const category = categorizeTool(record.start.name);
  const title =
    category === "edit" &&
    (record.start.name === "write_file" || record.start.name === "create_file")
      ? "File Write"
      : CATEGORY_TITLES[category];
  const args = parseToolArgs(record.start.args);
  const target = redactToolText(
    extractToolTarget(record.start.name, record.start.args, 80),
  );
  const result = record.result;
  const status = resolveToolStatus(record);
  const statusLabel = resolveStatusLabel(category, status, record);
  const durationLabel =
    result?.durationMs !== undefined
      ? formatCompactDuration(result.durationMs)
      : undefined;
  const testsSummaryLabel = result?.testsSummary
    ? `${result.testsSummary.passed} passed · ${result.testsSummary.failed} failed · ${result.testsSummary.skipped} skipped`
    : undefined;

  const renderer = FAMILY_FIELD_RENDERERS[category];
  const fields = renderer({
    record,
    args,
    preview,
    maxOutputChars,
    testsSummaryLabel,
  });

  if (result?.exitCode !== undefined) {
    fields.push({ label: "exit code", value: String(result.exitCode) });
  }
  if (result?.stderr) {
    fields.push({
      label: "stderr",
      value: capRedacted(result.stderr, maxOutputChars),
    });
  }
  if (result?.error) {
    fields.push({
      label: "error",
      value: capRedacted(result.error, maxOutputChars),
    });
  }
  if (result?.approval) {
    fields.push({ label: "approval", value: result.approval });
  }

  const rawOutput = result?.output
    ? capRedacted(result.output, maxOutputChars)
    : "";

  return {
    category,
    title,
    toolName: record.start.name,
    target,
    status,
    statusLabel,
    durationLabel,
    approvalLabel: result?.approval,
    exitCode: result?.exitCode,
    testsSummaryLabel,
    fields,
    outputPreview: rawOutput || (result ? undefined : "(pending)"),
  };
}

/**
 * Convert a `ToolRecord` (and optional `ToolPreview`) into flat detail lines
 * for transcript expansion (`Ctrl-E` / high verbosity).
 */
export function renderToolDetailLines(
  record: ToolRecord,
  options?: { preview?: ToolPreview; maxFieldChars?: number },
): ToolDetailLine[] {
  const maxFieldChars = options?.maxFieldChars ?? 1200;
  const card = renderToolCardData({
    record,
    preview: options?.preview,
    maxOutputChars: maxFieldChars,
  });
  const lines: ToolDetailLine[] = [
    ...card.fields.map((field) => ({ label: field.label, value: field.value })),
  ];
  if (card.outputPreview) {
    lines.push({ label: "output", value: card.outputPreview });
  }
  if (card.durationLabel) {
    lines.push({ label: "duration", value: card.durationLabel });
  }
  if (card.approvalLabel) {
    lines.push({ label: "approval", value: card.approvalLabel });
  }
  return lines;
}
