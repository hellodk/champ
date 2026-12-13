import { redactToolText, toolDetailLines, toolSummary, type ToolRecord } from "./tool-events";

export type ToolFamily = "file" | "search" | "shell" | "test" | "git" | "delegate" | "mcp" | "web" | "other";
export type ToolCardStatus = "running" | "succeeded" | "failed" | "interrupted";
export interface ToolCardModel {
  family: ToolFamily;
  title: string;
  summary: string;
  target?: string;
  status: ToolCardStatus;
  duration?: string;
  exitCode?: string;
  testOutcome?: string;
  details: Array<{ label: string; value: string }>;
}

function parseArgs(args: string): Record<string, unknown> {
  try {
    const value: unknown = JSON.parse(args);
    if (value && typeof value === "object" && !Array.isArray(value)) return value as Record<string, unknown>;
  } catch { /* partial streaming argument payload */ }
  return {};
}

function firstString(args: Record<string, unknown>, keys: string[]): string | undefined {
  for (const key of keys) if (typeof args[key] === "string" && (args[key] as string).trim()) return (args[key] as string).trim();
  return undefined;
}

export function toolFamily(name: string): ToolFamily {
  const n = name.toLowerCase();
  if (["read_file", "edit_file", "create_file", "delete_file", "write_file", "apply_hunks", "list_directory", "generate_doc", "generate_diagram"].includes(n)) return "file";
  if (["grep_search", "file_search", "codebase_search"].includes(n)) return "search";
  if (["run_terminal_cmd", "remote_run_terminal_cmd", "run_terminal", "bash", "shell"].includes(n)) return "shell";
  if (n === "run_tests") return "test";
  if (n === "git") return "git";
  if (["delegate_task", "delegate", "spawn_subagent", "subagent"].includes(n)) return "delegate";
  if (n.startsWith("mcp_") || n.startsWith("mcp.")) return "mcp";
  if (["web_search", "fetch_url", "browser"].includes(n)) return "web";
  return "other";
}

export function buildToolCardModel(record: ToolRecord, maxFieldChars = 1200): ToolCardModel {
  const family = toolFamily(record.start.name);
  const args = parseArgs(record.start.args);
  const targetKeys: Record<ToolFamily, string[]> = {
    file: ["path", "file", "filePath", "directory"],
    search: ["query", "pattern", "path", "glob"],
    shell: ["command", "cmd", "script"],
    test: ["target", "path", "test", "command"],
    git: ["action", "subcommand", "command", "args"],
    delegate: ["task", "description", "prompt", "agent"],
    mcp: ["server", "tool", "name"],
    web: ["url", "query", "target"],
    other: ["target", "path", "query", "command"],
  };
  const target = firstString(args, targetKeys[family]);
  const result = record.result;
  const interrupted = Boolean(result?.error && /abort|interrupt|cancel/i.test(result.error));
  const status: ToolCardStatus = !result ? "running" : interrupted ? "interrupted" : result.success ? "succeeded" : "failed";
  const details = toolDetailLines(record, maxFieldChars).filter(line => line.label !== "tool");
  details.unshift({ label: "status", value: status });
  details.unshift({ label: "activity", value: family });
  if (target) details.splice(2, 0, { label: "target", value: redactToolText(target) });
  const duration = result?.durationMs === undefined ? undefined : `${result.durationMs}ms`;
  const tests = result?.testsSummary;
  const testOutcome = tests ? `${tests.passed} passed · ${tests.failed} failed · ${tests.skipped} skipped` : undefined;
  if (testOutcome) details.push({ label: "test outcome", value: testOutcome });
  return {
    family,
    title: record.start.name,
    summary: toolSummary(record, 100),
    ...(target ? { target: redactToolText(target) } : {}),
    status,
    ...(duration ? { duration } : {}),
    ...(result?.exitCode !== undefined ? { exitCode: String(result.exitCode) } : {}),
    ...(testOutcome ? { testOutcome } : {}),
    details,
  };
}
