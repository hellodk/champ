import { Box, Text } from "../ink-style";
import { truncateSingleLine } from "../chrome";
import type { TuiTeamRunSummary } from "../runtime";
import type { TuiTask } from "../tasks";
import type { Palette } from "../theme";
import { computeListViewport } from "../list-viewport";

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
  availableRows?: number;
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
  availableRows = 12,
}: AgentsScreenProps) {
  const selectedTask =
    tasks[Math.min(taskCursor, Math.max(0, tasks.length - 1))];
  const selectedElapsed = selectedTask
    ? formatTaskElapsed(selectedTask.startedAt, selectedTask.finishedAt)
    : null;
  const runningSessions = Object.values(sessionExecutions).filter(
    (status) => status === "running",
  ).length;
  const queuedSessions = Object.values(sessionExecutions).filter(
    (status) => status === "queued",
  ).length;
  const taskViewport = computeListViewport(tasks.length, taskCursor, Math.max(1, availableRows - 5));
  const visibleTasks = tasks.slice(taskViewport.start, taskViewport.end);
  const sessionActivity = [
    runningSessions > 0 ? `${runningSessions} running` : "",
    queuedSessions > 0 ? `${queuedSessions} queued` : "",
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <>
      <Text color={palette.muted}>
        ↑↓ select · Enter details · A start · X cancel · background tasks stay
        queued per session
      </Text>
      {tasks.length === 0 ? (
        <Text color={palette.warning}>No tasks yet.</Text>
      ) : (
        visibleTasks.map((task, offset) => {
          const index = taskViewport.start + offset;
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
              bold={index === taskCursor}
              color={
                task.status === "failed"
                  ? palette.error
                  : index === taskCursor
                    ? palette.accent
                    : palette.text
              }
            >
              {truncateSingleLine(
                `${index === taskCursor ? "▸" : " "} ${icon} ${task.label} [${task.status}]${task.background ? " · background" : ""}${elapsed ? ` · ${elapsed}` : ""}`,
                Math.max(32, columns - 6),
              )}
            </Text>
          );
        })
      )}
      {tasks.length > visibleTasks.length && (
        <Text color={palette.muted}>{`Tasks ${taskViewport.start + 1}-${taskViewport.end} of ${tasks.length} · PgUp/PgDn`}</Text>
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
            {`Task: ${selectedTask.label} (${selectedTask.id})`}
          </Text>
          <Text color={palette.text}>
            {`session: ${selectedTask.sessionId} · status: ${selectedTask.status} · created: ${selectedTask.createdAt}`}
          </Text>
          {selectedTask.startedAt && (
            <Text color={palette.muted}>
              {`started: ${selectedTask.startedAt}${selectedTask.finishedAt ? ` · finished: ${selectedTask.finishedAt}` : ""}${selectedElapsed ? ` · elapsed: ${selectedElapsed}` : ""}`}
            </Text>
          )}
        </Box>
      )}
      {sessionActivity.length > 0 && (
        <Text color={palette.muted}>
          {`Session activity · ${sessionActivity}`}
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
                  Math.max(32, columns - 6),
                )}
              </Text>
              {run.agents.map((ag) => (
                <Text key={ag.id} color={palette.muted}>
                  {truncateSingleLine(
                    `  ${ag.name} [${ag.status}]${ag.model ? ` ${ag.model}` : ""}${ag.currentTool ? ` · ${ag.currentTool}` : ""}${ag.worktreeDiff ? " · worktree diff (review only)" : ""}`,
                    Math.max(32, columns - 8),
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
