/**
 * Structured tool events retained by the TUI.
 *
 * The transcript shows a short summary, but the full redacted event stays in
 * session state so Ctrl-E can show what was actually read, written or run.
 */
import { buildEditPreview } from "../utils/edit-match";
import { stringCellWidth, truncateCells } from "./display-width";

export interface ToolStartEvent {
  id: string;
  name: string;
  args: string;
  startedAt?: string;
}

export interface ToolResultEvent {
  id: string;
  name: string;
  output: string;
  success: boolean;
  stderr?: string;
  exitCode?: number;
  durationMs?: number;
  approval?: "approved" | "denied" | "auto";
  error?: string;
  fileEditDiff?: { path: string; oldContent: string; newContent: string };
  testsSummary?: { passed: number; failed: number; skipped: number };
}

export interface ToolRecord {
  start: ToolStartEvent;
  result?: ToolResultEvent;
}

export interface ToolDetailLine {
  label: string;
  value: string;
}

const REDACTIONS: ReadonlyArray<[RegExp, string]> = [
  [/\bsk-[A-Za-z0-9_-]{8,}/g, "[redacted]"],
  [/\bBearer\s+[A-Za-z0-9._~+/=-]{6,}/gi, "Bearer [redacted]"],
  [/\b([a-z][a-z0-9+.-]*:\/\/)[^\s/@:]+:[^\s/@]+@/gi, "$1[redacted]@"],
  [
    /\b((?:[A-Za-z_][A-Za-z0-9_]*_)?(?:TOKEN|SECRET|PASSWORD|KEY|API[_-]?KEY)|api[_-]?key)\b\s*[:=]\s*(?:"[^"]*"|'[^']*'|[^\s,}]+)/gi,
    "$1: [redacted]",
  ],
  [
    /(["'][^"']*(?:token|secret|password|passwd|api[_-]?key|private[_-]?key|credential|authorization)[^"']*["']\s*:\s*)("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^,\s}\]]+)/gi,
    '$1"[redacted]"',
  ],
];

function redactInlineToolText(text: string): string {
  return REDACTIONS.reduce(
    (value, [pattern, replacement]) => value.replace(pattern, replacement),
    text,
  );
}

const SECRET_JSON_KEY = /(?:api.?key|access.?token|refresh.?token|password|passwd|secret|credential|authorization|bearer|private.?key)/i;
function redactJsonSecrets(value: unknown, key = ""): unknown {
  if (SECRET_JSON_KEY.test(key)) return value === undefined || value === null || value === "" ? value : "[redacted]";
  if (Array.isArray(value)) return value.map((item) => redactJsonSecrets(item));
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([name, child]) => [name, redactJsonSecrets(child, name)]));
  }
  return typeof value === "string" ? redactInlineToolText(value) : value;
}

export function redactToolText(text: string): string {
  const trimmed = text.trim();
  if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
    try { return JSON.stringify(redactJsonSecrets(JSON.parse(text))); } catch { /* retain bounded textual redaction for non-JSON output */ }
  }
  return redactInlineToolText(text);
}

function flatten(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

function truncate(text: string, width: number): string {
  const flat = flatten(text);
  if (width <= 0) return "";
  return truncateCells(flat, width);
}

export function toolSummary(record: ToolRecord, width: number): string {
  const prefix = `${record.start.name}${record.result?.output ? " → " : ""}`;
  const firstLine = record.result?.output.trim().split("\n")[0] ?? "";
  const safeFirstLine = redactToolText(firstLine);
  const summary = `${prefix}${truncate(safeFirstLine, Math.max(0, width - stringCellWidth(prefix)))}`;
  return truncate(redactToolText(summary), width);
}

function capDetailValue(value: string, maxChars?: number): string {
  if (!maxChars || maxChars <= 0 || value.length <= maxChars) return value;
  const hidden = value.length - maxChars;
  return `${value.slice(0, maxChars)}\n… (+${hidden} chars truncated)`;
}

export function toolDetailLines(
  record: ToolRecord,
  maxFieldChars?: number,
): ToolDetailLine[] {
  const lines: ToolDetailLine[] = [
    { label: "tool", value: record.start.name },
    {
      label: "arguments",
      value: capDetailValue(redactToolText(record.start.args), maxFieldChars),
    },
    {
      label: "output",
      value: record.result
        ? capDetailValue(redactToolText(record.result.output), maxFieldChars)
        : "(pending)",
    },
  ];
  const result = record.result;
  if (!result) return lines;
  if (result.stderr) {
    lines.push({
      label: "stderr",
      value: capDetailValue(redactToolText(result.stderr), maxFieldChars),
    });
  }
  lines.push({ label: "exit code", value: String(result.exitCode ?? "-") });
  lines.push({
    label: "duration",
    value: result.durationMs === undefined ? "-" : `${result.durationMs}ms`,
  });
  lines.push({ label: "approval", value: result.approval ?? "auto" });
  if (result.error) {
    lines.push({
      label: "error",
      value: capDetailValue(redactToolText(result.error), maxFieldChars),
    });
  }
  if (result.fileEditDiff) {
    lines.push({
      label: "file",
      value: redactToolText(result.fileEditDiff.path),
    });
    const preview = buildEditPreview(
      result.fileEditDiff.oldContent,
      result.fileEditDiff.newContent,
      result.fileEditDiff.path,
    );
    lines.push({
      label: "diff",
      value: capDetailValue(
        redactToolText(preview?.content ?? "(no textual change)"),
        maxFieldChars,
      ),
    });
  }
  return lines;
}
