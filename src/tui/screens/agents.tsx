import { Box, Text } from "../ink-style";
import { truncateSingleLine } from "../chrome";
import {
  availableListRows,
  clampListCursor,
  computeListViewport,
  visibleSlice,
} from "../list-viewport";
import type { TuiTeamRunSummary } from "../runtime";
import type { TasksPanelRow } from "../task-list";
import type { Palette } from "../theme";

function formatTaskElapsed(
  startedAt?: string,
  finishedAt?: string,
): string | null {
  if (!startedAt) return null;
  const start = Date.parse(startedAt);
  if (!Number.isFinite(start)) return null;
  const end = finishedAt ? Date.parse(finishedAt) : Date.now();
  if (!Number.isFinite(end)) return null;
  const seconds = Math.max(0, Math.round((end - start) / 1000));
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  const rem = seconds % 60;
  return rem > 0 ? `${minutes}m ${rem}s` : `${minutes}m`;
}

export interface AgentsScreenProps {
  palette: Palette;
  panelRows: TasksPanelRow[];
  taskCursor: number;
  taskDetailOpen: boolean;
  sessionExecutions: Record<string, string>;
  teamRuns: TuiTeamRunSummary[];
  columns: number;
  rows?: number;
  /** Last log lines for the selected shell job (detail drawer). */
  shellLogPreview?: string;
}

