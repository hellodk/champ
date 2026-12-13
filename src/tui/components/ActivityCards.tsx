/**
 * Typed expandable tool-activity cards (#358).
 *
 * Driven by structured `ToolRecord` events for file read/edit/write, search,
 * shell/command, test, git, delegation, and MCP tools. Enforces secret
 * redaction and bounded output while keeping low-verbosity summaries concise.
 */
import { buildEditPreview } from "../../utils/edit-match";
import {
  categorizeTool,
  extractToolTarget,
  formatCompactDuration,
  type ActivityCategory,
} from "../activity";
import { truncateToDisplayWidth } from "../display-width";
import { Box, Text } from "../ink-style";
import { redactToolText, type ToolRecord } from "../tool-events";
import { allowTextStyle, type Palette } from "../theme";

export interface ActivityCardField {
  label: string;
  value: string;
}

export interface ActivityCardData {
  category: ActivityCategory;
  title: string;
  toolName: string;
  target: string;
  status: "running" | "done" | "failed";
  statusLabel: string;
  durationLabel?: string;
  approvalLabel?: string;
  exitCode?: number;
  testsSummaryLabel?: string;
  fields: ActivityCardField[];
  outputPreview?: string;
}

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

function parseArgs(argsJson: string): Record<string, unknown> | null {
  if (!argsJson.trim()) return null;
  try {
    const parsed: unknown = JSON.parse(argsJson);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
  } catch {
    // Fallback to raw redacted args when non-JSON.
  }
  return null;
}

function capRedacted(text: string, maxChars: number): string {
  const safe = redactToolText(text.trim());
  if (!safe) return "";
  if (maxChars <= 0 || safe.length <= maxChars) return safe;
  const hidden = safe.length - maxChars;
  return `${safe.slice(0, maxChars)}\n… (+${hidden} chars truncated)`;
}

