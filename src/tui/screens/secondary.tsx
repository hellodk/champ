import { CHAT_COMMAND_HELP } from "../../cli/commands";
import type { OperationalStatusSnapshot } from "../../observability/operational-status";
import { truncateSingleLine as truncate } from "../chrome";
import type { TuiDiagnosticLogEntry } from "../console-bridge";
import { Box, Text } from "../ink-style";
import {
  contextBudget,
  formatIstTimestamp,
  usageLine,
  usageTotals,
  type ContextSnapshot,
  type UsageRecord,
} from "../insights";
import { mcpSummary, type McpServerStatus } from "../mcp";
import {
  availableListRows,
  clampListCursor,
  computeListViewport,
  visibleSlice,
} from "../list-viewport";
import { planProgress, type PlanStep } from "../plan";
import {
  canRedo,
  canUndo,
  type RecoverySnapshot,
  type RecoveryState,
} from "../recovery";
import { sessionLineage } from "../session-ops";
import type { TuiReviewSummary, TuiSessionSummary } from "../state";
import type { Palette } from "../theme";
import { OperationalTelemetrySummary } from "./diagnostics";

export interface SessionsScreenProps {
  palette: Palette;
  sessions: TuiSessionSummary[];
  visibleSessions: TuiSessionSummary[];
  sessionTabs: string[];
  activeSessionTab: number;
  activeTabId?: string;
  sessionFilter: string;
  sessionCursor: number;
  columns: number;
  rows?: number;
}

/** Sessions list, tabs, lineage, and filter view. */
export function SessionsScreen({
  palette,
  sessions,
  visibleSessions,
  sessionTabs,
  activeSessionTab,
  activeTabId,
  sessionFilter,
  sessionCursor,
  columns,
  rows,
}: SessionsScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  const clampedCursor = clampListCursor(sessionCursor, visibleSessions.length);
  const viewport = computeListViewport({
    totalItems: visibleSessions.length,
    selectedIndex: clampedCursor,
    availableRows: availableListRows(rows, sessionTabs.length > 0 ? 12 : 11, 4),
  });
  const slice = visibleSlice(visibleSessions, viewport);

  return (
    <>
      <Text color={palette.muted}>
        {truncate(
          "N rename · F fork · D delete · T tab · [/] switch tab · PgUp/PgDn · Enter resume · type to filter",
          rowBudget,
        )}
      </Text>
      {sessionTabs.length > 0 && (
        <Text color={palette.muted}>
          {truncate(
            `tabs: ${sessionTabs
              .map((id, index) => {
                const label = sessions.find((item) => item.id === id)?.label;
                const safeLabel = label?.trim() || `Session ${index + 1}`;
                return `${index === activeSessionTab ? "[" : " "}${truncate(safeLabel, 22)}${index === activeSessionTab ? "]" : ""}`;
              })
              .join(" ")}`,
            rowBudget,
          )}
        </Text>
      )}
      {activeTabId && (
        <Text color={palette.accent}>
          {truncate(
            `lineage: ${sessionLineage(sessions, activeTabId)
              .map((item) => item.label)
              .join(" → ")}`,
            rowBudget,
          )}
        </Text>
      )}
      <Text color={palette.accent}>
        {truncate(
          sessionFilter ? `filter: ${sessionFilter}▌` : "filter: ▌",
          rowBudget,
        )}
      </Text>
      {visibleSessions.length === 0 ? (
        <Text color={palette.warning}>
          {sessionFilter
            ? "No sessions match this filter."
            : "No stored sessions in this workspace."}
        </Text>
      ) : (
        <>
          {viewport.hasAbove && (
            <Text color={palette.muted}>
              {`↑ ${viewport.aboveCount} more above`}
            </Text>
          )}
          {slice.map(({ item, index }) => {
            const label = item.label.trim() || `Session ${index + 1}`;
            const forkMarker =
              item.parentId || item.forkedFrom ? " · forked" : "";
            const preview = item.preview
              ? ` · ${truncate(item.preview, 32)}`
              : "";
            const row = `${index === clampedCursor ? "▸" : " "} ${truncate(label, 36)} · ${item.updatedAt}${forkMarker}${preview}`;
            return (
              <Text
                key={item.id}
                bold={index === clampedCursor}
                color={index === clampedCursor ? palette.accent : palette.text}
              >
                {truncate(row, rowBudget)}
              </Text>
            );
          })}
          {viewport.hasBelow && (
            <Text color={palette.muted}>
              {`↓ ${viewport.belowCount} more below`}
            </Text>
          )}
        </>
      )}
    </>
  );
}

