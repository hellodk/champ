import { useState } from "preact/hooks";
export interface ToolActivityCardProps { toolName: string; args: Record<string, unknown>; result?: string; success?: boolean; onCopy?: (text: string) => void; onOpenFile?: (path: string) => void }
const SECRET_KEY = /(?:api.?key|access.?token|refresh.?token|password|passwd|secret|credential|authorization|bearer|private.?key)/i;
function redactInlineText(value: string): string {
  return value
    .replace(/\bsk-[A-Za-z0-9_-]{8,}/g, "[redacted]")
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]{6,}/gi, "Bearer [redacted]")
    .replace(/\b([A-Za-z_][A-Za-z0-9_]*(?:TOKEN|SECRET|PASSWORD|KEY|API_KEY))\b\s*[:=]\s*(?:"[^"]*"|'[^']*'|[^\s,}]+)/gi, "$1=[redacted]")
    .replace(/(["'][^"']*(?:token|secret|password|passwd|api[_-]?key|private[_-]?key|credential|authorization)[^"']*["']\s*:\s*)("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^,\s}\]]+)/gi, '$1"[redacted]"')
    .replace(/(https?:\/\/)[^\s/@:]+:[^\s/@]+@/gi, "$1[redacted]@");
}
function sanitizeJsonValue(value: unknown, key = ""): unknown {
  if (SECRET_KEY.test(key)) return value === undefined || value === null || value === "" ? value : "[redacted]";
  if (Array.isArray(value)) return value.map(item => sanitizeJsonValue(item));
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([name, child]) => [name, sanitizeJsonValue(child, name)]));
  return typeof value === "string" ? redactInlineText(value) : value;
}
function redactText(value: string): string {
  const trimmed = value.trim();
  if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
    try { return JSON.stringify(sanitizeJsonValue(JSON.parse(value))); } catch { /* fall back to text redaction */ }
  }
  return redactInlineText(value);
}
function sanitize(value: unknown, key = ""): unknown {
  if (SECRET_KEY.test(key)) return value === undefined || value === null || value === "" ? value : "[redacted]";
  if (typeof value === "string") return redactText(value);
  if (Array.isArray(value)) return value.map(item => sanitize(item));
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([name, child]) => [name, sanitize(child, name)]));
  return value;
}
function bounded(value: string, limit = 12000): string {
  const safe = redactText(value);
  return safe.length <= limit ? safe : `${safe.slice(0, limit)}\n… (${safe.length - limit} characters omitted)`;
}
function summary(toolName: string, args: Record<string, unknown>): string {
  const safeArgs = sanitize(args) as Record<string, unknown>;
  const entries = Object.entries(safeArgs).slice(0, 2).map(([key, value]) => `${key}=${String(value ?? "").slice(0, 24)}`);
  const line = entries.length ? `${toolName}(${entries.join(", ")}${Object.keys(safeArgs).length > 2 ? ` +${Object.keys(safeArgs).length - 2}` : ""})` : toolName;
  return bounded(line, 160);
}
export function ToolActivityCard({ toolName, args, result, success, onCopy, onOpenFile }: ToolActivityCardProps): JSX.Element {
  const [expanded, setExpanded] = useState(false);
  const safeArgs = sanitize(args) as Record<string, unknown>;
  const argsJson = JSON.stringify(safeArgs, null, 2);
  const safeResult = result === undefined ? "Running…" : bounded(result);
  const file = success && result ? result.match(/(?:written|created)\s+to\s+([^\s]+\.(?:md|txt|json|ya?ml))/i)?.[1] : undefined;
  const status = result === undefined ? "running" : success ? "completed" : /abort|interrupt|cancel/i.test(result) ? "interrupted" : "failed";
  return <div class={`tool-card${status === "failed" ? " error" : ""}`} data-testid="tool-activity-card" data-collapsed={expanded ? "false" : "true"}>
    <button type="button" class="tool-card-header" aria-expanded={expanded} onClick={() => setExpanded(v => !v)}>
      <span class="tool-card-chevron">{expanded ? "▼" : "▶"}</span><span class="tool-card-summary">{summary(toolName, safeArgs)}</span><span class="tool-card-status">{status}</span>
    </button>
    {expanded && <div class="tool-card-body"><div class="tool-args">{argsJson}</div><div class="tool-result">{safeResult}</div>{file && <button type="button" class="tool-open-file" onClick={() => onOpenFile?.(file)}>Open {file}</button>}<button type="button" class="tool-copy-btn" onClick={() => onCopy?.(argsJson)}>Copy redacted arguments</button></div>}
  </div>;
}
