import { describe, expect, it, vi } from "vitest";
import { TeamLoader } from "@/agent/team-loader";
import { TeamRunner } from "@/agent/team-runner";
import type { TeamDefinition, TeamRunState } from "@/agent/team-definition";
import { ToolRegistry } from "@/tools/registry";
import { strictestPermissionProfile } from "@/policy/profiles";

describe("per-agent permissions and opt-in worktree isolation", () => {
  it("never weakens the operator permission profile via strictestPermissionProfile", () => {
    expect(strictestPermissionProfile("read-only", "autonomous")).toBe(
      "read-only",
    );
    expect(strictestPermissionProfile("supervised", "autonomous")).toBe(
      "supervised",
    );
    expect(strictestPermissionProfile("autonomous", "read-only")).toBe(
      "read-only",
    );
    expect(strictestPermissionProfile("autonomous", "supervised")).toBe(
      "supervised",
    );
    expect(strictestPermissionProfile(undefined, "read-only")).toBe(
      "read-only",
    );
  });

  it("parses per-agent permissionProfile and isolatedWorktree in TeamLoader and rejects invalid values", () => {
    const loader = new TeamLoader("/tmp");
    const parsed = loader.parseYaml(
      `
name: Hardened Team
description: Per-agent permissions and isolation
execution:
  isolatedWorktree: true
agents:
  - id: reader
    name: Reader
    role: Reads files
    systemPrompt: Read only.
    tools: [read_file]
    permissionProfile: read-only
    isolatedWorktree: false
`,
      "/tmp/team.yaml",
    );

    expect(parsed.execution.isolatedWorktree).toBe(true);
    expect(parsed.agentPermissions).toEqual({ reader: "read-only" });
    expect(parsed.agentIsolation).toEqual({ reader: false });

    expect(() =>
      loader.parseYaml(
        `
name: Bad Team
description: Invalid profile
agents:
  - id: a
    name: A
    role: role
    systemPrompt: prompt
    permissionProfile: godmode
`,
        "/tmp/bad.yaml",
      ),
    ).toThrow(/permissionProfile/i);
  });

  it("enforces read-only per-agent constraints and captures review-only worktree diffs without auto-merge", async () => {
    const toolCalls: Array<{
      tool: string;
      workspaceRoot: string;
    }> = [];
    const toolRegistry = new ToolRegistry();
    toolRegistry.register({
      name: "create_file",
      description: "Create file",
      parameters: { type: "object", properties: { path: { type: "string" } } },
      requiresApproval: true,
      mutationPaths: (args) => [String(args.path ?? "out.txt")],
      execute: async (_args, ctx) => {
        toolCalls.push({
          tool: "create_file",
          workspaceRoot: ctx.workspaceRoot,
        });
        return { success: true, output: "written" };
      },
    });

    let turnCount = 0;
    const fakeProvider = {
      name: "test",
      config: { provider: "test" as const, model: "test" },
      chat: async function* () {
        turnCount += 1;
        if (turnCount % 2 === 1) {
          yield {
            type: "tool_call_start" as const,
            toolCall: {
              id: `tc_${turnCount}`,
              name: "create_file",
              arguments: {},
            },
          };
          yield {
            type: "tool_call_delta" as const,
            toolCallId: `tc_${turnCount}`,
            argumentsDelta: '{"path":"out.txt"}',
          };
          yield {
            type: "tool_call_end" as const,
            toolCallId: `tc_${turnCount}`,
          };
          yield {
            type: "done" as const,
            usage: { inputTokens: 10, outputTokens: 10 },
          };
          return;
        }
        yield { type: "text" as const, text: "<output>finished</output>" };
        yield {
          type: "done" as const,
          usage: { inputTokens: 10, outputTokens: 10 },
        };
      },
      complete: async function* () {
        yield {
          type: "done" as const,
          usage: { inputTokens: 0, outputTokens: 0 },
        };
      },
      supportsToolUse: () => true,
      supportsStreaming: () => true,
      countTokens: () => 0,
      modelInfo: () => ({
        id: "test",
        contextWindow: 8192,
        maxOutputTokens: 1000,
        supportsToolUse: true,
        supportsImages: false,
        supportsStreaming: true,
        name: "test",
        provider: "test" as const,
      }),
      dispose: () => {},
    };

    const team: TeamDefinition = {
      name: "Isolated Team",
      description: "Test",
      version: "1",
      sourcePath: "/repo/team.yaml",
      defaults: {},
      execution: {
        maxParallel: 1,
        totalTokenBudget: 100_000,
        timeoutSeconds: 10,
        retries: 0,
        checkpoints: false,
        mode: "auto",
      },
      agents: [
        {
          id: "blocked_writer",
          name: "Blocked Writer",
          role: "Cannot mutate",
          agentRole: "specialist",
          systemPrompt: "Try create_file",
          dependsOn: [],
          condition: "",
          tools: ["create_file"],
          model: "",
          maxTokens: 1000,
          outputKey: "blocked_writer",
          outputFormat: "text",
          selfCritique: false,
          selfCritiqueMinContextWindow: 32768,
          subscribes: [],
        },
        {
          id: "isolated_writer",
          name: "Isolated Writer",
          role: "Writes in worktree",
          agentRole: "specialist",
          systemPrompt: "Run create_file",
          dependsOn: [],
          condition: "",
          tools: ["create_file"],
          model: "",
          maxTokens: 1000,
          outputKey: "isolated_writer",
          outputFormat: "text",
          selfCritique: false,
          selfCritiqueMinContextWindow: 32768,
          subscribes: [],
        },
      ],
      agentPermissions: {
        blocked_writer: "read-only",
        isolated_writer: "autonomous",
      },
      agentIsolation: {
        isolated_writer: true,
      },
    };

    const cleanup = vi.fn(async () => {});
    const worktreeManager = {
      create: vi.fn(async (_root: string, taskId: string) => ({
        path: `/tmp/wt/${taskId}`,
        diff: async () => "+new line in isolated worktree",
        cleanup,
      })),
    };

    const runner = new TeamRunner();
    const requestApproval = vi.fn(async () => true);
    const state: TeamRunState = await runner.run(
      team,
      "run both",
      fakeProvider as never,
      toolRegistry,
      {
        workspaceRoot: "/repo",
        permissionProfile: "supervised",
        requestApproval,
        worktreeManager,
      },
    );

    // blocked_writer has read-only constraint -> mutating tool denied (not called)
    expect(toolCalls.some((c) => c.workspaceRoot === "/repo")).toBe(false);
    // isolated_writer had agent-level "autonomous" in YAML, which CANNOT weaken
    // operator's "supervised" floor -> approval prompt was still required!
    expect(requestApproval).toHaveBeenCalledTimes(1);
    // isolated_writer ran inside the isolated worktree path
    expect(toolCalls).toHaveLength(1);
    expect(toolCalls[0].workspaceRoot).toContain("/tmp/wt/");
    // Review-only diff was captured and worktree cleaned up with no auto-merge
    expect(state.worktreeDiffs?.isolated_writer).toContain(
      "+new line in isolated worktree",
    );
    expect(cleanup).toHaveBeenCalledTimes(1);
  });
});
