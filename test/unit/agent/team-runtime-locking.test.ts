import * as fs from "fs/promises";
import * as os from "os";
import * as path from "path";
import { afterEach, describe, expect, it } from "vitest";
import { TeamRunner } from "@/agent/team-runner";
import type {
  TeamAgentDefinition,
  TeamDefinition,
} from "@/agent/team-definition";
import type { LLMMessage, LLMProvider, StreamDelta } from "@/providers/types";
import { ToolRegistry } from "@/tools/registry";

function makeAgent(
  id: string,
  overrides: Partial<Required<TeamAgentDefinition>> = {},
): Required<TeamAgentDefinition> {
  return {
    id,
    name: id,
    role: `Role of ${id}`,
    agentRole: "specialist",
    systemPrompt: `You are ${id}.`,
    dependsOn: [],
    condition: "",
    tools: ["edit_file"],
    model: "",
    maxTokens: 1000,
    outputKey: id,
    outputFormat: "text",
    selfCritique: false,
    selfCritiqueMinContextWindow: 32768,
    subscribes: [],
    ...overrides,
  };
}

function makeTeam(
  agents: Required<TeamAgentDefinition>[],
  fileOwnership?: Record<string, string[]>,
): TeamDefinition {
  return {
    name: "Runtime Locking Team",
    description: "Test team",
    version: "1",
    sourcePath: "/test/team.yaml",
    defaults: {},
    execution: {
      maxParallel: 4,
      totalTokenBudget: 100_000,
      timeoutSeconds: 10,
      retries: 0,
      checkpoints: false,
      mode: "auto",
      maxDynamicAgents: 5,
    },
    agents,
    ...(fileOwnership ? { fileOwnership } : {}),
  };
}

function makeMockProvider(
  onChat: (
    messages: LLMMessage[],
    callIndex: number,
  ) => AsyncIterable<StreamDelta>,
): LLMProvider {
  let callIndex = 0;
  return {
    name: "mock",
    config: {
      provider: "mock",
      model: "mock-model",
      maxTokens: 1024,
      temperature: 0,
    },
    chat(messages: LLMMessage[]) {
      callIndex += 1;
      return onChat(messages, callIndex);
    },
    async *complete() {},
    supportsToolUse: () => true,
    supportsStreaming: () => true,
    countTokens: (t: string) => Math.ceil(t.length / 4),
    modelInfo: () => ({
      id: "mock-model",
      name: "Mock",
      provider: "mock",
      contextWindow: 100_000,
      maxOutputTokens: 1024,
      supportsToolUse: true,
      supportsImages: false,
      supportsStreaming: true,
    }),
    withModel() {
      return this;
    },
    dispose: () => {},
  } as unknown as LLMProvider;
}

function makeEditRegistry(
  onToolExec?: (agentHint: string, filePath: string) => void,
): ToolRegistry {
  const reg = new ToolRegistry();
  reg.register({
    name: "edit_file",
    description: "Stage or write an edit",
    parameters: {
      type: "object",
      properties: {
        filePath: { type: "string", description: "Target file" },
        content: { type: "string", description: "New content" },
      },
      required: ["filePath", "content"],
    },
    requiresApproval: false,
    async execute(args, ctx) {
      const filePath = String(args.filePath);
      const content = String(args.content);
      const abs = path.resolve(ctx.workspaceRoot, filePath);
      const original = await fs.readFile(abs, "utf-8");
      onToolExec?.(content, filePath);
      if (ctx.stagedEdits) {
        ctx.stagedEdits.stage(abs, original, content, filePath);
        return { success: true, output: `Staged ${filePath}` };
      }
      await fs.writeFile(abs, content, "utf-8");
      return { success: true, output: `Wrote ${filePath}` };
    },
  });
  return reg;
}

