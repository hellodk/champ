/**
 * Unified Tasks panel rows: background shell jobs (B2) + queued agent turns.
 */
import type { TerminalJobRecord } from "../safety/terminal-job-manager";
import type { TuiTask } from "./tasks";

export type TasksPanelRow =
  | { kind: "shell"; job: TerminalJobRecord }
  | { kind: "turn"; task: TuiTask };

function shellSortKey(job: TerminalJobRecord): number {
  if (job.status === "running") return 0;
  if (job.status === "exited") return 1;
  return 2;
}

export function buildTasksPanelRows(
  shellJobs: readonly TerminalJobRecord[],
  turnTasks: readonly TuiTask[],
): TasksPanelRow[] {
  const shells = [...shellJobs].sort((a, b) => {
    const byStatus = shellSortKey(a) - shellSortKey(b);
    if (byStatus !== 0) return byStatus;
    return a.startedAt.localeCompare(b.startedAt);
  });
  return [
    ...shells.map((job) => ({ kind: "shell" as const, job })),
    ...turnTasks.map((task) => ({ kind: "turn" as const, task })),
  ];
}

export function rowKey(row: TasksPanelRow): string {
  return row.kind === "shell" ? `shell:${row.job.id}` : `turn:${row.task.id}`;
}