/** Tasks screen: shell jobs + queued turns + team runs. */
export function AgentsScreen({
  palette,
  panelRows = [],
  taskCursor,
  taskDetailOpen,
  sessionExecutions,
  teamRuns,
  columns,
  rows,
  shellLogPreview,
}: AgentsScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  const clampedCursor = clampListCursor(taskCursor, panelRows.length);
  const selected = panelRows[clampedCursor];
  const selectedElapsed =
    selected?.kind === "turn"
      ? formatTaskElapsed(selected.task.startedAt, selected.task.finishedAt)
      : selected?.kind === "shell"
        ? formatTaskElapsed(selected.job.startedAt, selected.job.endedAt)
        : null;
  const reservedRows =
    (taskDetailOpen && selected ? 8 : 0) + (teamRuns.length > 0 ? 5 : 0) + 8;
  const viewport = computeListViewport({
    totalItems: panelRows.length,
    selectedIndex: clampedCursor,
    availableRows: availableListRows(rows, reservedRows, 4),
  });
  const slice = visibleSlice(panelRows, viewport);
  const runningSessions = Object.values(sessionExecutions).filter(
    (status) => status === "running",
  ).length;
  const queuedSessions = Object.values(sessionExecutions).filter(
    (status) => status === "queued",
  ).length;
  const sessionActivity = [
    runningSessions > 0 ? `${runningSessions} running` : "",
    queuedSessions > 0 ? `${queuedSessions} queued` : "",
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <>
      <Text color={palette.muted}>
        {truncateSingleLine(
          "↑↓ select · Enter details · X cancel turn or kill shell job · A start queued turn · shell jobs listed first",
          rowBudget,
        )}
      </Text>
      {panelRows.length === 0 ? (
        <Text color={palette.warning}>No tasks or shell jobs yet.</Text>
      ) : (
        <>
          {viewport.hasAbove && (
            <Text color={palette.muted}>
              {`↑ ${viewport.aboveCount} more above`}
            </Text>
          )}
          {slice.map(({ item: row, index }) => {
            if (row.kind === "shell") {
              const job = row.job;
              const icon =
                job.status === "running"
                  ? "▶"
                  : job.status === "exited"
                    ? "■"
                    : "⊘";
              const elapsed = formatTaskElapsed(job.startedAt, job.endedAt);
              const cmd = job.command.replace(/\s+/g, " ").trim();
              return (
                <Text
                  key={`shell-${job.id}`}
                  bold={index === clampedCursor}
                  color={
                    job.status === "running"
                      ? palette.accent
                      : index === clampedCursor
                        ? palette.accent
                        : palette.text
                  }
                >
                  {truncateSingleLine(
                    `${index === clampedCursor ? "▸" : " "} ${icon} [shell] ${cmd} [${job.status}]${job.pid ? ` pid=${job.pid}` : ""}${elapsed ? ` · ${elapsed}` : ""}`,
                    rowBudget,
                  )}
                </Text>
              );
            }
            const task = row.task;
            const icon =
              task.status === "running"
                ? "⠋"
                : task.status === "done"
                  ? "✓"
                  : task.status === "failed"
                    ? "✗"
                    : "○";
            const elapsed = formatTaskElapsed(task.startedAt, task.finishedAt);
            return (
              <Text
                key={`turn-${task.id}`}
                bold={index === clampedCursor}
                color={
                  task.status === "failed"
                    ? palette.error
                    : index === clampedCursor
                      ? palette.accent
                      : palette.text
                }
              >
                {truncateSingleLine(
                  `${index === clampedCursor ? "▸" : " "} ${icon} [turn] ${task.label} [${task.status}]${task.background ? " · background" : ""}${elapsed ? ` · ${elapsed}` : ""}`,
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
      {taskDetailOpen && selected?.kind === "turn" && (
        <Box
          flexDirection="column"
          marginTop={1}
          borderStyle="round"
          borderColor={palette.border}
          paddingX={1}
        >
          <Text bold color={palette.panelTitle}>
            {truncateSingleLine(
              `Turn task: ${selected.task.label}`,
              Math.max(18, rowBudget - 2),
            )}
          </Text>
          <Text color={palette.text}>
            {truncateSingleLine(
              `session: ${selected.task.sessionId} · id: ${selected.task.id} · status: ${selected.task.status} · created: ${selected.task.createdAt}`,
              Math.max(18, rowBudget - 2),
            )}
          </Text>
          {selected.task.startedAt && (
            <Text color={palette.muted}>
              {truncateSingleLine(
                `started: ${selected.task.startedAt}${selected.task.finishedAt ? ` · finished: ${selected.task.finishedAt}` : ""}${selectedElapsed ? ` · elapsed: ${selectedElapsed}` : ""}`,
                Math.max(18, rowBudget - 2),
              )}
            </Text>
          )}
        </Box>
      )}
      {taskDetailOpen && selected?.kind === "shell" && (
        <Box
          flexDirection="column"
          marginTop={1}
          borderStyle="round"
          borderColor={palette.border}
          paddingX={1}
        >
          <Text bold color={palette.panelTitle}>
            Shell job {selected.job.id}
          </Text>
          <Text color={palette.text}>
            {truncateSingleLine(selected.job.command, rowBudget - 2)}
          </Text>
          <Text color={palette.muted}>
            {truncateSingleLine(
              `status: ${selected.job.status} · pid: ${selected.job.pid ?? "—"} · log: ${selected.job.logPath}`,
              rowBudget - 2,
            )}
          </Text>
          {selected.job.followUpHint && (
            <Text color={palette.warning}>
              {truncateSingleLine(selected.job.followUpHint, rowBudget - 2)}
            </Text>
          )}
          {shellLogPreview && (
            <Text color={palette.muted}>
              {truncateSingleLine(shellLogPreview, rowBudget - 2)}
            </Text>
          )}
        </Box>
      )}
      {sessionActivity.length > 0 && (
        <Text color={palette.muted}>
          {truncateSingleLine(
            `Session activity · ${sessionActivity}`,
            rowBudget,
          )}
        </Text>
      )}
      {teamRuns.length > 0 && (
        <Box flexDirection="column" marginTop={1}>
          <Text bold color={palette.panelTitle}>
            Team runs
          </Text>
          {teamRuns.slice(0, 4).map((run) => (
            <Box key={run.runId} flexDirection="column">
              <Text color={palette.text}>
                {truncateSingleLine(
                  `${run.teamName} · ${run.status} · ${run.totalTokens} tok`,
                  rowBudget,
                )}
              </Text>
              {run.agents.map((ag) => (
                <Text key={ag.id} color={palette.muted}>
                  {truncateSingleLine(
                    `  ${ag.name} [${ag.status}]${ag.model ? ` ${ag.model}` : ""}${ag.currentTool ? ` · ${ag.currentTool}` : ""}${ag.worktreeDiff ? " · worktree diff (review only)" : ""}`,
                    Math.max(18, rowBudget - 2),
                  )}
                </Text>
              ))}
            </Box>
          ))}
        </Box>
      )}
    </>
  );
}