describe("TeamRunner — parallel runtime locking (OwnershipRegistry + StagedEdits)", () => {
  const tempDirs: string[] = [];

  afterEach(async () => {
    for (const dir of tempDirs.splice(0)) {
      await fs.rm(dir, { recursive: true, force: true });
    }
  });

  async function createWorkspace(): Promise<string> {
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), "champ-team-lock-"));
    tempDirs.push(dir);
    await fs.writeFile(path.join(dir, "shared.ts"), "initial\n", "utf-8");
    return dir;
  }

  it("fails closed when parallel agents declare overlapping fileOwnership", async () => {
    const workspaceRoot = await createWorkspace();
    const team = makeTeam(
      [makeAgent("a", { tools: [] }), makeAgent("b", { tools: [] })],
      { a: ["shared.ts"], b: ["shared.ts"] },
    );
    const provider = makeMockProvider(async function* () {
      yield { type: "text", text: "ok" };
      yield { type: "done", usage: { inputTokens: 1, outputTokens: 1 } };
    });

    const state = await new TeamRunner().run(
      team,
      "edit shared",
      provider,
      new ToolRegistry(),
      { workspaceRoot, permissionProfile: "autonomous" },
    );

    const statuses = state.agents.map((a) => a.status).sort();
    expect(statuses).toEqual(["done", "failed"]);
    const failed = state.agents.find((a) => a.status === "failed")!;
    expect(failed.output).toMatch(/ownership conflict/i);
  });

  it("prevents concurrent mutating tool calls on the same file via OwnershipRegistry even without fileOwnership", async () => {
    const workspaceRoot = await createWorkspace();
    const team = makeTeam([makeAgent("a"), makeAgent("b")]);
    const toolOutcomes: Array<{ agent: string; output: string }> = [];

    // Synchronization barrier: ensure both agents are running concurrently
    // when they issue edit_file on shared.ts.
    let agentAStartedTool = false;
    let releaseAgentA!: () => void;
    const agentAGate = new Promise<void>((resolve) => {
      releaseAgentA = resolve;
    });

    const provider = makeMockProvider(async function* (messages) {
      const sys = String(messages[0]?.content ?? "");
      const isA = sys.includes("You are a:");
      const hasToolResult = messages.some((m) => m.role === "tool");

      if (!hasToolResult) {
        if (!isA) {
          // Wait until agent A has called edit_file and holds the lock
          while (!agentAStartedTool) {
            await new Promise((r) => setTimeout(r, 5));
          }
        }
        yield {
          type: "tool_call_start",
          toolCall: {
            id: isA ? "call_a" : "call_b",
            name: "edit_file",
            arguments: {
              filePath: "shared.ts",
              content: isA ? "from-a\n" : "from-b\n",
            },
          },
        };
        yield { type: "tool_call_end", toolCallId: isA ? "call_a" : "call_b" };
        yield { type: "done", usage: { inputTokens: 5, outputTokens: 5 } };
        return;
      }

      const lastTool = [...messages].reverse().find((m) => m.role === "tool");
      toolOutcomes.push({
        agent: isA ? "a" : "b",
        output: String(lastTool?.content ?? ""),
      });

      if (isA) {
        await agentAGate;
      } else {
        releaseAgentA();
      }
      yield { type: "text", text: isA ? "done a" : "done b" };
      yield { type: "done", usage: { inputTokens: 5, outputTokens: 5 } };
    });

    const reg = makeEditRegistry((content) => {
      if (content === "from-a\n") {
        agentAStartedTool = true;
      }
    });

    const state = await new TeamRunner().run(
      team,
      "edit shared",
      provider,
      reg,
      {
        workspaceRoot,
        permissionProfile: "autonomous",
      },
    );

    expect(state.status).toBe("partial");
    const outcomeA = toolOutcomes.find((o) => o.agent === "a")!;
    const outcomeB = toolOutcomes.find((o) => o.agent === "b")!;
    expect(outcomeA.output).toContain("Staged shared.ts");
    expect(outcomeB.output).toMatch(/ownership conflict/i);

    const disk = await fs.readFile(
      path.join(workspaceRoot, "shared.ts"),
      "utf-8",
    );
    expect(disk).toBe("from-a\n");
  });

  it("releases OwnershipRegistry locks between sequential DAG groups", async () => {
    const workspaceRoot = await createWorkspace();
    const team = makeTeam([
      makeAgent("a"),
      makeAgent("b", { dependsOn: ["a"] }),
    ]);

    const provider = makeMockProvider(async function* (messages) {
      const sys = String(messages[0]?.content ?? "");
      const isA = sys.includes("You are a:");
      const hasToolResult = messages.some((m) => m.role === "tool");

      if (!hasToolResult) {
        yield {
          type: "tool_call_start",
          toolCall: {
            id: isA ? "call_a" : "call_b",
            name: "edit_file",
            arguments: {
              filePath: "shared.ts",
              content: isA ? "from-a\n" : "from-b\n",
            },
          },
        };
        yield { type: "tool_call_end", toolCallId: isA ? "call_a" : "call_b" };
        yield { type: "done", usage: { inputTokens: 5, outputTokens: 5 } };
        return;
      }

      yield { type: "text", text: "done" };
      yield { type: "done", usage: { inputTokens: 5, outputTokens: 5 } };
    });

    const state = await new TeamRunner().run(
      team,
      "sequential edits",
      provider,
      makeEditRegistry(),
      { workspaceRoot, permissionProfile: "autonomous" },
    );

    expect(state.status).toBe("completed");
    const disk = await fs.readFile(
      path.join(workspaceRoot, "shared.ts"),
      "utf-8",
    );
    expect(disk).toBe("from-b\n");
  });

  it("enforces OwnershipRegistry on dynamically SPAWNed parallel agents", async () => {
    const workspaceRoot = await createWorkspace();
    const team = makeTeam([makeAgent("lead", { tools: ["edit_file"] })]);

    const provider = makeMockProvider(async function* (messages) {
      const sys = String(messages[0]?.content ?? "");
      if (sys.includes("You are lead:")) {
        yield {
          type: "text",
          text: [
            'SPAWN: {"id":"worker1","name":"Worker 1","role":"Editor","systemPrompt":"Edit shared","dependsOn":["lead"],"tools":["edit_file"],"outputKey":"w1","owns":["shared.ts"]}',
            'SPAWN: {"id":"worker2","name":"Worker 2","role":"Editor","systemPrompt":"Edit shared","dependsOn":["lead"],"tools":["edit_file"],"outputKey":"w2","owns":["shared.ts"]}',
          ].join("\n"),
        };
        yield { type: "done", usage: { inputTokens: 5, outputTokens: 5 } };
        return;
      }
      yield { type: "text", text: "ok" };
      yield { type: "done", usage: { inputTokens: 5, outputTokens: 5 } };
    });

    const state = await new TeamRunner().run(
      team,
      "spawn workers",
      provider,
      makeEditRegistry(),
      { workspaceRoot, permissionProfile: "autonomous" },
    );

    const w1 = state.agents.find((a) => a.id === "worker1")!;
    const w2 = state.agents.find((a) => a.id === "worker2")!;
    expect([w1.status, w2.status].sort()).toEqual(["done", "failed"]);
    const failed = w1.status === "failed" ? w1 : w2;
    expect(failed.output).toMatch(/ownership conflict/i);
  });

  it("refuses StagedEdits flush if disk changed concurrently before agent completed", async () => {
    const workspaceRoot = await createWorkspace();
    const team = makeTeam([makeAgent("a")]);

    const provider = makeMockProvider(async function* (messages) {
      const hasToolResult = messages.some((m) => m.role === "tool");
      if (!hasToolResult) {
        yield {
          type: "tool_call_start",
          toolCall: {
            id: "call_a",
            name: "edit_file",
            arguments: { filePath: "shared.ts", content: "from-a\n" },
          },
        };
        yield { type: "tool_call_end", toolCallId: "call_a" };
        yield { type: "done", usage: { inputTokens: 5, outputTokens: 5 } };
        return;
      }

      // Simulate an external/concurrent disk write after staging but before flush
      await fs.writeFile(
        path.join(workspaceRoot, "shared.ts"),
        "external-edit\n",
        "utf-8",
      );
      yield { type: "text", text: "done" };
      yield { type: "done", usage: { inputTokens: 5, outputTokens: 5 } };
    });

    const state = await new TeamRunner().run(
      team,
      "edit shared",
      provider,
      makeEditRegistry(),
      { workspaceRoot, permissionProfile: "autonomous" },
    );

    expect(state.status).toBe("failed");
    expect(state.agents[0].status).toBe("failed");
    expect(state.agents[0].output).toMatch(
      /changed on disk since it was staged/i,
    );

    const disk = await fs.readFile(
      path.join(workspaceRoot, "shared.ts"),
      "utf-8",
    );
    expect(disk).toBe("external-edit\n");
  });
});
