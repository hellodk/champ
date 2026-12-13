import React from "react";
import { render } from "ink-testing-library";
import { describe, expect, it } from "vitest";
import {
  ActivityCard,
  buildActivityCardData,
} from "@/tui/components/ActivityCards";
import type { ToolRecord } from "@/tui/tool-events";
import { paletteFor } from "@/tui/theme";

describe("ActivityCards (#358)", () => {
  it("builds typed card data for read, edit, write, search, command, test, git, delegate, and mcp", () => {
    const cases: Array<{ record: ToolRecord; title: string; field: string }> = [
      {
        record: {
          start: { id: "1", name: "read_file", args: '{"path":"src/a.ts"}' },
          result: {
            id: "1",
            name: "read_file",
            output: "line 1",
            success: true,
            durationMs: 12,
          },
        },
        title: "File Read",
        field: "src/a.ts",
      },
      {
        record: {
          start: { id: "2", name: "edit_file", args: '{"path":"src/b.ts"}' },
          result: {
            id: "2",
            name: "edit_file",
            output: "updated",
            success: true,
            fileEditDiff: {
              path: "src/b.ts",
              oldContent: "a",
              newContent: "b",
            },
          },
        },
        title: "File Edit",
        field: "src/b.ts",
      },
      {
        record: {
          start: { id: "3", name: "write_file", args: '{"path":"src/c.ts"}' },
          result: {
            id: "3",
            name: "write_file",
            output: "written",
            success: true,
          },
        },
        title: "File Write",
        field: "src/c.ts",
      },
      {
        record: {
          start: {
            id: "4",
            name: "grep_search",
            args: '{"query":"foo","path":"src"}',
          },
          result: {
            id: "4",
            name: "grep_search",
            output: "1 match",
            success: true,
          },
        },
        title: "Search",
        field: "foo",
      },
      {
        record: {
          start: {
            id: "5",
            name: "run_terminal_cmd",
            args: '{"command":"npm test"}',
          },
          result: {
            id: "5",
            name: "run_terminal_cmd",
            output: "ok",
            success: false,
            exitCode: 1,
            stderr: "boom",
          },
        },
        title: "Command",
        field: "npm test",
      },
      {
        record: {
          start: { id: "6", name: "run_tests", args: '{"suite":"unit"}' },
          result: {
            id: "6",
            name: "run_tests",
            output: "done",
            success: true,
            testsSummary: { passed: 10, failed: 0, skipped: 1 },
          },
        },
        title: "Tests",
        field: "10 passed · 0 failed · 1 skipped",
      },
      {
        record: {
          start: { id: "7", name: "git", args: '{"subcommand":"status"}' },
          result: { id: "7", name: "git", output: "clean", success: true },
        },
        title: "Git",
        field: "status",
      },
      {
        record: {
          start: {
            id: "8",
            name: "delegate_task",
            args: '{"role":"Reviewer","task":"audit"}',
          },
          result: {
            id: "8",
            name: "delegate_task",
            output: "lgtm",
            success: true,
          },
        },
        title: "Delegation",
        field: "Reviewer",
      },
      {
        record: {
          start: {
            id: "9",
            name: "mcp_github_get_issue",
            args: '{"issue":358}',
          },
          result: {
            id: "9",
            name: "mcp_github_get_issue",
            output: "open",
            success: true,
          },
        },
        title: "MCP Tool",
        field: "github",
      },
    ];

    for (const item of cases) {
      const data = buildActivityCardData(item.record);
      expect(data.title).toBe(item.title);
      expect(data.fields.some((f) => f.value.includes(item.field))).toBe(true);
    }
  });

  it("redacts secrets and bounds long output in ActivityCard rendering", () => {
    const record: ToolRecord = {
      start: {
        id: "cmd-1",
        name: "bash",
        args: '{"command":"curl -H \'Authorization: Bearer secret_token_123456\' https://api.example.com"}',
      },
      result: {
        id: "cmd-1",
        name: "bash",
        output: `API_KEY=sk-1234567890abcdef ${"x".repeat(400)}`,
        success: false,
        exitCode: 2,
        durationMs: 2500,
        approval: "approved",
      },
    };

    const view = render(
      <ActivityCard
        record={record}
        palette={paletteFor("dark", { NO_COLOR: "1" })}
        columns={100}
        maxOutputChars={80}
      />,
    );
    const frame = view.lastFrame() ?? "";
    view.unmount();

    expect(frame).toContain("Command · bash");
    expect(frame).toContain("failed");
    expect(frame).toContain("2.5s");
    expect(frame).toContain("approval:approved");
    expect(frame).toContain("[redacted]");
    expect(frame).toContain("chars truncated");
    expect(frame).not.toContain("secret_token_123456");
    expect(frame).not.toContain("sk-1234567890abcdef");
    expect(frame).not.toMatch(/\u001b\[[0-9;]*m/);
  });
});
