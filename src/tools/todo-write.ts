/**
 * todo_write tool: lets the agent publish and update a structured execution plan
 * for the current task. Updates flow via `context.onPlanUpdate` to the UI/TUI Plan screen.
 */
import type { Tool, ToolExecutionContext, ToolResult } from "./types";

export type TodoItemStatus =
  | "pending"
  | "in_progress"
  | "completed"
  | "blocked";

export interface TodoItem {
  id: string;
  content: string;
  status: TodoItemStatus;
}

function mapStatus(
  status: TodoItemStatus,
): "pending" | "active" | "done" | "blocked" {
  switch (status) {
    case "in_progress":
      return "active";
    case "completed":
      return "done";
    case "blocked":
      return "blocked";
    case "pending":
    default:
      return "pending";
  }
}

export const todoWriteTool: Tool = {
  name: "todo_write",
  description:
    "Create or update the structured task checklist / execution plan for the current request. Keep one step in_progress at a time and mark steps completed as you finish them.",
  parameters: {
    type: "object",
    properties: {
      todos: {
        type: "array",
        description:
          "Ordered list of plan items, each with { id, content, status } where status is pending | in_progress | completed | blocked.",
        items: { type: "object" },
      },
    },
    required: ["todos"],
  },
  requiresApproval: false,

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const rawTodos = args.todos;
    if (!Array.isArray(rawTodos)) {
      return {
        success: false,
        output: 'todo_write: "todos" must be an array.',
      };
    }

    const validStatuses = new Set<TodoItemStatus>([
      "pending",
      "in_progress",
      "completed",
      "blocked",
    ]);
    const items: TodoItem[] = [];
    for (let i = 0; i < rawTodos.length; i++) {
      const entry = rawTodos[i] as Partial<TodoItem> | null;
      if (!entry || typeof entry !== "object") {
        return {
          success: false,
          output: `todo_write: todos[${i}] must be an object.`,
        };
      }
      const content =
        typeof entry.content === "string" ? entry.content.trim() : "";
      if (!content) {
        return {
          success: false,
          output: `todo_write: todos[${i}].content must be a non-empty string.`,
        };
      }
      const status: TodoItemStatus =
        typeof entry.status === "string" &&
        validStatuses.has(entry.status as TodoItemStatus)
          ? (entry.status as TodoItemStatus)
          : "pending";
      const id =
        typeof entry.id === "string" && entry.id.trim()
          ? entry.id.trim()
          : `step-${i + 1}`;
      items.push({ id, content, status });
    }

    context.onPlanUpdate?.(
      items.map((item) => ({
        id: item.id,
        text: item.content,
        status: mapStatus(item.status),
      })),
    );

    const summary = items
      .map((item) => `- [${item.status}] (${item.id}) ${item.content}`)
      .join("\n");
    return {
      success: true,
      output: summary
        ? `Updated plan (${items.length} step(s)):\n${summary}`
        : "Cleared plan (0 steps).",
    };
  },
};
