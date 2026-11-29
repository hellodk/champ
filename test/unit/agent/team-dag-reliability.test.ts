/**
 * Focused reliability tests for team DAG failure propagation and final statuses.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import * as fs from "fs/promises";
import * as os from "os";
import * as path from "path";
import { TeamRunner } from "@/agent/team-runner";
import type {
  TeamAgentDefinition,
  TeamDefinition,
  TeamRunState,
} from "@/agent/team-definition";

function makeAgent(
  id: string,
  deps: string[] = [],
  condition = "",
): Required<TeamAgentDefinition> {
  return {
    id,
    name: id,
    role: `role of ${id}`,
    systemPrompt: `You are ${id}`,
    dependsOn: deps,
    condition,
    tools: [],
    model: "",
    maxTokens: 1000,
    outputKey: id,
    outputFormat: "text" as const,
    selfCritique: false,
    selfCritiqueMinContextWindow: 32768,
    subscribes: [],
  };
}

function makeTeam(
  agents: Required<TeamAgentDefinition>[],
  options: Partial<TeamDefinition["execution"]> = {},
): TeamDefinition {
  return {
    name: "Test Team",
    description: "Test",
    version: "1",
    sourcePath: "/test/team.yaml",
    defaults: {},
    execution: {
      maxParallel: 3,
      totalTokenBudget: 0,
      timeoutSeconds: 10,
      retries: 0,
      checkpoints: false,
      mode: "auto",
      ...options,
    },
    agents,
  };
}

function makeProvider(
  failAgentId?: string,
  usage = { inputTokens: 10, outputTokens: 5 },
) {
  let calls = 0;
  const provider = {
    name: "test",
    config: { provider: "test" as const, model: "test" },
    chat: async function* (msgs: import("@/providers/types").LLMMessage[]) {
      calls++;
      const text = String(msgs[0]?.content ?? "");
      if (failAgentId && text.includes(`role of ${failAgentId}`)) {
        throw new Error("boom");
      }
      yield { type: "text" as const, text: "<output>done</output>" };
      yield { type: "done" as const, usage };
    },
    complete: async function* () {},
    supportsToolUse: () => false,
    supportsStreaming: () => true,
    countTokens: () => 0,
    modelInfo: () => ({
      id: "test",
      name: "test",
      provider: "test" as const,
      contextWindow: 4096,
    }),
    dispose: () => {},
  } as any;
  return { provider, getCalls: () => calls };
}

const toolRegistry = {
  get: () => undefined,
  list: () => [],
  execute: async () => ({ success: true, output: "" }),
  register: () => {},
} as any;

describe("TeamRunner — upstream failure gating", () => {
  it("skips downstream agents when an upstream agent fails and never executes them", async () => {
    const runner = new TeamRunner();
    const team = makeTeam([makeAgent("a"), makeAgent("b", ["a"])]);
    const { provider, getCalls } = makeProvider("a");

    const state = await runner.run(team, "build", provider, toolRegistry, {});

    const a = state.agents.find((s) => s.id === "a")!;
    const b = state.agents.find((s) => s.id === "b")!;
    expect(a.status).toBe("failed");
    expect(b.status).toBe("skipped");
    expect(b.blockedReason).toBe("blocked by upstream a (failed)");
    expect(getCalls()).toBe(1);
  });

  it("reports partial when some agents fail and others complete", async () => {
    const runner = new TeamRunner();
    const team = makeTeam([makeAgent("a"), makeAgent("b")]);
    const { provider } = makeProvider("a");

    const state = await runner.run(team, "build", provider, toolRegistry, {});

    expect(state.status).toBe("partial");
    expect(state.agents.find((s) => s.id === "a")?.status).toBe("failed");
    expect(state.agents.find((s) => s.id === "b")?.status).toBe("done");
  });

  it("does not checkpoint failed or upstream-blocked agents", async () => {
    const tempDir = await fs.mkdtemp(
      path.join(os.tmpdir(), "team-dag-reliability-"),
    );
    try {
      const runner = new TeamRunner();
      const team = makeTeam(
        [makeAgent("a"), makeAgent("b", ["a"]), makeAgent("c")],
        { checkpoints: true },
      );
      const { provider } = makeProvider("a");
      await runner.run(team, "build", provider, toolRegistry, {
        workspaceRoot: tempDir,
        runId: "dag-run",
      });

      const dir = path.join(tempDir, ".champ", "team-runs", "dag-run");
      const files = await fs.readdir(dir);
      expect(files).toContain("checkpoint-c.json");
      expect(files).not.toContain("checkpoint-a.json");
      expect(files).not.toContain("checkpoint-b.json");
    } finally {
      await fs.rm(tempDir, { recursive: true, force: true });
    }
  });

  it("reports budget_exhausted when the token budget stops the run", async () => {
    const runner = new TeamRunner();
    const team = makeTeam([makeAgent("a"), makeAgent("b", ["a"])], {
      totalTokenBudget: 100,
    });
    const { provider } = makeProvider(undefined, {
      inputTokens: 80,
      outputTokens: 40,
    });

    let final: TeamRunState | undefined;
    await runner.run(team, "build", provider, toolRegistry, {
      onEvent: (event) => {
        if (event.type === "complete") final = event.state;
      },
    });

    expect(final?.status).toBe("budget_exhausted");
    expect(final?.agents.find((s) => s.id === "b")?.status).toBe("skipped");
  });
});
