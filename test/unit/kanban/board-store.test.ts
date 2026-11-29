/**
 * Kanban board persistence must be atomic, validated and relocatable by env
 * so the same store works in CLI, compose, k8s and standalone modes.
 */
import { describe, it, expect, afterEach } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import {
  BoardStore,
  boardFilePath,
  TASK_STATUSES,
  type BoardTask,
} from "@/kanban/index";

const dirs: string[] = [];
function workspace(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-board-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  while (dirs.length) fs.rmSync(dirs.pop()!, { recursive: true, force: true });
});

describe("boardFilePath", () => {
  it("defaults inside the workspace and honours CHAMP_BOARD_FILE", () => {
    const ws = workspace();
    expect(boardFilePath(ws)).toBe(path.join(ws, ".champ", "board.json"));
    const previous = process.env.CHAMP_BOARD_FILE;
    try {
      process.env.CHAMP_BOARD_FILE = "/tmp/custom-board.json";
      expect(boardFilePath(ws)).toBe("/tmp/custom-board.json");
    } finally {
      if (previous === undefined) delete process.env.CHAMP_BOARD_FILE;
      else process.env.CHAMP_BOARD_FILE = previous;
    }
  });
});

describe("BoardStore", () => {
  it("adds tasks with a todo default and persists them atomically", async () => {
    const file = path.join(workspace(), "board.json");
    const store = new BoardStore(file);
    const task = await store.add("Write tests", "cover the fix");
    expect(task.status).toBe("todo");
    expect(task.title).toBe("Write tests");
    expect(fs.existsSync(file)).toBe(true);
    expect(
      fs.readdirSync(path.dirname(file)).some((f) => f.includes(".tmp-")),
    ).toBe(false);

    const reloaded = new BoardStore(file);
    expect((await reloaded.list()).map((t: BoardTask) => t.id)).toEqual([
      task.id,
    ]);
  });

  it("moves, assigns and removes tasks", async () => {
    const store = new BoardStore(path.join(workspace(), "board.json"));
    const task = await store.add("Task");
    const moved = await store.move(task.id, "in_progress");
    expect(moved.status).toBe("in_progress");
    const assigned = await store.assign(task.id, "reviewer");
    expect(assigned.assignee).toBe("reviewer");
    await store.remove(task.id);
    expect(await store.list()).toEqual([]);
  });

  it("rejects unknown ids and invalid statuses without mutating the board", async () => {
    const store = new BoardStore(path.join(workspace(), "board.json"));
    await expect(store.move("missing", "done")).rejects.toThrow("Unknown task");
    const task = await store.add("Task");
    await expect(store.move(task.id, "nope" as never)).rejects.toThrow(
      "Invalid status",
    );
    expect((await store.list())[0].status).toBe("todo");
  });

  it("rejects a corrupt board instead of silently replacing it", async () => {
    const file = path.join(workspace(), "board.json");
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, "{not json");
    const store = new BoardStore(file);
    await expect(store.list()).rejects.toThrow("Invalid board file");
    await expect(store.add("Task")).rejects.toThrow("Invalid board file");
  });

  it("lists every supported status in the documented order", () => {
    expect(TASK_STATUSES).toEqual(["todo", "in_progress", "blocked", "done"]);
  });
});
