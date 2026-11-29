/**
 * TDD (#257): abort-aware critique/retry, bounded SPAWN ingestion with an
 * audit trail, and typed abortable shared-memory subscriptions.
 */
import { describe, expect, it, vi } from "vitest";
import { TeamAgent } from "@/agent/team-agent";
import { TeamRunner } from "@/agent/team-runner";
import { SharedMemory } from "@/agent/shared-memory";
import type {
  TeamDefinition,
  TeamAgentDefinition,
} from "@/agent/team-definition";

function def(
  overrides: Partial<TeamAgentDefinition> = {},
): Required<TeamAgentDefinition> {
  return {
    id: "worker",
    name: "Worker",
    role: "worker role",
    systemPrompt: "You are a worker",
    dependsOn: [],
    condition: "",
    tools: [],
    model: "",
    maxTokens: 1000,
    outputKey: "worker",
    outputFormat: "text" as const,
    selfCritique: true,
    selfCritiqueMinContextWindow: 1000,
    subscribes: [],
    ...overrides,
  } as Required<TeamAgentDefinition>;
}

function providerYielding(chunks: Array<Array<Record<string, unknown>>>) {
  let call = 0;
  return {
    name: "test",
    config: { provider: "test" as const, model: "test" },
    chat: async function* () {
      const turn = chunks[Math.min(call, chunks.length - 1)] ?? [];
      call += 1;
      for (const chunk of turn) yield chunk;
    },
    complete: async function* () {},
    supportsToolUse: () => false,
    supportsStreaming: () => true,
    countTokens: () => 0,
    modelInfo: () => ({
      contextWindow: 32768,
      name: "test",
      provider: "test" as const,
    }),
    dispose: () => {},
  };
}

const memory = () => new SharedMemory();

describe("team agentic workflows (#257)", () => {
  it("stops critique and retry when the turn is aborted", async () => {
    const controller = new AbortController();
    const critiqueStarted = Promise.withResolvers<void>();
    let calls = 0;
    const provider = {
      ...providerYielding([]),
      async *chat(
        _messages: unknown[],
        options?: { abortSignal?: AbortSignal },
      ) {
        calls += 1;
        if (calls === 1) {
          yield { type: "text", text: "<output>first</output>" };
          yield { type: "done", usage: { inputTokens: 1, outputTokens: 1 } };
          return;
        }
        if (calls === 2) {
          critiqueStarted.resolve();
          yield { type: "text", text: "ISSUE: bad output" };
          yield { type: "done", usage: { inputTokens: 1, outputTokens: 1 } };
          return;
        }
        yield { type: "text", text: "<output>retry</output>" };
        await new Promise<void>((resolve) => {
          if (options?.abortSignal?.aborted) return resolve();
          options?.abortSignal?.addEventListener("abort", () => resolve(), {
            once: true,
          });
          setTimeout(resolve, 1000);
        });
        yield { type: "done", usage: { inputTokens: 1, outputTokens: 1 } };
      },
    };
    const agent = new TeamAgent(
      def(),
      provider as never,
      undefined,
      undefined,
      controller.signal,
    );

    const run = agent.execute({ userRequest: "do it", context: [] }, memory());
    await critiqueStarted.promise;
    controller.abort();

    await expect(run).resolves.toMatchObject({ output: "first" });
    expect(calls).toBeLessThanOrEqual(3);
  });

  it("audits SPAWN requests rejected by the cap", async () => {
    const recorded: string[] = [];
    const auditLog = {
      record: (_action: string, details: string) => recorded.push(details),
    };
    const team: TeamDefinition = {
      name: "spawn team",
      description: "",
      version: "1",
      sourcePath: "/test/team.yaml",
      defaults: { model: "", maxTokens: 1000 },
      execution: {
        maxParallel: 1,
        totalTokenBudget: 100_000,
        timeoutSeconds: 10,
        retries: 0,
        checkpoints: false,
        mode: "auto",
        maxDynamicAgents: 1,
      },
      agents: [def({ selfCritique: false })],
    };
    const spawn = (id: string) =>
      `SPAWN: ${JSON.stringify({ id, name: id, role: "worker role", systemPrompt: "You are a worker", dependsOn: [], tools: [], outputKey: id })}`;
    const provider = providerYielding([
      [
        {
          type: "text",
          text: `${spawn("w1")}\n${spawn("w2")}\n<output>done</output>`,
        },
        { type: "done", usage: { inputTokens: 1, outputTokens: 1 } },
      ],
      [
        { type: "text", text: "<output>done</output>" },
        { type: "done", usage: { inputTokens: 1, outputTokens: 1 } },
      ],
    ]);

    await new TeamRunner().run(
      team,
      "test",
      provider as never,
      {
        get: () => undefined,
        list: () => [],
        execute: async () => ({ success: true, output: "" }),
        register: () => {},
      } as never,
      { auditLog: auditLog as never },
    );

    expect(recorded.join("\n")).toMatch(/w2.*cap|cap.*w2/i);
  });

  it("distinguishes a timeout from a published null", async () => {
    const result = await memory().subscribe("missing", 10);
    expect(result).toMatchObject({ status: "timeout" });
  });

  it("returns promptly when subscription is aborted", async () => {
    const controller = new AbortController();
    const started = Date.now();
    const waiting = memory().subscribe("missing", 5000, controller.signal);
    setTimeout(() => controller.abort(), 10);

    await expect(waiting).resolves.toMatchObject({ status: "aborted" });
    expect(Date.now() - started).toBeLessThan(1000);
  });
});