export interface ReviewScreenProps {
  palette: Palette;
  reviews: TuiReviewSummary[];
  reviewCursor: number;
  columns?: number;
  rows?: number;
}

/** Pending edit review and diff inspection screen. */
export function ReviewScreen({
  palette,
  reviews,
  reviewCursor,
  columns = 80,
  rows,
}: ReviewScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  const clampedCursor = clampListCursor(reviewCursor, reviews.length);
  const selectedReview = reviews[clampedCursor];
  const viewport = computeListViewport({
    totalItems: reviews.length,
    selectedIndex: clampedCursor,
    availableRows: availableListRows(rows, selectedReview ? 16 : 9, 4),
  });
  const slice = visibleSlice(reviews, viewport);

  return (
    <>
      <Text color={palette.muted}>
        {truncate(
          "↑↓ select · PgUp/PgDn · A accept · R reject · F force-apply · D keep local file · Tab screen · Esc chat",
          rowBudget,
        )}
      </Text>
      {reviews.length === 0 ? (
        <Text color={palette.warning}>No recorded edits to review.</Text>
      ) : (
        <>
          {viewport.hasAbove && (
            <Text color={palette.muted}>
              {`↑ ${viewport.aboveCount} more above`}
            </Text>
          )}
          {slice.map(({ item, index }) => (
            <Text
              key={item.id}
              bold={index === clampedCursor}
              color={
                item.status === "conflicting"
                  ? palette.error
                  : index === clampedCursor
                    ? palette.accent
                    : palette.text
              }
            >
              {truncate(
                `${index === clampedCursor ? "▸" : " "} ${item.status} · ${item.files} file(s) — ${truncate(item.summary, 54)}`,
                rowBudget,
              )}
            </Text>
          ))}
          {viewport.hasBelow && (
            <Text color={palette.muted}>
              {`↓ ${viewport.belowCount} more below`}
            </Text>
          )}
        </>
      )}
      {selectedReview?.conflictReasons && (
        <Box flexDirection="column" marginTop={1}>
          <Text bold color={palette.error}>
            Conflict detected (use F to force apply or D to keep your file):
          </Text>
          {Object.entries(selectedReview.conflictReasons ?? {}).map(
            ([filePath, reason]) => (
              <Text key={filePath} color={palette.warning}>
                {truncate(`• ${filePath}: ${reason}`, rowBudget)}
              </Text>
            ),
          )}
        </Box>
      )}
      {selectedReview?.diffs?.map((file) => (
        <Box key={file.path} flexDirection="column" marginTop={1}>
          <Text bold color={palette.accent}>
            {truncate(file.path, rowBudget)}
          </Text>
          {file.diff
            .split("\n")
            .slice(0, 40)
            .map((line, index) => (
              <Text
                key={`${file.path}:${index}`}
                color={
                  line.startsWith("+")
                    ? palette.success
                    : line.startsWith("-")
                      ? palette.error
                      : palette.muted
                }
              >
                {line.length > 0 ? truncate(line, rowBudget) : " "}
              </Text>
            ))}
        </Box>
      ))}
    </>
  );
}

export interface PlanScreenProps {
  palette: Palette;
  plan: PlanStep[];
  taskCursor?: number;
  columns?: number;
  rows?: number;
}

