/**
 * Shared types and redaction/clamping helpers for typed TUI tool renderers (#358).
 */
import type { ToolPreview } from "../../tools/types";
import type { ActivityCategory } from "../activity";
import { redactToolText, type ToolRecord } from "../tool-events";

export interface ToolRendererField {
  label: string;
  value: string;
}

export type ToolRendererStatus = "running" | "done" | "failed" | "interrupted";

export interface RenderedToolCardData {
  category: ActivityCategory;
  title: string;
  toolName: string;
  target: string;
  status: ToolRendererStatus;
  statusLabel: string;
  durationLabel?: string;
  approvalLabel?: string;
  exitCode?: number;
  testsSummaryLabel?: string;
  fields: ToolRendererField[];
  outputPreview?: string;
}

export interface ToolRendererInput {
  record: ToolRecord;
  preview?: ToolPreview;
  maxOutputChars?: number;
}

export function parseToolArgs(
  argsJson: string,
): Record<string, unknown> | null {
  if (!argsJson.trim()) return null;
  try {
    const parsed: unknown = JSON.parse(argsJson);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
  } catch {
    // Partial or non-JSON arguments fall back cleanly.
  }
  return null;
}

export function capRedacted(text: string, maxChars: number): string {
  const safe = redactToolText(text.trim());
  if (!safe) return "";
  if (maxChars <= 0 || safe.length <= maxChars) return safe;
  const hidden = safe.length - maxChars;
  return `${safe.slice(0, maxChars)}\n… (+${hidden} chars truncated)`;
}

export function firstArgString(
  obj: Record<string, unknown> | null,
  keys: readonly string[],
): string | undefined {
  if (!obj) return undefined;
  for (const key of keys) {
    const value = obj[key];
    if (typeof value === "string" && value.trim()) {
      return redactToolText(value.trim());
    }
  }
  return undefined;
}

export function resolveToolStatus(record: ToolRecord): ToolRendererStatus {
  const result = record.result;
  if (!result) return "running";
  if (result.error && /abort|interrupt|cancel/i.test(result.error)) {
    return "interrupted";
  }
  return result.success ? "done" : "failed";
}

export function resolveStatusLabel(
  category: ActivityCategory,
  status: ToolRendererStatus,
  record: ToolRecord,
): string {
  if (status === "running" || status === "interrupted") return status;
  if (category === "test" && record.result?.testsSummary) {
    return record.result.testsSummary.failed > 0 ? "failed" : "passed";
  }
  return status;
}
