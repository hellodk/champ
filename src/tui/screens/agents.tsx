import { Box, Text } from "../ink-style";
import { truncateSingleLine } from "../chrome";
import {
  availableListRows,
  clampListCursor,
  computeListViewport,
  visibleSlice,
} from "../list-viewport";
import type { TuiTeamRunSummary } from "../runtime";
import type { TuiTask } from "../tasks";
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
  tasks: TuiTask[];
  taskCursor: number;
  taskDetailOpen: boolean;
  sessionExecutions: Record<string, string>;
  teamRuns: TuiTeamRunSummary[];
  columns: number;
  rows?: number;
}

/** Agents, background tasks, and team runs screen. */
export function AgentsScreen({
  palette,
  tasks,
  taskCursor,
  taskDetailOpen,
  sessionExecutions,
  teamRuns,
  columns,
  rows,
}: AgentsScreenProps) {
  const rowBudget = Math.max(20, columns - 6);
  const clampedCursor = clampListCursor(taskCursor, tasks.length);
  const selectedTask = tasks[clampedCursor];
  const selectedElapsed = selectedTask
    ? formatTaskElapsed(selectedTask.startedAt, selectedTask.finishedAt)
    : null;
  const reservedRows =
    (taskDetailOpen && selectedTask ? 6 : 0) +
    (teamRuns.length > 0 ? 5 : 0) +
    8;
  const viewport = computeListViewport({
    totalItems: tasks.length,
    selectedIndex: clampedCursor,
    availableRows: availableListRows(rows, reservedRows, 4),
  });
  const slice = visibleSlice(tasks, viewport);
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
          "↑↓ select · PgUp/PgDn · Enter details · A start · X cancel · background tasks stay queued per session",
          rowBudget,
        )}
      </Text>
      {tasks.length === 0 ? (
        <Text color={palette.warning}>No tasks yet.</Text>
      ) : (
        <>
          {viewport.hasAbove && (
            <Text color={palette.muted}>
              {`↑ ${viewport.aboveCount} more above`}
            </Text>
          )}
          {slice.map(({ item: task, index }) => {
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
                key={task.id}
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
                  `${index === clampedCursor ? "▸" : " "} ${icon} ${task.label} [${task.status}]${task.background ? " · background" : ""}${elapsed ? ` · ${elapsed}` : ""}`,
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
      {taskDetailOpen && selectedTask && (
        <Box
          flexDirection="column"
          marginTop={1}
          borderStyle="round"
          borderColor={palette.border}
          paddingX={1}
        >
          <Text bold color={palette.panelTitle}>
            {truncateSingleLine(
              `Task: ${selectedTask.label} (${selectedTask.id})`,
              Math.max(18, rowBudget - 2),
            )}
          </Text>
          <Text color={palette.text}>
            {truncateSingleLine(
              `session: ${selectedTask.sessionId} · status: ${selectedTask.status} · created: ${selectedTask.createdAt}`,
              Math.max(18, rowBudget - 2),
            )}
          </Text>
          {selectedTask.startedAt && (
            <Text color={palette.muted}>
              {truncateSingleLine(
                `started: ${selectedTask.startedAt}${selectedTask.finishedAt ? ` · finished: ${selectedTask.finishedAt}` : ""}${selectedElapsed ? ` · elapsed: ${selectedElapsed}` : ""}`,
                Math.max(18, rowBudget - 2),
              )}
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