/** Execution plan step list and progress summary. */
export function PlanScreen({
  palette,
  plan,
  taskCursor,
  columns = 80,
  rows,
}: PlanScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  const progress = planProgress(plan);
  const activeIdx = Math.max(
    0,
    plan.findIndex((step) => step.status === "active"),
  );
  const selectedIndex =
    taskCursor !== undefined
      ? clampListCursor(taskCursor, plan.length)
      : activeIdx;
  const viewport = computeListViewport({
    totalItems: plan.length,
    selectedIndex,
    availableRows: availableListRows(rows, 10, 4),
  });
  const slice = visibleSlice(plan, viewport);

  return (
    <>
      <Text color={palette.muted}>
        {truncate(
          "Live tool steps · ↑↓/PgUp/PgDn scroll · Enter advance · 1-9 mark blocked",
          rowBudget,
        )}
      </Text>
      <Text color={palette.accent}>
        {`${progress.done}/${progress.total} · ${progress.percent}%`}
      </Text>
      {plan.length === 0 ? (
        <Text color={palette.warning}>No plan yet — run a prompt.</Text>
      ) : (
        <>
          {viewport.hasAbove && (
            <Text color={palette.muted}>
              {`↑ ${viewport.aboveCount} more above`}
            </Text>
          )}
          {slice.map(({ item: step, index }) => {
            const isSelected = index === selectedIndex;
            return (
              <Text
                key={step.id}
                bold={isSelected}
                color={isSelected ? palette.accent : palette.text}
              >
                {truncate(
                  `${isSelected ? "▸" : " "} ${index + 1}. [${step.status}] ${step.text}`,
                  rowBudget,
                )}
              </Text>
            );
          })}
          {viewport.hasBelow && (
            <Text color={palette.muted}>
              {`↓ ${viewport.belowCount} more below`}
            </Text>
          )}
        </>
      )}
    </>
  );
}

export interface ContextScreenProps {
  palette: Palette;
  context: ContextSnapshot;
  recovery: RecoveryState;
  recoverySnapshots: RecoverySnapshot[];
  taskCursor: number;
  operationalStatus: OperationalStatusSnapshot;
  diagLogs: readonly TuiDiagnosticLogEntry[];
  columns: number;
  rows?: number;
}

/** Context budget, compaction history, recovery snapshots, and telemetry. */
export function ContextScreen({
  palette,
  context,
  recovery,
  recoverySnapshots,
  taskCursor,
  operationalStatus,
  diagLogs,
  columns,
  rows,
}: ContextScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  const budget = contextBudget(context);
  const clampedCursor = clampListCursor(taskCursor, recoverySnapshots.length);
  const snapshotViewport = computeListViewport({
    totalItems: recoverySnapshots.length,
    selectedIndex: clampedCursor,
    availableRows: availableListRows(rows, 18, 3),
  });
  const snapshotSlice = visibleSlice(recoverySnapshots, snapshotViewport);

  return (
    <>
      <Text color={palette.muted}>
        {truncate(
          "C checkpoint · K compact · ↑↓ snapshot · PgUp/PgDn · Enter rewind · Z undo · Y redo",
          rowBudget,
        )}
      </Text>
      <Text bold color={palette.accent}>
        {`${budget.bar} ${budget.percent}%`}
      </Text>
      <Text color={palette.text}>
        {truncate(
          `${budget.used}/${context.limit} tokens · ${budget.remaining} remaining · ${context.messages} messages · ${context.model}`,
          rowBudget,
        )}
      </Text>
      <Text bold color={palette.panelTitle}>
        Compaction history
      </Text>
      {context.compactions.length === 0 ? (
        <Text color={palette.muted}>No checkpoints yet.</Text>
      ) : (
        context.compactions.slice(-4).map((entry, index) => (
          <Text key={`${entry.at}-${index}`} color={palette.text}>
            {truncate(
              `${entry.label} · ${entry.at} · ${entry.elided} elided`,
              rowBudget,
            )}
          </Text>
        ))
      )}
      <Text bold color={palette.panelTitle}>
        Recovery snapshots
      </Text>
      {recoverySnapshots.length === 0 ? (
        <Text color={palette.muted}>No snapshots yet.</Text>
      ) : (
        <>
          {snapshotViewport.hasAbove && (
            <Text color={palette.muted}>
              {`↑ ${snapshotViewport.aboveCount} more above`}
            </Text>
          )}
          {snapshotSlice.map(({ item: snapshot, index }) => (
            <Text
              key={snapshot.id}
              bold={index === clampedCursor}
              color={index === clampedCursor ? palette.accent : palette.text}
            >
              {truncate(
                `${index === clampedCursor ? "▸" : " "} ${snapshot.label} — ${snapshot.at}${canUndo(recovery) && recovery.present.id === snapshot.id ? " (present)" : ""}`,
                rowBudget,
              )}
            </Text>
          ))}
          {snapshotViewport.hasBelow && (
            <Text color={palette.muted}>
              {`↓ ${snapshotViewport.belowCount} more below`}
            </Text>
          )}
        </>
      )}
      <Text color={palette.muted}>
        {`undo=${canUndo(recovery)} redo=${canRedo(recovery)}`}
      </Text>
      <Text bold color={palette.panelTitle}>
        Operational telemetry & diagnostics
      </Text>
      <OperationalTelemetrySummary
        op={operationalStatus}
        diagLogs={diagLogs}
        palette={palette}
        columns={columns}
      />
    </>
  );
}

