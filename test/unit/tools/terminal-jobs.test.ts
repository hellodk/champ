import { describe, expect, it } from "vitest";
import { listTerminalJobsTool } from "@/tools/terminal-jobs";
import type { ToolExecutionContext } from "@/tools/types";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";

describe("terminal job tools", () => {
  it("list_terminal_jobs returns empty state", async () => {
    const workspace = fs.mkdtempSync(path.join(os.tmpdir(), "term-tools-"));
    const context: ToolExecutionContext = {
      workspaceRoot: workspace,
      abortSignal: new AbortController().signal,
      reportProgress: () => {},
      requestApproval: async () => true,
    };
    const result = await listTerminalJobsTool.execute({}, context);
    expect(result.success).toBe(true);
    expect(result.output).toContain("No background");
    fs.rmSync(workspace, { recursive: true, force: true });
  });
});
