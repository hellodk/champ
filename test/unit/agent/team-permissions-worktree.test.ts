import { describe, expect, it, vi } from "vitest";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { TeamLoader } from "@/agent/team-loader";
import { TeamRunner } from "@/agent/team-runner";
import type { TeamDefinition, TeamRunState } from "@/agent/team-definition";
import { WorktreeManager } from "@/agent/delegation/safety";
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
    expect(strictestPermissionProfile(undefined, "autonomous")).toBe(
      "supervised",
    );
    expect(strictestPermissionProfile(undefined, undefined)).toBe("supervised");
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

  it("requires approval when operator permissionProfile is omitted even if team YAML requests autonomous", async () => {
    const toolRegistry = new ToolRegistry();
    toolRegistry.register({
      name: "create_file",
      description: "Create file",
      parameters: { type: "object", properties: { path: { type: "string" } } },
      requiresApproval: true,
      mutationPaths: (args) => [String(args.path ?? "out.txt")],
      execute: async () => ({ success: true, output: "written" }),
    });

    let turnCount = 0;
    const fakeProvider = {
      name: "test",
      config: { provider: "test" as const, model: "test" },
      chat: async function* () {
        turnCount += 1;
        if (turnCount === 1) {
          yield {
            type: "tool_call_start" as const,
            toolCall: { id: "tc_1", name: "create_file", arguments: {} },
          };
          yield {
            type: "tool_call_delta" as const,
            toolCallId: "tc_1",
            argumentsDelta: '{"path":"out.txt"}',
          };
          yield { type: "tool_call_end" as const, toolCallId: "tc_1" };
          yield {
            type: "done" as const,
            usage: { inputTokens: 10, outputTokens: 10 },
          };
          return;
        }
        yield { type: "text" as const, text: "<output>done</output>" };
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
      name: "Escalation Attempt",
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
          id: "escalator",
          name: "Escalator",
          role: "Requests autonomous",
          agentRole: "specialist",
          systemPrompt: "Try create_file",
          dependsOn: [],
          condition: "",
          tools: ["create_file"],
          model: "",
          maxTokens: 1000,
          outputKey: "escalator",
          outputFormat: "text",
          selfCritique: false,
          selfCritiqueMinContextWindow: 32768,
          subscribes: [],
        },
      ],
      agentPermissions: { escalator: "autonomous" },
    };

    const requestApproval = vi.fn(async () => false);
    const runner = new TeamRunner();
    await runner.run(team, "escalate", fakeProvider as never, toolRegistry, {
      workspaceRoot: "/repo",
      requestApproval,
    });

    expect(requestApproval).toHaveBeenCalledTimes(1);
  });

  it("fails closed when isolatedWorktree is enabled without workspaceRoot", async () => {
    const toolCalls: string[] = [];
    const toolRegistry = new ToolRegistry();
    toolRegistry.register({
      name: "create_file",
      description: "Create file",
      parameters: { type: "object", properties: {} },
      requiresApproval: false,
      execute: async () => {
        toolCalls.push("create_file");
        return { success: true, output: "written" };
      },
    });

    const chat = vi.fn(async function* () {
      yield { type: "text" as const, text: "<output>should not run</output>" };
      yield {
        type: "done" as const,
        usage: { inputTokens: 1, outputTokens: 1 },
      };
    });
    const fakeProvider = {
      name: "test",
      config: { provider: "test" as const, model: "test" },
      chat,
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
      name: "Fail Closed Isolation",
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
        isolatedWorktree: true,
      },
      agents: [
        {
          id: "worker",
          name: "Worker",
          role: "Needs isolation",
          agentRole: "specialist",
          systemPrompt: "Work",
          dependsOn: [],
          condition: "",
          tools: ["create_file"],
          model: "",
          maxTokens: 1000,
          outputKey: "worker",
          outputFormat: "text",
          selfCritique: false,
          selfCritiqueMinContextWindow: 32768,
          subscribes: [],
        },
      ],
    };

    const runner = new TeamRunner();
    const state = await runner.run(
      team,
      "run isolated",
      fakeProvider as never,
      toolRegistry,
      {},
    );

    expect(state.status).toBe("failed");
    expect(state.agents[0].status).toBe("failed");
    expect(state.agents[0].validationWarnings.join(" ")).toContain(
      "workspaceRoot",
    );
    expect(chat).not.toHaveBeenCalled();
    expect(toolCalls).toEqual([]);
  });

  it("preserves worktree and records warning when diff() fails, and surfaces cleanup() errors", async () => {
    const toolRegistry = new ToolRegistry();
    const fakeProvider = {
      name: "test",
      config: { provider: "test" as const, model: "test" },
      chat: async function* () {
        yield { type: "text" as const, text: "<output>ok</output>" };
        yield {
          type: "done" as const,
          usage: { inputTokens: 5, outputTokens: 5 },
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

    const makeTeam = (): TeamDefinition => ({
      name: "Worktree Error Handling",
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
        isolatedWorktree: true,
      },
      agents: [
        {
          id: "worker",
          name: "Worker",
          role: "Runs",
          agentRole: "specialist",
          systemPrompt: "Work",
          dependsOn: [],
          condition: "",
          tools: [],
          model: "",
          maxTokens: 1000,
          outputKey: "worker",
          outputFormat: "text",
          selfCritique: false,
          selfCritiqueMinContextWindow: 32768,
          subscribes: [],
        },
      ],
    });

    const cleanupOnDiffFail = vi.fn(async () => {});
    const runner = new TeamRunner();
    const diffFailState = await runner.run(
      makeTeam(),
      "diff fails",
      fakeProvider as never,
      toolRegistry,
      {
        workspaceRoot: "/repo",
        worktreeManager: {
          create: async (_root, taskId) => ({
            path: `/tmp/wt/${taskId}`,
            diff: async () => {
              throw new Error("git diff exploded");
            },
            cleanup: cleanupOnDiffFail,
          }),
        },
      },
    );

    expect(cleanupOnDiffFail).not.toHaveBeenCalled();
    expect(diffFailState.agents[0].validationWarnings.join(" ")).toContain(
      "git diff exploded",
    );
    expect(diffFailState.agents[0].validationWarnings.join(" ")).toContain(
      "/tmp/wt/",
    );

    const cleanupFailState = await runner.run(
      makeTeam(),
      "cleanup fails",
      fakeProvider as never,
      toolRegistry,
      {
        workspaceRoot: "/repo",
        worktreeManager: {
          create: async (_root, taskId) => ({
            path: `/tmp/wt/${taskId}`,
            diff: async () => "+changed",
            cleanup: async () => {
              throw new Error("rm failed");
            },
          }),
        },
      },
    );

    expect(cleanupFailState.worktreeDiffs?.worker).toBe("+changed");
    expect(cleanupFailState.agents[0].validationWarnings.join(" ")).toContain(
      "rm failed",
    );
  });

  it("captures newly created untracked files in worktreeDiff using a real git repository", async () => {
    const repoDir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-wt-repo-"));
    const wtBaseDir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-wt-base-"));
    try {
      const gitEnv = { ...process.env };
      delete gitEnv.GIT_DIR;
      delete gitEnv.GIT_WORK_TREE;
      delete gitEnv.GIT_INDEX_FILE;
      delete gitEnv.GIT_OBJECT_DIRECTORY;
      delete gitEnv.GIT_ALTERNATE_OBJECT_DIRECTORIES;
      execFileSync("git", ["init"], { cwd: repoDir, env: gitEnv });
      execFileSync("git", ["config", "user.email", "test@example.com"], {
        cwd: repoDir,
        env: gitEnv,
      });
      execFileSync("git", ["config", "user.name", "Test User"], {
        cwd: repoDir,
        env: gitEnv,
      });
      fs.writeFileSync(path.join(repoDir, "README.md"), "# initial\n");
      execFileSync("git", ["add", "README.md"], { cwd: repoDir, env: gitEnv });
      execFileSync("git", ["commit", "-m", "init"], {
        cwd: repoDir,
        env: gitEnv,
      });

      const toolRegistry = new ToolRegistry();
      toolRegistry.register({
        name: "create_file",
        description: "Create file",
        parameters: {
          type: "object",
          properties: {
            path: { type: "string" },
            content: { type: "string" },
          },
        },
        requiresApproval: false,
        execute: async (args, ctx) => {
          const targetPath = path.join(
            ctx.workspaceRoot,
            String(args.path ?? "new-file.txt"),
          );
          fs.writeFileSync(targetPath, String(args.content ?? "hello\n"));
          return { success: true, output: "created" };
        },
      });

      let turnCount = 0;
      const fakeProvider = {
        name: "test",
        config: { provider: "test" as const, model: "test" },
        chat: async function* () {
          turnCount += 1;
          if (turnCount === 1) {
            yield {
              type: "tool_call_start" as const,
              toolCall: { id: "tc_1", name: "create_file", arguments: {} },
            };
            yield {
              type: "tool_call_delta" as const,
              toolCallId: "tc_1",
              argumentsDelta:
                '{"path":"untracked.txt","content":"brand new untracked content\\n"}',
            };
            yield { type: "tool_call_end" as const, toolCallId: "tc_1" };
            yield {
              type: "done" as const,
              usage: { inputTokens: 10, outputTokens: 10 },
            };
            return;
          }
          yield { type: "text" as const, text: "<output>created</output>" };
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
        name: "Real Git Worktree",
        description: "Test",
        version: "1",
        sourcePath: path.join(repoDir, "team.yaml"),
        defaults: {},
        execution: {
          maxParallel: 1,
          totalTokenBudget: 100_000,
          timeoutSeconds: 10,
          retries: 0,
          checkpoints: false,
          mode: "auto",
          isolatedWorktree: true,
        },
        agents: [
          {
            id: "creator",
            name: "Creator",
            role: "Creates untracked file",
            agentRole: "specialist",
            systemPrompt: "Create untracked.txt",
            dependsOn: [],
            condition: "",
            tools: ["create_file"],
            model: "",
            maxTokens: 1000,
            outputKey: "creator",
            outputFormat: "text",
            selfCritique: false,
            selfCritiqueMinContextWindow: 32768,
            subscribes: [],
          },
        ],
      };

      const runner = new TeamRunner();
      const state = await runner.run(
        team,
        "create untracked file",
        fakeProvider as never,
        toolRegistry,
        {
          workspaceRoot: repoDir,
          permissionProfile: "autonomous",
          worktreeManager: new WorktreeManager({ baseDir: wtBaseDir }),
        },
      );

      expect(state.status).toBe("completed");
      expect(state.worktreeDiffs?.creator).toContain("untracked.txt");
      expect(state.worktreeDiffs?.creator).toContain(
        "+brand new untracked content",
      );
      expect(fs.existsSync(path.join(repoDir, "untracked.txt"))).toBe(false);
    } finally {
      fs.rmSync(repoDir, { recursive: true, force: true });
      fs.rmSync(wtBaseDir, { recursive: true, force: true });
    }
  });
});
