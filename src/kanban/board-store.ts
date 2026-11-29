/**
 * File-backed Kanban board.
 *
 * Writes go through a temp file plus rename so a crash cannot leave a
 * half-written board behind. Every mutation is serialized per instance and
 * validated before it is persisted.
 */
import { randomUUID } from "crypto";
import { promises as fs } from "fs";
import * as path from "path";
import {
  isTaskStatus,
  type Board,
  type BoardTask,
  type TaskStatus,
} from "./types";

export const BOARD_VERSION = 1 as const;

/** CHAMP_BOARD_FILE makes the board relocatable in compose/k8s/standalone. */
export function boardFilePath(workspaceRoot: string): string {
  const override = process.env.CHAMP_BOARD_FILE;
  if (override && override.trim()) return override;
  return path.join(workspaceRoot, ".champ", "board.json");
}

function emptyBoard(): Board {
  return { version: BOARD_VERSION, tasks: [] };
}

function parseBoard(raw: string): Board {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error("Invalid board file: malformed JSON");
  }
  if (
    typeof parsed !== "object" ||
    parsed === null ||
    (parsed as Board).version !== BOARD_VERSION ||
    !Array.isArray((parsed as Board).tasks)
  ) {
    throw new Error(
      "Invalid board file: expected version 1 with a tasks array",
    );
  }
  for (const task of (parsed as Board).tasks) {
    if (
      typeof task !== "object" ||
      task === null ||
      typeof task.id !== "string" ||
      typeof task.title !== "string" ||
      !isTaskStatus(task.status)
    ) {
      throw new Error("Invalid board file: malformed task");
    }
  }
  return parsed as Board;
}

export class BoardStore {
  private queue: Promise<void> = Promise.resolve();

  constructor(private readonly filePath: string) {}

  private transact<T>(work: (board: Board) => T | Promise<T>): Promise<T> {
    const result = this.queue.then(async () => {
      const board = await this.loadUnsafe();
      const value = await work(board);
      await this.saveUnsafe(board);
      return value;
    });
    this.queue = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }

  private async loadUnsafe(): Promise<Board> {
    let raw: string;
    try {
      raw = await fs.readFile(this.filePath, "utf8");
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return emptyBoard();
      throw err;
    }
    return parseBoard(raw);
  }

  private async saveUnsafe(board: Board): Promise<void> {
    await fs.mkdir(path.dirname(this.filePath), { recursive: true });
    const temp = `${this.filePath}.tmp-${randomUUID()}`;
    try {
      await fs.writeFile(temp, `${JSON.stringify(board, null, 2)}\n`, "utf8");
      await fs.rename(temp, this.filePath);
    } catch (err) {
      await fs.rm(temp, { force: true }).catch(() => undefined);
      throw err;
    }
  }

  async list(status?: TaskStatus): Promise<BoardTask[]> {
    const board = await this.loadUnsafe();
    const tasks = status
      ? board.tasks.filter((task) => task.status === status)
      : board.tasks;
    return tasks.map((task) => ({ ...task }));
  }

  add(title: string, description = ""): Promise<BoardTask> {
    if (!title.trim())
      return Promise.reject(new Error("Task title is required"));
    return this.transact((board) => {
      const now = new Date().toISOString();
      const task: BoardTask = {
        id: randomUUID(),
        title: title.trim(),
        description,
        status: "todo",
        createdAt: now,
        updatedAt: now,
      };
      board.tasks.push(task);
      return { ...task };
    });
  }

  move(id: string, status: TaskStatus): Promise<BoardTask> {
    if (!isTaskStatus(status)) {
      return Promise.reject(new Error(`Invalid status: ${String(status)}`));
    }
    return this.transact((board) => {
      const task = board.tasks.find((candidate) => candidate.id === id);
      if (!task) throw new Error(`Unknown task: ${id}`);
      task.status = status;
      task.updatedAt = new Date().toISOString();
      return { ...task };
    });
  }

  assign(id: string, assignee: string): Promise<BoardTask> {
    return this.transact((board) => {
      const task = board.tasks.find((candidate) => candidate.id === id);
      if (!task) throw new Error(`Unknown task: ${id}`);
      task.assignee = assignee;
      task.updatedAt = new Date().toISOString();
      return { ...task };
    });
  }

  remove(id: string): Promise<void> {
    return this.transact((board) => {
      const index = board.tasks.findIndex((candidate) => candidate.id === id);
      if (index === -1) throw new Error(`Unknown task: ${id}`);
      board.tasks.splice(index, 1);
    });
  }
}
