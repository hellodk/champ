/**
 * CLI surface for the Kanban board. Pure file-backed state: no provider, no
 * session and no agent run is needed, so these commands work before setup.
 */
import {
  BoardStore,
  boardFilePath,
  isTaskStatus,
  type BoardTask,
  type TaskStatus,
} from "../kanban/index";

export const EXIT_OK = 0;
export const EXIT_FAILURE = 1;
export const EXIT_USAGE = 2;

export type BoardCommand =
  | { name: "list"; status?: TaskStatus }
  | { name: "add"; title: string; description?: string }
  | { name: "move"; id: string; status: TaskStatus }
  | { name: "assign"; id: string; assignee: string }
  | { name: "remove"; id: string };

export interface BoardCommandDeps {
  cwd: string;
  stdout: (text: string) => void;
  stderr: (text: string) => void;
  json?: boolean;
}

function render(value: BoardTask | BoardTask[] | { removed: string }): string {
  if ("removed" in value) return `removed ${value.removed}\n`;
  const tasks = Array.isArray(value) ? value : [value];
  if (tasks.length === 0) return "no tasks\n";
  return `${tasks
    .map((task) =>
      [
        task.id,
        task.status,
        task.title,
        task.assignee ? `@${task.assignee}` : "",
      ]
        .filter(Boolean)
        .join("  "),
    )
    .join("\n")}\n`;
}

export async function runBoardCommand(
  command: BoardCommand,
  deps: BoardCommandDeps,
): Promise<number> {
  const store = new BoardStore(boardFilePath(deps.cwd));
  try {
    let result: BoardTask | BoardTask[] | { removed: string };
    switch (command.name) {
      case "list":
        result = await store.list(command.status);
        break;
      case "add":
        result = await store.add(command.title, command.description ?? "");
        break;
      case "move":
        if (!isTaskStatus(command.status)) {
          throw new Error(`Invalid status: ${String(command.status)}`);
        }
        result = await store.move(command.id, command.status);
        break;
      case "assign":
        result = await store.assign(command.id, command.assignee);
        break;
      case "remove":
        await store.remove(command.id);
        result = { removed: command.id };
        break;
    }
    deps.stdout(deps.json ? `${JSON.stringify(result)}\n` : render(result));
    return EXIT_OK;
  } catch (err) {
    deps.stderr(`champ: ${err instanceof Error ? err.message : String(err)}\n`);
    return EXIT_USAGE;
  }
}
