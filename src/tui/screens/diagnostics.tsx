import { Box, Text } from "../ink-style";
import type { OperationalStatusSnapshot } from "../../observability/operational-status";
import { formatCompactTokens } from "../activity";
import { truncateSingleLine } from "../chrome";
import type { TuiDiagnosticLogEntry } from "../console-bridge";
import type { Palette } from "../theme";

export interface DiagnosticsModalProps {
  palette: Palette;
  diagnostics: string[];
  doctorLines: string[];
  columns: number;
}

/** Diagnostics modal body showing doctor output and config validation lines. */
export function DiagnosticsModal({
  palette,
  diagnostics,
  doctorLines,
  columns,
}: DiagnosticsModalProps) {
  const lines = diagnostics.length > 0 ? diagnostics : doctorLines;
  return (
    <>
      <Text color={palette.muted}>
        R re-run doctor · V validate config · Esc/Enter close
      </Text>
      {lines.length === 0 ? (
        <Text color={palette.muted}>Running diagnostics…</Text>
      ) : (
        <Box flexDirection="column" marginTop={1}>
          {lines.slice(-20).map((line, index) => (
            <Text key={`${index}-${line}`} color={palette.text}>
              {truncateSingleLine(line, Math.max(32, columns - 6))}
            </Text>
          ))}
        </Box>
      )}
    </>
  );
}

/** Compact operational telemetry and recent diagnostic log summary. */
export function OperationalTelemetrySummary({
  op,
  diagLogs,
  palette,
  columns,
}: {
  op: OperationalStatusSnapshot;
  diagLogs: readonly TuiDiagnosticLogEntry[];
  palette: Palette;
  columns: number;
}) {
  const execLabel = op.execution.isolated ? "OS-isolated" : "NON-ISOLATED";
  const execColor = op.execution.isolated ? palette.success : palette.warning;
  const provColor =
    op.provider.state === "connected"
      ? palette.success
      : op.provider.state === "loading"
        ? palette.muted
        : palette.error;
  const idxColor =
    op.index.state === "ready"
      ? palette.success
      : op.index.state === "persistence_failed"
        ? palette.error
        : op.index.state === "indexing"
          ? palette.accent
          : palette.muted;
  const ctxStr =
    op.context.limitTokens > 0
      ? `${formatCompactTokens(op.context.usedTokens)}/${formatCompactTokens(op.context.limitTokens)} (${formatCompactTokens(op.context.remainingTokens)} left)`
      : `${formatCompactTokens(op.context.usedTokens)} tok`;
  const compactStr =
    op.context.compactionState === "compacting"
      ? " compacting"
      : op.context.compactions > 0
        ? ` compacted×${op.context.compactions}`
        : "";
  const budgetStr =
    op.budget.remainingTokens !== null
      ? `${formatCompactTokens(op.budget.consumedTokens)}/${formatCompactTokens(op.budget.remainingTokens)} left`
      : `${formatCompactTokens(op.budget.consumedTokens)} tok ($${op.budget.consumedUsd.toFixed(4)})`;
  const taskStr =
    op.task.state === "idle"
      ? "idle"
      : op.task.state === "cancelling"
        ? "cancelling…"
        : op.task.state === "cancelled"
          ? "cancelled"
          : `${op.task.iteration}/${op.task.maxIterations}${op.task.currentTool ? ` ${op.task.currentTool}` : ""}${op.task.elapsedMs !== undefined ? ` ${(op.task.elapsedMs / 1000).toFixed(1)}s` : ""}`;
  const recentLogs = diagLogs.slice(-5);
  const maxLogWidth = Math.max(24, columns - 8);
  return (
    <Box flexDirection="column">
      <Text color={palette.muted}>
        <Text color={provColor}>{`prov:${op.provider.state}`}</Text>
        {` · model:${op.model.id} (${op.model.provider}) · route:${op.routing.mode}${op.routing.reason ? ` (${op.routing.reason})` : ""}`}
      </Text>
      <Text color={palette.muted}>
        <Text bold color={execColor}>{`exec:${execLabel}`}</Text>
        {` · perm:${op.permissions.profile} · `}
        <Text color={idxColor}>{`idx:${op.index.state}`}</Text>
        {` · ctx:${ctxStr}${compactStr}`}
      </Text>
      <Text color={palette.muted}>
        {`budget:${budgetStr} · task:${taskStr}`}
      </Text>
      {recentLogs.length > 0 && (
        <Box flexDirection="column" marginTop={1}>
          <Text bold color={palette.panelTitle}>
            Recent diagnostics
          </Text>
          {recentLogs.map((entry) => (
            <Text
              key={entry.id}
              color={
                entry.level === "error"
                  ? palette.error
                  : entry.level === "warn"
                    ? palette.warning
                    : palette.muted
              }
            >
              {truncateSingleLine(
                `[${entry.level}] ${entry.message}`,
                maxLogWidth,
              )}
            </Text>
          ))}
        </Box>
      )}
    </Box>
  );
}
