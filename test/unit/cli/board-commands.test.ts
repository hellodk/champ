/**
 * Kanban CLI surface: parsing is strict and the handler persists real state.
 */
import { describe, it, expect, afterEach } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { parseCliArgs, USAGE } from "@/cli/args";
import { runBoardCommand, EXIT_OK, EXIT_USAGE } from "@/cli/board-commands";

const dirs: string[] = [];
afterEach(() => {
  while (dirs.length) fs.rmSync(dirs.pop()!, { recursive: true, force: true });
  delete process.env.CHAMP_BOARD_FILE;
});

function setup() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-board-cli-"));
  dirs.push(dir);
  process.env.CHAMP_BOARD_FILE = path.join(dir, "board.json");
  const out: string[] = [];
  const err: string[] = [];
  return {
    dir,
    out,
    err,
    run: (argv: string[]) => {
      const parsed = parseCliArgs(argv, { cwd: dir, stdinIsTTY: true });
      if (parsed.kind !== "board-command") {
        throw new Error(`expected board-command, got ${parsed.kind}`);
      }
      return runBoardCommand(parsed.command, {
        cwd: dir,
        json: true,
        stdout: (s) => out.push(s),
        stderr: (s) => err.push(s),
      });
    },
  };
}

describe("champ board parsing", () => {
  it("parses all five subcommands", () => {
    const cases: Array<[string[], Record<string, unknown>]> = [
      [["board", "list"], { name: "list" }],
      [["board", "list", "done"], { name: "list", status: "done" }],
      [
        ["board", "add", "Title", "Details"],
        { name: "add", title: "Title", description: "Details" },
      ],
      [
        ["board", "move", "id1", "done"],
        { name: "move", id: "id1", status: "done" },
      ],
      [
        ["board", "assign", "id1", "dev"],
        { name: "assign", id: "id1", assignee: "dev" },
      ],
      [["board", "remove", "id1"], { name: "remove", id: "id1" }],
    ];
    for (const [argv, command] of cases) {
      const result = parseCliArgs(argv, { cwd: "/tmp/ws", stdinIsTTY: true });
      expect(result.kind).toBe("board-command");
      if (result.kind !== "board-command") throw new Error("unreachable");
      expect(result.command).toEqual(command);
    }
  });

  it("rejects bad subcommands, statuses and interactive modes", () => {
    for (const argv of [
      ["board"],
      ["board", "nope"],
      ["board", "list", "nope"],
      ["board", "move", "id1", "nope"],
      ["board", "add"],
      ["board", "list", "--tui"],
    ]) {
      expect(
        parseCliArgs(argv, { cwd: "/tmp/ws", stdinIsTTY: true }).kind,
      ).toBe("error");
    }
  });

  it("documents the board command in USAGE", () => {
    expect(USAGE).toContain("champ board list");
  });
});

describe("champ board handler", () => {
  it("adds, moves and lists tasks with real persistence", async () => {
    const ctx = setup();
    expect(await ctx.run(["board", "add", "Fix bug", "repro first"])).toBe(
      EXIT_OK,
    );
    const listed = ctx.out.join("");
    const taskId = JSON.parse(listed).id as string;
    expect(taskId).toBeTruthy();

    ctx.out.length = 0;
    expect(await ctx.run(["board", "move", taskId, "done"])).toBe(EXIT_OK);
    ctx.out.length = 0;
    expect(await ctx.run(["board", "list", "done"])).toBe(EXIT_OK);
    expect(JSON.parse(ctx.out.join(""))[0].status).toBe("done");
  });

  it("reports an unknown task as a usage error", async () => {
    const ctx = setup();
    expect(await ctx.run(["board", "remove", "missing"])).toBe(EXIT_USAGE);
    expect(ctx.err.join("")).toContain("Unknown task");
  });
});
