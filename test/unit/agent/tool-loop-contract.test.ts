/**
 * TDD (#255): native tool-result messages, a final no-tools drain turn, an
 * overrideable iteration cap and raw JSON Schema pass-through.
 */
import { describe, it, expect, vi } from "vitest";
import { ToolCallingLoop } from "@/agent/tool-calling-loop";
import { ToolRegistry } from "@/tools/registry";
import type {
  LLMMessage,
  LLMProvider,
  StreamDelta,
  ToolDefinition,
} from "@/providers/types";
import type { Tool, ToolExecutionContext } from "@/tools/types";

interface ChatCall {
  messages: LLMMessage[];
  options?: { tools?: ToolDefinition[] };
}

function toolRegistry(output: string, schema?: ToolDefinition): ToolRegistry {
  const registry = new ToolRegistry();
  registry.register({
    name: "read_file",
    description: "read a file",
    parameters: schema?.parameters ?? {
      type: "object",
      properties: { path: { type: "string", description: "path" } },
      required: ["path"],
    },
    requiresApproval: false,
    execute: async () => ({ success: true, output }),
  } as unknown as Tool);
  return registry;
}

function providerWithTurns(turns: StreamDelta[][]): {
  provider: LLMProvider;
  calls: ChatCall[];
} {
  let idx = 0;
  const calls: ChatCall[] = [];
  const chat = vi.fn(async function* (
    messages: LLMMessage[],
    options?: { tools?: ToolDefinition[] },
  ) {
    calls.push({ messages: structuredClone(messages), options });
    const turn = turns[Math.min(idx, turns.length - 1)] ?? [];
    idx += 1;
    for (const delta of turn) yield delta;
  });
  const provider = {
    name: "mock",
    config: { provider: "mock", model: "test" },
    chat,
    complete: vi.fn(),
    supportsToolUse: () => true,
    supportsStreaming: () => true,
    countTokens: (text: string) => Math.ceil(text.length / 4),
    modelInfo: () => ({
      id: "test",
      name: "Test",
      provider: "mock",
      contextWindow: 8192,
      maxOutputTokens: 1024,
      supportsToolUse: true,
      supportsImages: false,
      supportsStreaming: true,
    }),
    dispose: vi.fn(),
  } as unknown as LLMProvider;
  return { provider, calls };
}

function context(): ToolExecutionContext {
  return {
    workspaceRoot: "/tmp",
    abortSignal: new AbortController().signal,
    reportProgress: () => {},
    requestApproval: async () => true,
  };
}

function toolCallTurn(): StreamDelta[] {
  return [
    {
      type: "tool_call_start",
      toolCall: { id: "c1", name: "read_file", arguments: { path: "x" } },
    },
    { type: "tool_call_end" },
    { type: "text", text: "reading" },
    { type: "done", usage: { inputTokens: 10, outputTokens: 1 } },
  ];
}

const finalTurn: StreamDelta[] = [
  { type: "text", text: "final answer using tool output" },
  { type: "done", usage: { inputTokens: 12, outputTokens: 2 } },
];

describe("ToolCallingLoop contract (#255)", () => {
  it("sends tool results as role=tool with the matching toolCallId", async () => {
    const { provider, calls } = providerWithTurns([toolCallTurn(), finalTurn]);
    const loop = new ToolCallingLoop(provider, toolRegistry("body"), context());

    await loop.run([{ role: "user", content: "read x" }]);

    const toolMessages = calls
      .flatMap((c) => c.messages)
      .filter((m) => m.role === "tool");
    expect(toolMessages.length).toBeGreaterThan(0);
    expect(toolMessages[0].toolCallId).toBe("c1");
    expect(toolMessages[0].content).toContain("body");
    expect(
      calls.some((c) =>
        c.messages.some(
          (m) =>
            m.role === "user" &&
            Array.isArray(m.content) &&
            m.content.some((b) => b.type === "tool_result"),
        ),
      ),
    ).toBe(false);
  });

  it("consumes tool results in a final no-tools turn", async () => {
    const { provider, calls } = providerWithTurns([toolCallTurn(), finalTurn]);
    const loop = new ToolCallingLoop(provider, toolRegistry("body"), context());

    const result = await loop.run([{ role: "user", content: "read x" }]);

    expect(result.text).toBe("final answer using tool output");
    expect(calls.at(-1)?.messages.at(-1)).toMatchObject({
      role: "tool",
      toolCallId: "c1",
    });
  });

  it("honours an injected maxIterations and stops issuing tools", async () => {
    const endlessToolTurn = toolCallTurn();
    const { provider, calls } = providerWithTurns([
      endlessToolTurn,
      endlessToolTurn,
      finalTurn,
    ]);
    const loop = new ToolCallingLoop(
      provider,
      toolRegistry("body"),
      context(),
      undefined,
      undefined,
      2,
    );

    await loop.run([{ role: "user", content: "read x" }]);

    const toolTurns = calls.filter((c) => c.options?.tools !== undefined);
    expect(toolTurns).toHaveLength(2);
    expect(calls.at(-1)?.options?.tools).toBeUndefined();
  });

  it("passes nested JSON Schema through to the provider untouched", async () => {
    const nested: ToolDefinition = {
      name: "read_file",
      description: "read a file",
      parameters: {
        type: "object",
        properties: {
          path: {
            type: "string",
            description: "path",
          },
          options: {
            type: "object",
            description: "decode options",
            properties: {
              offset: { type: "integer", description: "line offset" },
            },
            required: ["offset"],
          },
        },
        required: ["path"],
      },
    };
    const { provider, calls } = providerWithTurns([finalTurn]);
    const loop = new ToolCallingLoop(
      provider,
      toolRegistry("body", nested),
      context(),
    );

    await loop.run([{ role: "user", content: "read x" }]);

    expect(calls[0].options?.tools?.[0].parameters).toEqual(nested.parameters);
  });
});
