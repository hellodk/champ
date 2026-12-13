import { describe, expect, it } from "vitest";
import { buildToolCardModel, toolFamily } from "@/tui/tool-card-model";
import type { ToolRecord } from "@/tui/tool-events";

const base = (name: string, args: Record<string, unknown>, result?: Partial<NonNullable<ToolRecord["result"]>>): ToolRecord => ({
  start: { id: "test-id", name, args: JSON.stringify(args), startedAt: "2026-12-13T00:00:00Z" },
  ...(result ? { result: { id: "test-id", name, output: "ok", success: true, ...result } } : {}),
});

describe("typed tool activity cards (#358)", () => {
  it("categorizes all requested tool families", () => {
    expect(toolFamily("read_file")).toBe("file");
    expect(toolFamily("grep_search")).toBe("search");
    expect(toolFamily("run_terminal_cmd")).toBe("shell");
    expect(toolFamily("run_tests")).toBe("test");
    expect(toolFamily("git")).toBe("git");
    expect(toolFamily("delegate_task")).toBe("delegate");
    expect(toolFamily("mcp_github_search")).toBe("mcp");
    expect(toolFamily("web_search")).toBe("web");
  });
  it("exposes target, running/success/failure/interruption and bounded details", () => {
    expect(buildToolCardModel(base("read_file", { path: "src/a.ts" })).status).toBe("running");
    expect(buildToolCardModel(base("run_tests", { target: "test/unit" }, { testsSummary: { passed: 4, failed: 1, skipped: 2 } })).testOutcome).toContain("1 failed");
    expect(buildToolCardModel(base("run_terminal_cmd", { command: "pnpm test" }, { success: false, error: "command cancelled" })).status).toBe("interrupted");
    const failed = buildToolCardModel(base("git", { action: "status" }, { success: false, error: "secret=not-visible" }), 40);
    expect(failed.status).toBe("failed");
    expect(JSON.stringify(failed)).not.toContain("not-visible");
  });
  it("keeps file, search, shell and MCP targets structured", () => {
    expect(buildToolCardModel(base("edit_file", { path: "src/a.ts" })).target).toBe("src/a.ts");
    expect(buildToolCardModel(base("grep_search", { query: "TODO" })).target).toBe("TODO");
    expect(buildToolCardModel(base("bash", { command: "pnpm test" })).target).toBe("pnpm test");
    expect(buildToolCardModel(base("mcp_github_search", { server: "github", tool: "search" })).target).toBe("github");
  });
});
