/** Kanban task board model shared by the CLI and any host UI. */

export const TASK_STATUSES = [
  "todo",
  "in_progress",
  "blocked",
  "done",
] as const;
export type TaskStatus = (typeof TASK_STATUSES)[number];

export interface BoardTask {
  id: string;
  title: string;
  description: string;
  status: TaskStatus;
  assignee?: string;
  /** UTC ISO-8601; frontends convert for display. */
  createdAt: string;
  updatedAt: string;
}

export interface Board {
  version: 1;
  tasks: BoardTask[];
}

export function isTaskStatus(value: unknown): value is TaskStatus {
  return (
    typeof value === "string" &&
    (TASK_STATUSES as readonly string[]).includes(value)
  );
}