export interface UsageScreenProps {
  palette: Palette;
  usage: UsageRecord[];
  taskCursor: number;
  columns?: number;
  rows?: number;
}

/** Per-turn token usage and cost breakdown screen. */
export function UsageScreen({
  palette,
  usage,
  taskCursor,
  columns = 80,
  rows,
}: UsageScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  const totals = usageTotals(usage);
  const clampedCursor = clampListCursor(taskCursor, usage.length);
  const viewport = computeListViewport({
    totalItems: usage.length,
    selectedIndex: clampedCursor,
    availableRows: availableListRows(rows, 10, 4),
  });
  const slice = visibleSlice(usage, viewport);

  return (
    <>
      <Text color={palette.muted}>↑↓ select a turn · PgUp/PgDn scroll</Text>
      <Text color={palette.accent}>
        {truncate(
          `${totals.turns} turns · in=${totals.inputTokens} out=${totals.outputTokens} cache=${totals.cacheReadTokens}/${totals.cacheWriteTokens} · ${totals.costKnown ? `$${totals.costUsd.toFixed(4)}` : `$${totals.costUsd.toFixed(4)} (+unknown)`} · ${totals.latencyMs}ms`,
          rowBudget,
        )}
      </Text>
      {usage.length === 0 ? (
        <Text color={palette.warning}>No usage recorded yet.</Text>
      ) : (
        <>
          {viewport.hasAbove && (
            <Text color={palette.muted}>
              {`↑ ${viewport.aboveCount} more above`}
            </Text>
          )}
          {slice.map(({ item: record, index }) => (
            <Text
              key={`${record.at}-${index}`}
              bold={index === clampedCursor}
              color={index === clampedCursor ? palette.accent : palette.text}
            >
              {truncate(
                `${index === clampedCursor ? "▸" : " "} ${formatIstTimestamp(record.at)} — ${usageLine(record)}`,
                rowBudget,
              )}
            </Text>
          ))}
          {viewport.hasBelow && (
            <Text color={palette.muted}>
              {`↓ ${viewport.belowCount} more below`}
            </Text>
          )}
        </>
      )}
    </>
  );
}

export interface McpScreenProps {
  palette: Palette;
  mcpServers: McpServerStatus[];
  mcpCursor: number;
  mcpInspected: { name: string; tools: string[] } | null;
  columns: number;
  rows?: number;
}

