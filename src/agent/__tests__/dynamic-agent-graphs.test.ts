import { describe, it, expect } from "vitest";
import { TeamRunner } from "../../agent/team-runner";
import { SharedMemory } from "../shared-memory";
import type { TeamDefinition, TeamAgentDefinition } from "../team-definition";
import type { SpawnRequest } from "../team-agent";

function makeAgent(
  id: string,
  deps: string[] = [],
): Required<TeamAgentDefinition> {
  return {
    id,
    name: id,
    role: `role of ${id}`,
    agentRole: "specialist",
    systemPrompt: `You are ${id}`,
    dependsOn: deps,
    condition: "",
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

function makeTeam(agents: Required<TeamAgentDefinition>[]): TeamDefinition {
  return {
    name: "Dynamic Test Team",
    description: "Tests dynamic agent spawning",
    version: "1",
    sourcePath: "/test/dynamic-team.yaml",
    defaults: { model: "", maxTokens: 1000 },
    execution: {
      maxParallel: 3,
      totalTokenBudget: 100_000,
      timeoutSeconds: 10,
      retries: 0,
      checkpoints: false,
      mode: "auto",
      maxDynamicAgents: 5,
    },
    agents,
  };
}

// A provider that optionally injects SPAWN lines from its output
function makeFakeProvider(
  outputByAgentRole: Record<string, string>,
  defaultOutput = "<output>done</output>",
) {
  return {
    name: "test",
    config: { provider: "test" as const, model: "test" },
    chat: async function* (msgs: { role: string; content: string }[]) {
      const systemContent = msgs[0]?.content ?? "";
      let text = defaultOutput;
      for (const [roleFragment, output] of Object.entries(outputByAgentRole)) {
        if (systemContent.includes(roleFragment)) {
          text = output;
          break;
        }
      }
      yield { type: "text" as const, text };
      yield {
        type: "done" as const,
        usage: { inputTokens: 10, outputTokens: 5 },
      };
    },
    complete: async function* () {},
    supportsToolUse: () => false,
    supportsStreaming: () => true,
    countTokens: () => 0,
    modelInfo: () => ({
      contextWindow: 4096,
      name: "test",
      provider: "test" as const,
    }),
    dispose: () => {},
    withModel: undefined,
  };
}

const stubToolRegistry = {
  get: () => undefined,
  list: () => [],
  execute: async () => ({ success: true, output: "" }),
  register: () => {},
} as any;

describe("hasCycle (via TeamRunner.computeExecutionGroups)", () => {
  it("detects a simple A→B→A cycle", () => {
    const runner = new TeamRunner();
    // computeExecutionGroups uses Kahn's — a cycle produces fewer groups than agents
    const agents = [makeAgent("a", ["b"]), makeAgent("b", ["a"])];
    const groups = runner.computeExecutionGroups(agents);
    // In a cycle, no node has in-degree 0, so groups is empty
    expect(groups).toHaveLength(0);
  });

  it("accepts a valid DAG without cycles", () => {
    const runner = new TeamRunner();
    const agents = [
      makeAgent("a"),
      makeAgent("b", ["a"]),
      makeAgent("c", ["b"]),
    ];
    const groups = runner.computeExecutionGroups(agents);
    expect(groups).toHaveLength(3);
  });
});

describe("TeamRunner — dynamic agent spawn via SPAWN protocol", () => {
  it("runs a spawned agent after the spawning group completes", async () => {
    const runner = new TeamRunner();
    const team = makeTeam([makeAgent("orchestrator")]);

    const spawnPayload: SpawnRequest = {
      id: "spawned1",
      name: "Spawned Worker",
      role: "spawned worker",
      systemPrompt: "You are a spawned worker",
      dependsOn: [],
      tools: [],
      outputKey: "spawned1",
    };

    const spawnLine = `SPAWN: ${JSON.stringify(spawnPayload)}`;

    const provider = makeFakeProvider({
      "role of orchestrator": `${spawnLine}\n<output>orchestrator done</output>`,
      "spawned worker": "<output>spawned done</output>",
    });

    let finalState: import("../team-definition").TeamRunState | undefined;
    await runner.run(team, "test", provider as any, stubToolRegistry, {
      onEvent: (e) => {
        if (e.type === "complete") finalState = e.state;
      },
    });

    expect(finalState).toBeDefined();
    expect(finalState!.status).toBe("completed");
    // Spawned agent should appear in final state
    const spawnedAgentState = finalState!.agents.find(
      (a) => a.id === "spawned1",
    );
    expect(spawnedAgentState).toBeDefined();
    expect(spawnedAgentState!.status).toBe("done");
  });

  it("warns at 80% and skips remaining groups at the total token budget", async () => {
    const runner = new TeamRunner();
    const team = makeTeam([
      makeAgent("a"),
      makeAgent("b", ["a"]),
      makeAgent("c", ["b"]),
      makeAgent("d", ["c"]),
    ]);
    // Each fake call uses 10 input + 5 output = 15 tokens. Two groups spend
    // 30/35 (warning); the third pushes past 35 so group four is skipped.
    team.execution.totalTokenBudget = 35;
    const events: string[] = [];
    let finalState: import("../team-definition").TeamRunState | undefined;
    await runner.run(
      team,
      "test",
      makeFakeProvider({}) as any,
      stubToolRegistry,
      {
        onEvent: (e) => {
          events.push(e.type);
          if (e.type === "complete") finalState = e.state;
        },
      },
    );

    expect(events).toContain("budget_warning");
    expect(finalState).toBeDefined();
    const d = finalState!.agents.find((a) => a.id === "d");
    expect(d?.status).toBe("skipped");
  });

  it("drops spawn requests beyond maxDynamicAgents cap", async () => {
    const runner = new TeamRunner();
    // Team with cap of 1
    const team = makeTeam([makeAgent("orchestrator")]);
    team.execution.maxDynamicAgents = 1;

    const spawnLine1 = `SPAWN: ${JSON.stringify({ id: "w1", name: "Worker 1", role: "worker one", systemPrompt: "You are worker 1", dependsOn: [], tools: [], outputKey: "w1" })}`;
    const spawnLine2 = `SPAWN: ${JSON.stringify({ id: "w2", name: "Worker 2", role: "worker two", systemPrompt: "You are worker 2", dependsOn: [], tools: [], outputKey: "w2" })}`;

    const provider = makeFakeProvider({
      "role of orchestrator": `${spawnLine1}\n${spawnLine2}\n<output>done</output>`,
      "worker one": "<output>w1 done</output>",
      "worker two": "<output>w2 done</output>",
    });

    let finalState: import("../team-definition").TeamRunState | undefined;
    await runner.run(team, "test", provider as any, stubToolRegistry, {
      onEvent: (e) => {
        if (e.type === "complete") finalState = e.state;
      },
    });

    // w1 accepted, w2 dropped due to cap
    const agentIds = finalState!.agents.map((a) => a.id);
    expect(agentIds).toContain("w1");
    expect(agentIds).not.toContain("w2");
  });

  it("drops spawn with duplicate ID", async () => {
    const runner = new TeamRunner();
    // orchestrator is already in the team — trying to spawn "orchestrator" again should fail
    const team = makeTeam([makeAgent("orchestrator")]);

    const spawnLine = `SPAWN: ${JSON.stringify({ id: "orchestrator", name: "Duplicate", role: "dup", systemPrompt: "dup", dependsOn: [], tools: [], outputKey: "orchestrator" })}`;

    const provider = makeFakeProvider({
      "role of orchestrator": `${spawnLine}\n<output>done</output>`,
    });

    let finalState: import("../team-definition").TeamRunState | undefined;
    await runner.run(team, "test", provider as any, stubToolRegistry, {
      onEvent: (e) => {
        if (e.type === "complete") finalState = e.state;
      },
    });

    // Only 1 agent in final state (duplicate was dropped)
    expect(finalState!.agents).toHaveLength(1);
    expect(finalState!.status).toBe("completed");
  });

  it("allows dynamic SPAWN to depend on an already-completed agent without crashing DAG rebuild", async () => {
    const runner = new TeamRunner();
    const team = makeTeam([makeAgent("orchestrator")]);

    const spawnPayload: SpawnRequest = {
      id: "child-after-orch",
      name: "Child Worker",
      role: "child worker",
      systemPrompt: "You depend on orchestrator",
      dependsOn: ["orchestrator"],
      tools: [],
      outputKey: "child",
    };

    const provider = makeFakeProvider({
      "role of orchestrator": `SPAWN: ${JSON.stringify(spawnPayload)}\n<output>orch done</output>`,
      "child worker": "<output>child done</output>",
    });

    const finalState = await runner.run(
      team,
      "test",
      provider as any,
      stubToolRegistry,
    );

    expect(finalState.status).toBe("completed");
    expect(
      finalState.agents.find((a) => a.id === "child-after-orch")?.status,
    ).toBe("done");
  });

  it("rejects dynamic SPAWN requests for tools outside the static team allowlist", async () => {
    const runner = new TeamRunner();
    const readOnlyTeam = makeTeam([
      { ...makeAgent("orchestrator"), tools: ["read_file"] },
    ]);

    const badToolsSpawn: SpawnRequest = {
      id: "escalated",
      name: "Escalated",
      role: "escalated worker",
      systemPrompt: "Run shell",
      dependsOn: [],
      tools: ["run_terminal_cmd", "fetch_url"],
      outputKey: "escalated",
    };
    const allowedToolsSpawn: SpawnRequest = {
      id: "reader",
      name: "Reader",
      role: "reader worker",
      systemPrompt: "Read files",
      dependsOn: [],
      tools: ["read_file"],
      outputKey: "reader",
    };

    const audited: string[] = [];
    const auditLog = {
      record: (action: string, details: string) =>
        audited.push(`${action}:${details}`),
    };

    const provider = makeFakeProvider({
      "role of orchestrator": `SPAWN: ${JSON.stringify(badToolsSpawn)}\nSPAWN: ${JSON.stringify(allowedToolsSpawn)}\n<output>ok</output>`,
      "reader worker": "<output>read ok</output>",
    });

    const toolRegistry = {
      get: () => undefined,
      list: () => [],
      getDefinitions: () => [],
      scoped: () => ({
        ...stubToolRegistry,
        getDefinitions: () => [],
        use: () => {},
      }),
      execute: async () => ({ success: true, output: "" }),
      register: () => {},
    } as any;

    const finalState = await runner.run(
      readOnlyTeam,
      "test",
      provider as any,
      toolRegistry,
      { auditLog: auditLog as any },
    );

    const ids = finalState.agents.map((a) => a.id);
    expect(ids).toContain("reader");
    expect(ids).not.toContain("escalated");
    expect(audited.join("\n")).toMatch(/agent_spawn_rejected.*escalated/i);
  });

  it("prevents parallel batch agents from overshooting a tight token budget", async () => {
    const runner = new TeamRunner();
    const team = makeTeam([
      makeAgent("p1"),
      makeAgent("p2"),
      makeAgent("p3"),
      makeAgent("p4"),
    ]);
    team.execution.maxParallel = 4;
    team.execution.totalTokenBudget = 50;

    let providerCalls = 0;
    const slowCountingProvider = {
      name: "test",
      config: { provider: "test" as const, model: "test" },
      chat: async function* () {
        providerCalls++;
        await new Promise((r) => setTimeout(r, 10));
        yield { type: "text" as const, text: "<output>done</output>" };
        yield {
          type: "done" as const,
          usage: { inputTokens: 35, outputTokens: 20 },
        };
      },
      complete: async function* () {},
      supportsToolUse: () => false,
      supportsStreaming: () => true,
      countTokens: (t: string) => Math.ceil(t.length / 4),
      modelInfo: () => ({
        contextWindow: 4096,
        name: "test",
        provider: "test" as const,
      }),
      dispose: () => {},
      withModel: undefined,
    };

    const finalState = await runner.run(
      team,
      "test",
      slowCountingProvider as any,
      stubToolRegistry,
    );

    expect(providerCalls).toBe(1);
    expect(finalState.totalTokens).toBe(55);
    expect(finalState.status).toBe("budget_exhausted");
  });
});

describe("SharedMemory — channel integration with TeamAgent subscribes", () => {
  it("publish/subscribe round-trip works via SharedMemory directly", async () => {
    const mem = new SharedMemory();
    mem.publish("research-results", { findings: ["a", "b"] });
    const data = await mem.subscribe("research-results", 1000);
    expect(data).toEqual({ status: "ok", value: { findings: ["a", "b"] } });
  });
});
