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
import { computeListViewport } from "../list-viewport";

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
  availableRows?: number;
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
  availableRows = 12,
}: SessionsScreenProps) {
  const listViewport = computeListViewport(visibleSessions.length, sessionCursor, Math.max(1, availableRows - 4));
  const pageSessions = visibleSessions.slice(listViewport.start, listViewport.end);
  return (
    <>
      <Text color={palette.muted}>
        N rename · F fork · D delete · T tab · [/] switch tab · Enter resume ·
        type to filter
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
            Math.max(20, columns - 6),
          )}
        </Text>
      )}
      {activeTabId && (
        <Text color={palette.accent}>
          {`lineage: ${sessionLineage(sessions, activeTabId)
            .map((item) => item.label)
            .join(" → ")}`}
        </Text>
      )}
      <Text color={palette.accent}>
        {sessionFilter ? `filter: ${sessionFilter}▌` : "filter: ▌"}
      </Text>
      {visibleSessions.length === 0 ? (
        <Text color={palette.warning}>
          {sessionFilter
            ? "No sessions match this filter."
            : "No stored sessions in this workspace."}
        </Text>
      ) : (
        pageSessions.map((item: TuiSessionSummary, offset) => {
          const index = listViewport.start + offset;
          const label = item.label.trim() || `Session ${index + 1}`;
          const forkMarker =
            item.parentId || item.forkedFrom ? " · forked" : "";
          const preview = item.preview
            ? ` · ${truncate(item.preview, 32)}`
            : "";
          const row = `${index === sessionCursor ? "▸" : " "} ${truncate(label, 36)} · ${item.updatedAt}${forkMarker}${preview}`;
          return (
            <Text
              key={item.id}
              bold={index === sessionCursor}
              color={index === sessionCursor ? palette.accent : palette.text}
            >
              {truncate(row, Math.max(20, columns - 6))}
            </Text>
          );
        })
      )}
      {visibleSessions.length > pageSessions.length && <Text color={palette.muted}>{`Sessions ${listViewport.start + 1}-${listViewport.end} of ${visibleSessions.length} · PgUp/PgDn`}</Text>}
    </>
  );
}

export interface ReviewScreenProps {
  palette: Palette;
  reviews: TuiReviewSummary[];
  reviewCursor: number;
  availableRows?: number;
}

