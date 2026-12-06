import React from "react";
import { render } from "ink-testing-library";
import { describe, expect, it, vi } from "vitest";
import { App } from "@/tui/app";
import type { TuiRuntime } from "@/tui/runtime";

function runtime(overrides: Partial<TuiRuntime> = {}): TuiRuntime {
  return {
    header: {
      version: "test",
      model: "test-model",
      workspace: "/repo",
      sessionId: "sess_1",
    },
    initialEndpoints: [],
    initialScreen: "chat",
    submit: vi.fn(async () => ({ text: "", aborted: false })),
    abort: vi.fn(),
    refreshEndpoints: vi.fn(async () => []),
    addEndpoint: vi.fn(async () => "ok"),
    updateEndpoint: vi.fn(async () => "updated"),
    selectModel: vi.fn(async () => "ok"),
    testEndpoint: vi.fn(async () => "ok"),
    validate: vi.fn(async () => []),
    doctor: vi.fn(async () => ({ healthy: true, lines: [] })),
    exportRedacted: vi.fn(async () => "{}"),
    exit: vi.fn(),
    ...overrides,
  };
}

async function ready(view: ReturnType<typeof render>): Promise<void> {
  await vi.waitFor(() => {
    expect(view.lastFrame()).toContain("type a message");
  });
  await new Promise((resolve) => setTimeout(resolve, 50));
}

