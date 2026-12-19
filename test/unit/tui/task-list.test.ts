import { describe, expect, it } from "vitest";
import { buildTasksPanelRows } from "@/tui/task-list";
import type { TerminalJobRecord } from "@/safety/terminal-job-manager";

describe("buildTasksPanelRows", () => {
  it("lists shell jobs before turn tasks with running shells first", () => {
    const shells: TerminalJobRecord[] = [
      {
        id: "a",
        command: "sleep 9",
        cwd: "/w",
        pid: 1,
        status: "exited",
        exitCode: 0,
        signal: null,
        startedAt: "2020-01-01T00:00:00Z",
        logPath: "/w/.champ/jobs/a.log",
        truncated: false,
      },
      {
        id: "b",
        command: "npm test",
        cwd: "/w",
        pid: 2,
        status: "running",
        exitCode: null,
        signal: null,
        startedAt: "2020-01-01T00:01:00Z",
        logPath: "/w/.champ/jobs/b.log",
        truncated: false,
      },
    ];
    const rows = buildTasksPanelRows(shells, [
      {
        id: "t1",
        sessionId: "s",
        label: "fix tests",
        status: "queued",
        createdAt: "2020-01-01T00:02:00Z",
      },
    ]);
    expect(
      rows.map((r) => (r.kind === "shell" ? r.job.id : r.task.id)),
    ).toEqual(["b", "a", "t1"]);
  });
});
