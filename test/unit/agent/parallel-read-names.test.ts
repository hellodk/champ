/**
 * TDD for P1-9: read-only parallel reads must use the registered snake_case
 * tool names and remain bounded by a concurrency cap.
 */
import { describe, it, expect, vi } from "vitest";
import { ToolCallingLoop } from "@/agent/tool-calling-loop";
import type { LLMMessage, LLMProvider, StreamDelta } from "@/providers/types";
import type { ToolExecutionContext } from "@/tools/types";

const READ_NAMES = [
  "read_file",
  "list_directory",
  "grep_search",
  "read_file",
  "list_directory",
  "grep_search",
];

function createProvider(): LLMProvider {
  let callIdx = 0;
  return {
    name: "mock",
    config: { provider: "mock", model: "test" },
    chat: vi.fn(async function* (): AsyncGenerator<StreamDelta> {
      if (callIdx++ === 0) {
        for (let i = 0; i < READ_NAMES.length; i += 1) {
          yield {
            type: "tool_call_start",
            toolCall: {
              id: `c${i}`,
              name: READ_NAMES[i],
              arguments: { path: `f${i}.txt` },
            },
          };
          yield { type: "tool_call_end" };
        }
        yield { type: "done", usage: { inputTokens: 10, outputTokens: 1 } };
        return;
      }
      yield { type: "text", text: "done" };
      yield { type: "done", usage: { inputTokens: 1, outputTokens: 1 } };
    }),
    complete: vi.fn(),
    supportsToolUse: () => true,
    supportsStreaming: () => true,
    countTokens: (text: string) => Math.ceil(text.length / 4),
    modelInfo: () => ({
      id: "test",
      name: "Test",
      provider: "mock",
      contextWindow: 100_000,
      maxOutputTokens: 1024,
      supportsToolUse: true,
      supportsImages: false,
      supportsStreaming: true,
    }),
    dispose: vi.fn(),
  } as unknown as LLMProvider;
}

function createContext(): ToolExecutionContext {
  return {
    workspaceRoot: "/tmp",
    abortSignal: new AbortController().signal,
    reportProgress: () => {},
    requestApproval: async () => true,
  };
}

describe("P1-9 parallel read tools", () => {
  it("executes registered underscore names concurrently with a bounded cap", async () => {
    const executedNames: string[] = [];
    let active = 0;
    let maxActive = 0;
    const registry = {
      getDefinitions: () => [],
      execute: vi.fn(async (name: string) => {
        executedNames.push(name);
        active += 1;
        maxActive = Math.max(maxActive, active);
        await new Promise((resolve) => setTimeout(resolve, 10));
        active -= 1;
        return { success: true, output: "ok" };
      }),
    };

    const loop = new ToolCallingLoop(
      createProvider(),
      registry as never,
      createContext(),
    );
    await loop.run([{ role: "user", content: "read files" }] as LLMMessage[]);

    expect(executedNames).toEqual(READ_NAMES);
    expect(executedNames.every((name) => !name.includes("-"))).toBe(true);
    expect(maxActive).toBeGreaterThan(1);
    expect(maxActive).toBeLessThanOrEqual(4);
  });
});