/** Pending edit review and diff inspection screen. */
export function ReviewScreen({
  palette,
  reviews,
  reviewCursor,
  availableRows = 12,
}: ReviewScreenProps) {
  const selectedReview = reviews[reviewCursor];
  const reviewViewport = computeListViewport(reviews.length, reviewCursor, Math.max(1, availableRows - 2));
  return (
    <>
      <Text color={palette.muted}>
        ↑↓ select · A accept · R reject · F force-apply · D keep local file ·
        Tab screen · Esc chat
      </Text>
      {reviews.length === 0 ? (
        <Text color={palette.warning}>No recorded edits to review.</Text>
      ) : (
        reviews.slice(reviewViewport.start, reviewViewport.end).map((item: TuiReviewSummary, offset) => {
          const index = reviewViewport.start + offset;
          return (
          <Text
            key={item.id}
            bold={index === reviewCursor}
            color={
              item.status === "conflicting"
                ? palette.error
                : index === reviewCursor
                  ? palette.accent
                  : palette.text
            }
          >
            {`${index === reviewCursor ? "▸" : " "} ${item.status} · ${item.files} file(s) — ${truncate(item.summary, 54)}`}
          </Text>
          );
        })
      )}
      {reviews.length > reviewViewport.visibleCount && <Text color={palette.muted}>{`Reviews ${reviewViewport.start + 1}-${reviewViewport.end} of ${reviews.length} · PgUp/PgDn`}</Text>}
      {selectedReview?.conflictReasons && (
        <Box flexDirection="column" marginTop={1}>
          <Text bold color={palette.error}>
            Conflict detected (use F to force apply or D to keep your file):
          </Text>
          {Object.entries(selectedReview.conflictReasons ?? {}).map(
            ([filePath, reason]) => (
              <Text key={filePath} color={palette.warning}>
                {`• ${filePath}: ${reason}`}
              </Text>
            ),
          )}
        </Box>
      )}
      {selectedReview?.diffs?.map((file) => (
        <Box key={file.path} flexDirection="column" marginTop={1}>
          <Text bold color={palette.accent}>
            {file.path}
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
                {line.length > 0 ? line : " "}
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
  availableRows?: number;
  selectedIndex?: number;
}

/** Execution plan step list and progress summary. */
export function PlanScreen({ palette, plan, availableRows = 12, selectedIndex = 0 }: PlanScreenProps) {
  const planViewport = computeListViewport(plan.length, selectedIndex, Math.max(1, availableRows - 3));
  const progress = planProgress(plan);
  return (
    <>
      <Text color={palette.muted}>
        Live tool steps · Enter advance · 1-9 mark blocked
      </Text>
      <Text color={palette.accent}>
        {`${progress.done}/${progress.total} · ${progress.percent}%`}
      </Text>
      {plan.length === 0 ? (
        <Text color={palette.warning}>No plan yet — run a prompt.</Text>
      ) : (
        plan.slice(planViewport.start, planViewport.end).map((step, offset) => {
          const index = planViewport.start + offset;
          return (
          <Text key={step.id} bold={index === selectedIndex} color={index === selectedIndex ? palette.accent : palette.text}>
            {`${index === selectedIndex ? "▸" : " "}${index + 1}. [${step.status}] ${step.text}`}
          </Text>
          );
        })
      )}
      {plan.length > planViewport.visibleCount && <Text color={palette.muted}>{`Steps ${planViewport.start + 1}-${planViewport.end} of ${plan.length}`}</Text>}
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
  availableRows?: number;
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
  availableRows = 12,
}: ContextScreenProps) {
  const snapshotViewport = computeListViewport(recoverySnapshots.length, taskCursor, Math.max(1, availableRows - 9));
  const pageSnapshots = recoverySnapshots.slice(snapshotViewport.start, snapshotViewport.end);
  const pageCompactions = context.compactions.slice(-Math.max(1, availableRows - 11));
  const budget = contextBudget(context);
  return (
    <>
      <Text color={palette.muted}>
        C checkpoint · K compact · ↑↓ snapshot · Enter rewind · Z undo · Y redo
      </Text>
      <Text bold color={palette.accent}>
        {`${budget.bar} ${budget.percent}%`}
      </Text>
      <Text color={palette.text}>
        {`${budget.used}/${context.limit} tokens · ${budget.remaining} remaining · ${context.messages} messages · ${context.model}`}
      </Text>
      <Text bold color={palette.panelTitle}>
        Compaction history
      </Text>
      {context.compactions.length === 0 ? (
        <Text color={palette.muted}>No checkpoints yet.</Text>
      ) : (
        pageCompactions.map((entry, offset) => (
          <Text key={`${entry.at}-${offset}`} color={palette.text}>
            {`${entry.label} · ${entry.at} · ${entry.elided} elided`}
          </Text>
        ))
      )}
      {context.compactions.length > pageCompactions.length && <Text color={palette.muted}>{`Latest ${pageCompactions.length} of ${context.compactions.length} compactions`}</Text>}
      <Text bold color={palette.panelTitle}>
        Recovery snapshots
      </Text>
      {recoverySnapshots.length === 0 ? (
        <Text color={palette.muted}>No snapshots yet.</Text>
      ) : (
        pageSnapshots.map((snapshot, offset) => {
          const index = snapshotViewport.start + offset;
          return (
          <Text
            key={snapshot.id}
            bold={index === taskCursor}
            color={index === taskCursor ? palette.accent : palette.text}
          >
            {`${index === taskCursor ? "▸" : " "} ${snapshot.label} — ${snapshot.at}${canUndo(recovery) && recovery.present.id === snapshot.id ? " (present)" : ""}`}
          </Text>
          );
        })
      )}
      {recoverySnapshots.length > pageSnapshots.length && <Text color={palette.muted}>{`Snapshots ${snapshotViewport.start + 1}-${snapshotViewport.end} of ${recoverySnapshots.length}`}</Text>}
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
  availableRows?: number;
}

/** Per-turn token usage and cost breakdown screen. */
export function UsageScreen({ palette, usage, taskCursor, availableRows = 12 }: UsageScreenProps) {
  const usageViewport = computeListViewport(usage.length, taskCursor, Math.max(1, availableRows - 3));
  const totals = usageTotals(usage);
  return (
    <>
      <Text color={palette.muted}>↑↓ select a turn</Text>
      <Text color={palette.accent}>
        {`${totals.turns} turns · in=${totals.inputTokens} out=${totals.outputTokens} cache=${totals.cacheReadTokens}/${totals.cacheWriteTokens} · ${totals.costKnown ? `$${totals.costUsd.toFixed(4)}` : `$${totals.costUsd.toFixed(4)} (+unknown)`} · ${totals.latencyMs}ms`}
      </Text>
      {usage.length === 0 ? (
        <Text color={palette.warning}>No usage recorded yet.</Text>
      ) : (
        usage.slice(usageViewport.start, usageViewport.end).map((record, offset) => {
          const index = usageViewport.start + offset;
          return (
          <Text
            key={`${record.at}-${index}`}
            bold={index === taskCursor}
            color={index === taskCursor ? palette.accent : palette.text}
          >
            {`${index === taskCursor ? "▸" : " "} ${formatIstTimestamp(record.at)} — ${usageLine(record)}`}
          </Text>
          );
        })
      )}
      {usage.length > usageViewport.visibleCount && <Text color={palette.muted}>{`Turns ${usageViewport.start + 1}-${usageViewport.end} of ${usage.length}`}</Text>}
    </>
  );
}

export interface McpScreenProps {
  palette: Palette;
  mcpServers: McpServerStatus[];
  mcpCursor: number;
  mcpInspected: { name: string; tools: string[] } | null;
  columns: number;
  availableRows?: number;
}

/** Configured MCP servers and inspected tool list screen. */
export function McpScreen({
  palette,
  mcpServers,
  mcpCursor,
  mcpInspected,
  columns,
  availableRows = 12,
}: McpScreenProps) {
  const mcpViewport = computeListViewport(mcpServers.length, mcpCursor, Math.max(1, availableRows - 2));
  const pageServers = mcpServers.slice(mcpViewport.start, mcpViewport.end);
  return (
    <>
      <Text color={palette.muted}>
        ↑↓ select · Enter inspect tools · R restart · X disconnect
      </Text>
      {mcpServers.length === 0 ? (
        <Text color={palette.warning}>No MCP servers configured.</Text>
      ) : (
        pageServers.map((server, offset) => {
          const index = mcpViewport.start + offset;
          return (
          <Box key={server.name} flexDirection="column">
            <Text
              bold={index === mcpCursor}
              color={
                server.health === "healthy"
                  ? palette.success
                  : server.health === "down"
                    ? palette.error
                    : palette.warning
              }
            >
              {truncate(
                `${index === mcpCursor ? "▸" : " "} ${mcpSummary(server)}${server.authState ? ` · auth:${server.authState}` : ""}${index === mcpCursor ? "  ← R restart · X disconnect" : ""}`,
                Math.max(32, columns - 6),
              )}
            </Text>
            {mcpInspected?.name === server.name && (
              <Box flexDirection="column" paddingLeft={2}>
                <Text color={palette.muted}>
                  {`tools (${mcpInspected.tools.length}): ${mcpInspected.tools.length > 0 ? mcpInspected.tools.join(", ") : "(none registered)"}`}
                </Text>
              </Box>
            )}
          </Box>
          );
        })
      )}
      {mcpServers.length > pageServers.length && <Text color={palette.muted}>{`Servers ${mcpViewport.start + 1}-${mcpViewport.end} of ${mcpServers.length}`}</Text>}
    </>
  );
}

export interface HelpScreenProps {
  palette: Palette;
  advancedHelp: boolean;
}

/** Keyboard shortcuts and slash command reference screen. */
export function HelpScreen({ palette, advancedHelp }: HelpScreenProps) {
  return (
    <>
      <Text bold color={palette.panelTitle}>
        Essentials
      </Text>
      <Text color={palette.text}>
        Ctrl-P — command palette · Ctrl-O — edit prompt in $EDITOR
      </Text>
      <Text color={palette.text}>
        Tab — cycle screens · Esc — return to chat
      </Text>
      <Text color={palette.text}>
        Enter — submit · Ctrl-Enter — newline · Ctrl-C — abort or exit
      </Text>
      <Text color={palette.text}>
        Providers: U pick model · E edit · A add · T test · R refresh · P pool ·
        O scope
      </Text>
      <Text color={palette.text}>
        Sessions: type to filter, Enter resume · Review: A accept, R reject
      </Text>
      {advancedHelp ? (
        <>
          <Text bold color={palette.panelTitle}>
            Advanced
          </Text>
          <Text color={palette.muted}>
            PgUp/PgDn — scroll transcript · Home/End — oldest/newest
          </Text>
          <Text color={palette.muted}>
            Drag in Session — select text (release copies) · Ctrl+Shift+C — copy
            selection
          </Text>
          <Text color={palette.muted}>
            Up/Down — transcript scroll or prompt history
          </Text>
          <Text color={palette.muted}>
            Ctrl-E — expand or collapse the latest activity group
          </Text>
          <Text color={palette.muted}>
            Ctrl-T — cycle transcript verbosity (low / medium / high)
          </Text>
          <Text color={palette.muted}>
            Config: S set value · I editor · V validate · D doctor · E export
          </Text>
          {Object.entries(CHAT_COMMAND_HELP).map(([name, desc]) => (
            <Text key={name} color={palette.muted}>
              {name} — {desc}
            </Text>
          ))}
        </>
      ) : (
        <Text color={palette.muted}>
          ? — show scrollback, config and slash commands
        </Text>
      )}
    </>
  );
}
