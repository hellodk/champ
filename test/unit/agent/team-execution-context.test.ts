/**
 * Regression: team agents must use the same execution-control context as chat,
 * CLI and server surfaces — policy, checkpoint hook and backend are not
 * optional just because the caller is a team.
 */
import { describe, it, expect, vi } from "vitest";
import { TeamAgent } from "@/agent/team-agent";
import { SharedMemory } from "@/agent/shared-memory";
import { ToolRegistry } from "@/tools/registry";
import { TeamRunner } from "@/agent/team-runner";
import type { TeamDefinition } from "@/agent/team-definition";
import { PolicyEngine, type PolicyRule } from "@/policy/engine";
import type { LLMMessage } from "@/providers/types";

const def = {
  id: "team-tool-agent",
  name: "Team tool agent",
  role: "Tester",
  systemPrompt: "You are a test agent.",
  dependsOn: [] as string[],
  condition: "",
  tools: ["mutate_file"],
  model: "",
  maxTokens: 100,
  outputKey: "team_tool_agent",
  outputFormat: "text" as const,
  selfCritique: false,
  subscribes: [] as string[],
  selfCritiqueMinContextWindow: 32768,
};

function toolProvider() {
  let call = 0;
  return {
    name: "tool-provider",
    config: { provider: "tool-provider" as const, model: "tool-provider" },
    chat: async function* (_m: LLMMessage[]) {
      call++;
      if (call === 1) {
        yield {
          type: "tool_call_start" as const,
          toolCall: { id: "c1", name: "mutate_file", arguments: {} },
        };
        yield {
          type: "tool_call_delta" as const,
          toolCallId: "c1",
          argumentsDelta: '{"path":"a.ts"}',
        };
        yield { type: "tool_call_end" as const, toolCallId: "c1" };
        yield {
          type: "done" as const,
          usage: { inputTokens: 10, outputTokens: 5 },
        };
      } else {
        yield { type: "text" as const, text: "done" };
        yield {
          type: "done" as const,
          usage: { inputTokens: 1, outputTokens: 1 },
        };
      }
    },
    complete: async function* () {},
    supportsToolUse: () => true,
    supportsStreaming: () => true,
    countTokens: (t: string) => Math.ceil(t.length / 4),
    modelInfo: () => ({
      contextWindow: 100_000,
      maxOutputTokens: 1000,
      supportsToolUse: true,
      supportsImages: false,
      supportsStreaming: true,
      name: "tool-provider",
      provider: "tool-provider" as const,
    }),
    dispose: () => {},
  };
}

function registry(executed: string[]): ToolRegistry {
  const reg = new ToolRegistry();
  reg.register({
    name: "mutate_file",
    description: "mutates",
    parameters: {
      type: "object",
      properties: { path: { type: "string" } },
      required: ["path"],
    },
    requiresApproval: true,
    mutationPaths: (args) => [String(args.path)],
    execute: async () => {
      executed.push("mutate_file");
      return { success: true, output: "ok" };
    },
  });
  return reg;
}

describe("TeamAgent shared execution context", () => {
  it("forwards policy to team tool calls and denies blocked tools", async () => {
    const executed: string[] = [];
    const onBeforeMutation = vi.fn().mockResolvedValue(undefined);
    const policy = new PolicyEngine({
      managed: [
        {
          scope: "managed",
          kind: "tool",
          target: "mutate_file",
          decision: "DENY",
        } satisfies PolicyRule,
      ],
    });
    const agent = new TeamAgent(
      def,
      toolProvider() as any,
      undefined,
      registry(executed),
      undefined,
      async () => true,
      undefined,
      "supervised",
      undefined,
      {
        policy,
        onBeforeMutation,
      },
    );
    await agent.execute(
      { userRequest: "mutate", context: [] },
      new SharedMemory(),
    );
    expect(executed).toEqual([]);
    expect(onBeforeMutation).not.toHaveBeenCalled();
  });

  it("requires tool approval under a supervised profile even in auto team mode", async () => {
    const executed: string[] = [];
    const approval = vi.fn().mockResolvedValue(false);
    const team: TeamDefinition = {
      name: "approval team",
      description: "test",
      version: "1",
      sourcePath: "/test/team.yaml",
      defaults: {},
      execution: {
        maxParallel: 1,
        totalTokenBudget: 100_000,
        timeoutSeconds: 10,
        retries: 0,
        checkpoints: false,
        mode: "auto",
      },
      agents: [def],
    };
    const runner = new TeamRunner();
    await runner.run(
      team,
      "mutate",
      toolProvider() as any,
      registry(executed),
      {
        permissionProfile: "supervised",
        requestApproval: approval,
        maxIterations: 3,
      },
    );
    expect(approval).toHaveBeenCalled();
    expect(executed).toEqual([]);
  });

  it("runs the checkpoint hook for allowed team tool calls", async () => {
    const executed: string[] = [];
    const onBeforeMutation = vi.fn().mockResolvedValue(undefined);
    const agent = new TeamAgent(
      def,
      toolProvider() as any,
      undefined,
      registry(executed),
      undefined,
      async () => true,
      undefined,
      "autonomous",
      undefined,
      { onBeforeMutation },
    );
    await agent.execute(
      { userRequest: "mutate", context: [] },
      new SharedMemory(),
    );
    expect(executed).toEqual(["mutate_file"]);
    expect(onBeforeMutation).toHaveBeenCalledWith(["a.ts"]);
  });
});