/** Configured MCP servers and inspected tool list screen. */
export function McpScreen({
  palette,
  mcpServers,
  mcpCursor,
  mcpInspected,
  columns,
  rows,
}: McpScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  const clampedCursor = clampListCursor(mcpCursor, mcpServers.length);
  const viewport = computeListViewport({
    totalItems: mcpServers.length,
    selectedIndex: clampedCursor,
    availableRows: availableListRows(rows, mcpInspected ? 12 : 9, 4),
  });
  const slice = visibleSlice(mcpServers, viewport);

  return (
    <>
      <Text color={palette.muted}>
        {truncate(
          "↑↓ select · PgUp/PgDn · Enter inspect tools · R restart · X disconnect",
          rowBudget,
        )}
      </Text>
      {mcpServers.length === 0 ? (
        <Text color={palette.warning}>No MCP servers configured.</Text>
      ) : (
        <>
          {viewport.hasAbove && (
            <Text color={palette.muted}>
              {`↑ ${viewport.aboveCount} more above`}
            </Text>
          )}
          {slice.map(({ item: server, index }) => (
            <Box key={server.name} flexDirection="column">
              <Text
                bold={index === clampedCursor}
                color={
                  server.health === "healthy"
                    ? palette.success
                    : server.health === "down"
                      ? palette.error
                      : palette.warning
                }
              >
                {truncate(
                  `${index === clampedCursor ? "▸" : " "} ${mcpSummary(server)}${server.authState ? ` · auth:${server.authState}` : ""}${index === clampedCursor ? "  ← R restart · X disconnect" : ""}`,
                  rowBudget,
                )}
              </Text>
              {mcpInspected?.name === server.name && (
                <Box flexDirection="column" paddingLeft={2}>
                  <Text color={palette.muted}>
                    {truncate(
                      `tools (${mcpInspected.tools.length}): ${mcpInspected.tools.length > 0 ? mcpInspected.tools.join(", ") : "(none registered)"}`,
                      Math.max(18, rowBudget - 2),
                    )}
                  </Text>
                </Box>
              )}
            </Box>
          ))}
          {viewport.hasBelow && (
            <Text color={palette.muted}>
              {`↓ ${viewport.belowCount} more below`}
            </Text>
          )}
        </>
      )}
    </>
  );
}

export interface HelpScreenProps {
  palette: Palette;
  advancedHelp: boolean;
  columns?: number;
}

/** Keyboard shortcuts and slash command reference screen. */
export function HelpScreen({
  palette,
  advancedHelp,
  columns = 80,
}: HelpScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  return (
    <>
      <Text bold color={palette.panelTitle}>
        Essentials
      </Text>
      <Text color={palette.text}>
        {truncate(
          "Ctrl-P — command palette · Ctrl-O — edit prompt in $EDITOR",
          rowBudget,
        )}
      </Text>
      <Text color={palette.text}>
        {truncate("Tab — cycle screens · Esc — return to chat", rowBudget)}
      </Text>
      <Text color={palette.text}>
        {truncate(
          "Enter — submit · Ctrl-Enter — newline · Ctrl-C — abort or exit",
          rowBudget,
        )}
      </Text>
      <Text color={palette.text}>
        {truncate(
          "Providers: U pick model · E edit · A add · T test · R refresh · P pool · O scope",
          rowBudget,
        )}
      </Text>
      <Text color={palette.text}>
        {truncate(
          "Sessions: type to filter, Enter resume · Review: A accept, R reject",
          rowBudget,
        )}
      </Text>
      {advancedHelp ? (
        <>
          <Text bold color={palette.panelTitle}>
            Advanced
          </Text>
          <Text color={palette.muted}>
            {truncate(
              "PgUp/PgDn — scroll transcript · Home/End — oldest/newest",
              rowBudget,
            )}
          </Text>
          <Text color={palette.muted}>
            {truncate(
              "Drag in Session — select text (release copies) · Ctrl+Shift+C — copy selection",
              rowBudget,
            )}
          </Text>
          <Text color={palette.muted}>
            {truncate(
              "Up/Down — transcript scroll or prompt history",
              rowBudget,
            )}
          </Text>
          <Text color={palette.muted}>
            {truncate(
              "Ctrl-E — expand or collapse the latest activity group",
              rowBudget,
            )}
          </Text>
          <Text color={palette.muted}>
            {truncate(
              "Ctrl-T — cycle transcript verbosity (low / medium / high)",
              rowBudget,
            )}
          </Text>
          <Text color={palette.muted}>
            {truncate(
              "Config: S set value · I editor · V validate · D doctor · E export",
              rowBudget,
            )}
          </Text>
          {Object.entries(CHAT_COMMAND_HELP).map(([name, desc]) => (
            <Text key={name} color={palette.muted}>
              {truncate(`${name} — ${desc}`, rowBudget)}
            </Text>
          ))}
        </>
      ) : (
        <Text color={palette.muted}>
          {truncate(
            "? — show scrollback, config and slash commands",
            rowBudget,
          )}
        </Text>
      )}
    </>
  );
}