async function tabTo(view: ReturnType<typeof render>, count: number) {
  for (let i = 0; i < count; i += 1) {
    view.stdin.write("\t");
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
}

describe("TUI session and review screens (#148)", () => {
  it("renders Sessions and Review tabs", async () => {
    const view = render(<App runtime={runtime()} />);
    await ready(view);
    await tabTo(view, 1);
    expect(view.lastFrame()).toMatch(/Agents|Sessions/);
    await tabTo(view, 1);
    expect(view.lastFrame()).toMatch(/Models|Review/);
    view.unmount();
  });

  it("lists sessions and resumes the selected one", async () => {
    const rt = runtime({
      listSessions: vi.fn(async () => [
        {
          id: "sess_2",
          label: "fix parser",
          updatedAt: "2026-11-24T10:00:00Z",
        },
      ]),
      resumeSession: vi.fn(async () => ({
        summary: "resumed sess_2",
        messages: [
          { role: "user" as const, text: "fix parser" },
          { role: "assistant" as const, text: "done" },
        ],
      })),
    });
    const rt2 = {
      ...rt,
      initialScreen: "sessions" as const,
    };
    const view = render(<App runtime={rt2} />);
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("fix parser");
    });
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(rt.resumeSession).toHaveBeenCalledWith("sess_2");
    });
    view.unmount();
  });

  it("filters sessions by message preview and resumes the filtered row (#192)", async () => {
    const rt = runtime({
      listSessions: vi.fn(async () => [
        {
          id: "sess_2",
          label: "fix parser",
          updatedAt: "2026-11-24T10:00:00Z",
          preview: "investigate markdown tokens",
        },
        {
          id: "sess_3",
          label: "plan release",
          updatedAt: "2026-11-23T10:00:00Z",
          preview: "draft v2.3 checklist",
        },
      ]),
      resumeSession: vi.fn(async () => ({
        summary: "resumed sess_2",
        messages: [{ role: "user" as const, text: "fix parser" }],
      })),
    });
    const rt2 = { ...rt, initialScreen: "sessions" as const };
    const view = render(<App runtime={rt2} />);
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("plan release");
    });
    for (const char of "markdown") {
      view.stdin.write(char);
      await new Promise((resolve) => setTimeout(resolve, 15));
    }
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("fix parser");
      expect(frame).not.toContain("plan release");
    });
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(rt.resumeSession).toHaveBeenCalledWith("sess_2");
    });
    view.unmount();
  });

  it("accepts and rejects recorded diffs from the Review screen", async () => {
    const rt = runtime({
      listReviews: vi.fn(async () => [
        {
          id: "rev_1",
          status: "pending",
          files: 1,
          summary: "a.txt",
        },
      ]),
      acceptReview: vi.fn(async () => "accepted"),
      rejectReview: vi.fn(async () => "rejected"),
    });
    const rt2 = { ...rt, initialScreen: "review" as const };
    const view = render(<App runtime={rt2} />);
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("rev_1");
    });
    view.stdin.write("a");
    await vi.waitFor(() => {
      expect(rt.acceptReview).toHaveBeenCalledWith("rev_1");
    });
    view.stdin.write("r");
    await vi.waitFor(() => {
      expect(rt.rejectReview).toHaveBeenCalledWith("rev_1");
    });
    view.unmount();
  });

  it("shows the selected review hunks", async () => {
    const rt = runtime({
      initialScreen: "review",
      listReviews: vi.fn(async () => [
        {
          id: "rev_1",
          status: "pending",
          files: 1,
          summary: "src/a.ts",
          diffs: [
            {
              path: "src/a.ts",
              diff: "-const old = 1;\n+const next = 2;",
            },
          ],
        },
      ]),
    });
    const view = render(<App runtime={rt} />);
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("rev_1");
    });
    expect(view.lastFrame()).toContain("-const old = 1;");
    expect(view.lastFrame()).toContain("+const next = 2;");
    view.unmount();
  });

  it("shows the approval diff and treats Escape as deny", async () => {
    let decision: boolean | undefined;
    const rt = runtime({
      submit: vi.fn(async (_text, _events, requestApproval) => {
        decision = await requestApproval("Tool edit_file wants to run", {
          type: "diff",
          content: "-const old = 1;\n+const next = 2;",
          label: "Edit: src/a.ts",
        });
        return { text: "", aborted: false };
      }),
    });
    const view = render(<App runtime={rt} />);
    await ready(view);
    for (const char of "edit") {
      view.stdin.write(char);
      await new Promise((resolve) => setTimeout(resolve, 15));
    }
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Edit: src/a.ts");
      expect(frame).toContain("+const next = 2;");
      expect(frame).toContain("-const old = 1;");
    });
    await new Promise((resolve) => setTimeout(resolve, 50));
    view.stdin.write("\u001b");
    await vi.waitFor(() => {
      expect(decision).toBe(false);
    });
    view.unmount();
  });

  it("documents the new controls in the help screen", async () => {
    const view = render(<App runtime={runtime({ initialScreen: "help" })} />);
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Help");
    });
    const frame = view.lastFrame() ?? "";
    expect(frame).toContain("Ctrl-P");
    expect(frame).toContain("Tab");
    view.unmount();
  });

  it("exposes all 17 configuration keys in Config view and editor", async () => {
    const rt = runtime({
      initialScreen: "config",
      listConfig: vi.fn(async () => [
        {
          key: "provider",
          value: "ollama",
          description: "default provider name",
        },
        {
          key: "tui.transcript.verbosity",
          value: "medium",
          description: "low | medium | high",
        },
        {
          key: "tui.transcript.showCost",
          value: "true",
          description: "show cost",
        },
      ]),
    });
    const view = render(<App runtime={rt} />);
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("tui.transcript.showCost = true");
      expect(frame).toContain("policy:    supervised");
      expect(frame).toContain("agent.permissionProfile");
    });
    view.stdin.write("s");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Set config value (17 keys)");
      expect(frame).toContain("value: ollama");
      expect(frame).toContain("tui.transcript.verbosity");
      expect(frame).toContain("tui.transcript.showCost");
    });
    view.unmount();
  });

  it("surfaces read-only policy on approval and prevents y from approving", async () => {
    let decision: boolean | undefined;
    const rt = runtime({
      header: {
        version: "test",
        model: "test-model",
        workspace: "/repo",
        sessionId: "sess_1",
        operationalStatus: {
          provider: { state: "connected" },
          model: { id: "test-model", provider: "ollama" },
          routing: { mode: "auto", reason: "default" },
          context: {
            usedTokens: 0,
            limitTokens: 8192,
            remainingTokens: 8192,
            compactionState: "idle",
            compactions: 0,
          },
          index: { state: "ready" },
          execution: { isolated: false },
          permissions: { profile: "read-only" },
          budget: {
            consumedTokens: 0,
            remainingTokens: null,
            consumedUsd: 0,
            remainingUsd: null,
            knownCost: false,
          },
          task: { state: "idle", iteration: 0, maxIterations: 10 },
        },
      },
      submit: vi.fn(async (_text, _events, requestApproval) => {
        decision = await requestApproval("Edit file src/a.ts");
        return { text: "", aborted: false };
      }),
    });
    const view = render(<App runtime={rt} />);
    await ready(view);
    view.stdin.write("go");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain(
        "Policy: read-only policy denies state-changing actions",
      );
      expect(frame).toContain("read-only policy blocks approval");
    });
    view.stdin.write("y");
    await new Promise((resolve) => setTimeout(resolve, 40));
    expect(decision).toBeUndefined();
    view.stdin.write("n");
    await vi.waitFor(() => {
      expect(decision).toBe(false);
    });
    view.unmount();
  });

  it("filters registry-driven Settings by intent category and shows effective policy precedence", async () => {
    const rt = runtime({
      initialScreen: "config",
      listConfig: vi.fn(async () => [
        {
          key: "agent.permissionProfile",
          value: "supervised",
          description: "read-only | supervised | autonomous",
        },
      ]),
    });
    const view = render(<App runtime={rt} />);
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("All · General · Agent behavior · Permissions");
      expect(frame).toContain("effective: managed > user > project > session");
    });

    // Press 4 to jump to Permissions category
    await new Promise((resolve) => setTimeout(resolve, 40));
    view.stdin.write("4");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Permission profile (agent.permissionProfile)");
      expect(frame).toContain(
        "Prompt injection guard (agent.promptGuard.enabled)",
      );
      expect(frame).not.toContain("tui.transcript.showCost");
    });
    view.unmount();
  });

  it("surfaces team runs with review-only worktree diffs in Agents and MCP tool/disconnect controls", async () => {
    const rt = runtime({
      initialScreen: "tasks",
      listTeamRuns: vi.fn(async () => [
        {
          runId: "run_1",
          teamName: "DevOps Review",
          status: "completed",
          totalTokens: 1200,
          agents: [
            {
              id: "infra",
              name: "Infra Engineer",
              status: "done",
              model: "qwen3-coder",
              tokenCount: 1200,
              worktreeDiff: "+resource",
            },
          ],
        },
      ]),
    });
    const tasksView = render(<App runtime={rt} />);
    await vi.waitFor(() => {
      const frame = tasksView.lastFrame() ?? "";
      expect(frame).toContain("Team runs");
      expect(frame).toContain("DevOps Review (run_1)");
      expect(frame).toContain("worktree diff (review only)");
    });
    tasksView.unmount();

    const disconnectMcpServer = vi.fn(async () => "disconnected fs");
    const listMcpTools = vi.fn(async () => ["read_file", "search_files"]);
    const mcpRt = runtime({
      initialScreen: "mcp",
      listMcpServers: vi.fn(async () => [
        {
          name: "fs",
          transport: "stdio",
          status: "running" as const,
          health: "healthy" as const,
          tools: 2,
          authState: "configured" as const,
        },
      ]),
      listMcpTools,
      disconnectMcpServer,
    });
    const mcpView = render(<App runtime={mcpRt} />);
    await vi.waitFor(() => {
      expect(mcpView.lastFrame()).toContain("fs [running]");
      expect(mcpView.lastFrame()).toContain("auth:configured");
    });
    await new Promise((resolve) => setTimeout(resolve, 40));
    mcpView.stdin.write("\r");
    await vi.waitFor(() => {
      expect(mcpView.lastFrame()).toContain(
        "tools (2): read_file, search_files",
      );
    });
    mcpView.stdin.write("x");
    await vi.waitFor(() => {
      expect(disconnectMcpServer).toHaveBeenCalledWith("fs");
    });
    mcpView.unmount();
  });
});
