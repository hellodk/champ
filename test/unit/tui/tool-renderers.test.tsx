import React from "react";
import { render } from "ink-testing-library";
import { describe, expect, it } from "vitest";
import { ActivityCard } from "@/tui/components/ActivityCards";
import { displayWidth } from "@/tui/display-width";
import { Box } from "@/tui/ink-style";
import { paletteFor } from "@/tui/theme";
import type { ToolRecord } from "@/tui/tool-events";
import {
  renderToolCardData,
  renderToolDetailLines,
} from "@/tui/tool-renderers";

interface FamilyCase {
  family: string;
  toolName: string;
  args: Record<string, unknown>;
  expectedTitle: string;
  expectedFieldLabel: string;
}

const FAMILIES: FamilyCase[] = [
  {
    family: "file-read",
    toolName: "read_file",
    args: { path: "src/tui/app.tsx" },
    expectedTitle: "File Read",
    expectedFieldLabel: "target",
  },
  {
    family: "file-edit",
    toolName: "edit_file",
    args: { path: "src/tui/chrome.ts" },
    expectedTitle: "File Edit",
    expectedFieldLabel: "file",
  },
  {
    family: "file-write",
    toolName: "write_file",
    args: { path: "docs/notes.md" },
    expectedTitle: "File Write",
    expectedFieldLabel: "file",
  },
  {
    family: "search",
    toolName: "grep_search",
    args: { query: "renderToolCardData", path: "src/tui" },
    expectedTitle: "Search",
    expectedFieldLabel: "query",
  },
  {
    family: "shell",
    toolName: "run_terminal_cmd",
    args: { command: "pnpm run test:unit" },
    expectedTitle: "Command",
    expectedFieldLabel: "command",
  },
  {
    family: "test",
    toolName: "run_tests",
    args: { suite: "test/unit/tui" },
    expectedTitle: "Tests",
    expectedFieldLabel: "target",
  },
  {
    family: "git",
    toolName: "git",
    args: { subcommand: "status --short" },
    expectedTitle: "Git",
    expectedFieldLabel: "git",
  },
  {
    family: "delegate",
    toolName: "delegate_task",
    args: { role: "Code Reviewer", task: "Inspect diff" },
    expectedTitle: "Delegation",
    expectedFieldLabel: "agent",
  },
  {
    family: "mcp",
    toolName: "mcp_github_list_prs",
    args: { repo: "hellodk/champ" },
    expectedTitle: "MCP Tool",
    expectedFieldLabel: "server",
  },
];

describe("typed per-family tool renderers (#358)", () => {
  it.each(FAMILIES)(
    "handles running, success, failure, and missing-result states for $family",
    ({ toolName, args, expectedTitle, expectedFieldLabel }) => {
      const running: ToolRecord = {
        start: { id: "r1", name: toolName, args: JSON.stringify(args) },
      };
      const runningData = renderToolCardData({ record: running });
      expect(runningData.title).toBe(expectedTitle);
      expect(runningData.status).toBe("running");
      expect(runningData.outputPreview).toBe("(pending)");
      expect(
        runningData.fields.some((f) => f.label === expectedFieldLabel),
      ).toBe(true);

      const success: ToolRecord = {
        start: running.start,
        result: {
          id: "r1",
          name: toolName,
          output: "completed ok",
          success: true,
          durationMs: 42,
          ...(toolName === "run_tests"
            ? { testsSummary: { passed: 4, failed: 0, skipped: 1 } }
            : {}),
        },
      };
      const successData = renderToolCardData({ record: success });
      expect(successData.status).toBe("done");
      expect(successData.outputPreview).toBe("completed ok");

      const failure: ToolRecord = {
        start: running.start,
        result: {
          id: "r1",
          name: toolName,
          output: "",
          success: false,
          exitCode: 1,
          error: "command failed with API_KEY=sk-secret1234567890",
        },
      };
      const failureData = renderToolCardData({ record: failure });
      expect(failureData.status).toBe("failed");
      expect(failureData.fields.some((f) => f.label === "error")).toBe(true);
      const errField = failureData.fields.find((f) => f.label === "error")!;
      expect(errField.value).toContain("[redacted]");
      expect(errField.value).not.toContain("sk-secret1234567890");

      const missingOutput: ToolRecord = {
        start: running.start,
        result: {
          id: "r1",
          name: toolName,
          output: "",
          success: true,
        },
      };
      const missingData = renderToolCardData({ record: missingOutput });
      expect(missingData.status).toBe("done");
      expect(missingData.outputPreview).toBeUndefined();
    },
  );

  it("uses ToolPreview without parsing presentation strings and clamps output width", () => {
    const record: ToolRecord = {
      start: { id: "p1", name: "edit_file", args: "{}" },
      result: { id: "p1", name: "edit_file", output: "applied", success: true },
    };
    const data = renderToolCardData({
      record,
      preview: {
        type: "diff",
        content: "--- a/src/x.ts\n+++ b/src/x.ts\n-old\n+new",
        targetPaths: ["src/x.ts"],
      },
    });
    expect(data.fields.find((f) => f.label === "file")?.value).toBe("src/x.ts");
    expect(data.fields.find((f) => f.label === "diff")?.value).toContain(
      "+new",
    );

    const lines = renderToolDetailLines(record, {
      preview: {
        type: "diff",
        content: "+added_line",
        targetPaths: ["src/x.ts"],
      },
    });
    expect(
      lines.some((l) => l.label === "diff" && l.value.includes("+added_line")),
    ).toBe(true);

    const view = render(
      <Box width={60}>
        <ActivityCard
          record={{
            start: {
              id: "w1",
              name: "bash",
              args: JSON.stringify({ command: "echo " + "a".repeat(120) }),
            },
            result: {
              id: "w1",
              name: "bash",
              output: "日本語🚀 " + "x".repeat(120),
              success: true,
            },
          }}
          palette={paletteFor("dark", { NO_COLOR: "1" })}
          columns={60}
        />
      </Box>,
    );
    const frameLines = (view.lastFrame() ?? "").split("\n");
    view.unmount();
    for (const line of frameLines) {
      expect(displayWidth(line)).toBeLessThanOrEqual(60);
    }
  });
});