function firstString(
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

/** Build typed card metadata and bounded, redacted fields from a ToolRecord. */
export function buildActivityCardData(
  record: ToolRecord,
  maxOutputChars = 800,
): ActivityCardData {
  const category = categorizeTool(record.start.name);
  const title =
    category === "edit" &&
    (record.start.name === "write_file" || record.start.name === "create_file")
      ? "File Write"
      : CATEGORY_TITLES[category];
  const args = parseArgs(record.start.args);
  const target = redactToolText(
    extractToolTarget(record.start.name, record.start.args, 80),
  );
  const result = record.result;
  const status: ActivityCardData["status"] = !result
    ? "running"
    : result.success
      ? "done"
      : "failed";
  const statusLabel =
    status === "running"
      ? "running"
      : category === "test" && result?.testsSummary
        ? result.testsSummary.failed > 0
          ? "failed"
          : "passed"
        : status;
  const durationLabel =
    result?.durationMs !== undefined
      ? formatCompactDuration(result.durationMs)
      : undefined;
  const testsSummaryLabel = result?.testsSummary
    ? `${result.testsSummary.passed} passed · ${result.testsSummary.failed} failed · ${result.testsSummary.skipped} skipped`
    : undefined;

  const fields: ActivityCardField[] = [];

  if (category === "edit") {
    const filePath =
      redactToolText(result?.fileEditDiff?.path ?? "") ||
      firstString(args, ["path", "file_path", "filePath", "target_file"]);
    if (filePath) fields.push({ label: "file", value: filePath });
    if (result?.fileEditDiff) {
      const preview = buildEditPreview(
        result.fileEditDiff.oldContent,
        result.fileEditDiff.newContent,
        result.fileEditDiff.path,
      );
      fields.push({
        label: "diff",
        value: capRedacted(
          preview?.content ?? "(no textual change)",
          maxOutputChars,
        ),
      });
    }
  } else if (category === "read") {
    const filePath = firstString(args, [
      "path",
      "file_path",
      "filePath",
      "target_file",
    ]);
    if (filePath) fields.push({ label: "target", value: filePath });
  } else if (category === "search") {
    const query = firstString(args, ["query", "pattern", "Query", "Pattern"]);
    const scope = firstString(args, ["path", "SearchPath", "directory"]);
    if (query) fields.push({ label: "query", value: query });
    if (scope) fields.push({ label: "scope", value: scope });
  } else if (category === "command") {
    const cmd = firstString(args, ["command", "cmd", "CommandLine"]);
    if (cmd) fields.push({ label: "command", value: cmd });
    if (record.start.args.trim()) {
      fields.push({
        label: "arguments",
        value: capRedacted(record.start.args, 320),
      });
    }
  } else if (category === "test") {
    if (testsSummaryLabel) {
      fields.push({ label: "outcome", value: testsSummaryLabel });
    }
    const suite = firstString(args, ["command", "test", "suite", "path"]);
    if (suite) fields.push({ label: "target", value: suite });
  } else if (category === "git") {
    const sub = firstString(args, ["subcommand", "command", "args"]);
    if (sub) fields.push({ label: "git", value: sub });
  } else if (category === "delegate") {
    const role = firstString(args, ["role", "Role", "agent", "TypeName"]);
    const task = firstString(args, ["task", "prompt", "Prompt", "description"]);
    if (role) fields.push({ label: "agent", value: role });
    if (task) fields.push({ label: "task", value: capRedacted(task, 240) });
  } else if (category === "mcp") {
    const mcpParts = record.start.name.replace(/^mcp_/, "").split("_");
    const server = mcpParts[0] || "mcp";
    fields.push({ label: "server", value: server });
    if (record.start.args.trim()) {
      fields.push({
        label: "arguments",
        value: capRedacted(record.start.args, 320),
      });
    }
  } else if (record.start.args.trim()) {
    fields.push({
      label: "arguments",
      value: capRedacted(record.start.args, 320),
    });
  }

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

export interface ActivityCardProps {
  record: ToolRecord;
  palette: Palette;
  columns: number;
  maxOutputChars?: number;
}

/** Expanded typed tool-activity card for Ctrl-E / high-verbosity inspection. */
export function ActivityCard({
  record,
  palette,
  columns,
  maxOutputChars = 800,
}: ActivityCardProps) {
  const card = buildActivityCardData(record, maxOutputChars);
  const innerWidth = Math.max(24, columns - 8);
  const statusColor =
    card.status === "failed"
      ? palette.error
      : card.status === "running"
        ? palette.warning
        : palette.success;
  const metaParts = [
    card.statusLabel,
    card.durationLabel,
    card.approvalLabel ? `approval:${card.approvalLabel}` : undefined,
  ].filter(Boolean);

  return (
    <Box
      flexDirection="column"
      borderStyle="round"
      borderColor={card.status === "failed" ? palette.error : palette.border}
      paddingX={1}
    >
      <Box justifyContent="space-between">
        <Text bold={allowTextStyle()} color={palette.panelTitle}>
          {truncateToDisplayWidth(
            `${card.title} · ${card.toolName}${card.target ? ` (${card.target})` : ""}`,
            Math.max(16, innerWidth - 20),
          )}
        </Text>
        <Text bold={allowTextStyle()} color={statusColor}>
          {metaParts.join(" · ")}
        </Text>
      </Box>
      {card.fields.map((field) => (
        <Box key={field.label} flexDirection="column">
          <Text bold={allowTextStyle()} color={palette.accent}>
            {field.label}
          </Text>
          <Text color={palette.text}>
            {truncateToDisplayWidth(field.value, innerWidth)}
          </Text>
        </Box>
      ))}
      {card.outputPreview && (
        <Box flexDirection="column">
          <Text bold={allowTextStyle()} color={palette.accent}>
            output
          </Text>
          <Text color={palette.text}>{card.outputPreview}</Text>
        </Box>
      )}
    </Box>
  );
}
