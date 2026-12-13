import { describe, expect, it, vi } from "vitest";
import {
  setupAgentWorktree,
  teardownAgentWorktree,
} from "@/agent/team-worktree-lifecycle";
import type { TeamAgentRunState } from "@/agent/team-definition";

describe("team-worktree-lifecycle (#341)", () => {
  it("fails closed when workspaceRoot is missing", async () => {
    const res = await setupAgentWorktree({
      runId: "run-1",
      agentId: "worker",
    });
    expect(res.handle).toBeUndefined();
    expect(res.error).toContain("workspaceRoot is not configured");
  });

  it("captures diff and cleans up worktree on teardown", async () => {
    const cleanup = vi.fn(async () => {});
    const agentState: TeamAgentRunState = {
      id: "worker",
      name: "Worker",
      role: "dev",
      status: "done",
      tokenCount: 0,
      costUsd: 0,
      validationWarnings: [],
    };
    const worktreeDiffs: Record<string, string> = {};
    const onWarn = vi.fn();

    await teardownAgentWorktree({
      handle: {
        path: "/tmp/wt-1",
        branch: "wt-1",
        diff: async () => "diff --git a/a.ts b/a.ts\n+ok\n",
        cleanup,
      },
      agentId: "worker",
      agentState,
      worktreeDiffs,
      onWarn,
    });

    expect(agentState.worktreeDiff).toContain("+ok");
    expect(worktreeDiffs.worker).toContain("+ok");
    expect(cleanup).toHaveBeenCalledTimes(1);
    expect(onWarn).not.toHaveBeenCalled();
  });

  it("preserves worktree and records warning if diff capture throws", async () => {
    const cleanup = vi.fn(async () => {});
    const agentState: TeamAgentRunState = {
      id: "worker",
      name: "Worker",
      role: "dev",
      status: "done",
      tokenCount: 0,
      costUsd: 0,
      validationWarnings: [],
    };
    const onWarn = vi.fn();

    await teardownAgentWorktree({
      handle: {
        path: "/tmp/wt-2",
        branch: "wt-2",
        diff: async () => {
          throw new Error("git diff failed");
        },
        cleanup,
      },
      agentId: "worker",
      agentState,
      worktreeDiffs: {},
      onWarn,
    });

    expect(cleanup).not.toHaveBeenCalled();
    expect(onWarn).toHaveBeenCalledTimes(1);
    expect(agentState.validationWarnings[0]).toContain("worktree preserved");
  });
});
