import { describe, it, expect, vi } from "vitest";
import { AgentController } from "@/agent/agent-controller";
import { ToolCallingLoop } from "@/agent/tool-calling-loop";
import { ToolRegistry } from "@/tools/registry";
import type { LLMMessage, LLMProvider, StreamDelta } from "@/providers/types";

function createOverflowRetryProvider(): {
  provider: LLMProvider;
  sentMessageCounts: number[];
} {
  const sentMessageCounts: number[] = [];
  let chatCalls = 0;

  const chat = vi.fn().mockImplementation(async function* (
    messages: LLMMessage[],
  ) {
    chatCalls += 1;
    const isSummarizer =
      messages.length <= 2 &&
      String(messages[0]?.content ?? "")
        .toLowerCase()
        .includes("summar");
    if (isSummarizer) {
      yield { type: "text", text: "Condensed earlier conversation." };
      yield { type: "done", usage: { inputTokens: 10, outputTokens: 5 } };
      return;
    }

    sentMessageCounts.push(messages.length);
    if (sentMessageCounts.length === 1) {
      yield {
        type: "error",
        error:
          "OpenAICompatible API error 507: model memory-admission failure (kv cache full)",
      };
      return;
    }

    yield { type: "text", text: "Recovered after compaction." };
    yield { type: "done", usage: { inputTokens: 20, outputTokens: 6 } };
  });

  const provider = {
    name: "mock",
    config: { provider: "mock", model: "test", maxTokens: 512, temperature: 0 },
    chat,
    complete: vi.fn(),
    supportsToolUse: () => true,
    supportsStreaming: () => true,
    countTokens: (t: string) => Math.ceil(t.length / 4),
    modelInfo: () => ({
      id: "test",
      name: "Test",
      provider: "mock",
      contextWindow: 100_000,
      maxOutputTokens: 512,
      supportsToolUse: true,
      supportsImages: false,
      supportsStreaming: true,
    }),
    dispose: vi.fn(),
  } as unknown as LLMProvider;

  return { provider, sentMessageCounts };
}

describe("Automatic context compaction retry on 507 / overflow", () => {
  it("AgentController compacts context and retries when provider returns 507", async () => {
    const { provider, sentMessageCounts } = createOverflowRetryProvider();
    const controller = new AgentController(
      provider,
      new ToolRegistry(),
      process.cwd(),
    );

    // Seed multi-turn history so compactForRetry has older turns to compact
    controller.setHistory([
      { role: "user", content: "Turn 1: inspect src/a.ts" },
      { role: "assistant", content: "I inspected src/a.ts." },
      { role: "user", content: "Turn 2: inspect src/b.ts" },
      { role: "assistant", content: "I inspected src/b.ts." },
    ]);

    const events: Array<{ type: string; [key: string]: unknown }> = [];
    const result = await controller.processMessage("Turn 3: summarize", {
      onEvent: (ev) => events.push(ev),
    });
    expect(result.text).toContain("Recovered after compaction.");
    expect(result.compactions).toBeGreaterThanOrEqual(1);
    expect(sentMessageCounts).toHaveLength(2);
    expect(sentMessageCounts[1]).toBeLessThan(sentMessageCounts[0]);
    expect(events.some((e) => e.type === "error")).toBe(false);
  });

  it("ToolCallingLoop compacts context and retries when provider throws 507", async () => {
    const sentCounts: number[] = [];
    let attempt = 0;

    const provider = {
      name: "mock",
      config: {
        provider: "mock",
        model: "test",
        maxTokens: 512,
        temperature: 0,
      },
      chat: vi.fn().mockImplementation(async function* (
        messages: LLMMessage[],
      ) {
        const isSummarizer =
          messages.length <= 2 &&
          String(messages[0]?.content ?? "")
            .toLowerCase()
            .includes("summar");
        if (isSummarizer) {
          yield { type: "text", text: "Summary." };
          yield { type: "done", usage: { inputTokens: 5, outputTokens: 2 } };
          return;
        }
        attempt += 1;
        sentCounts.push(messages.length);
        if (attempt === 1) {
          throw new Error("HTTP 507 memory-admission failure");
        }
        yield { type: "text", text: "Loop recovered." };
        yield { type: "done", usage: { inputTokens: 12, outputTokens: 4 } };
      }),
      complete: vi.fn(),
      supportsToolUse: () => true,
      supportsStreaming: () => true,
      countTokens: (t: string) => Math.ceil(t.length / 4),
      modelInfo: () => ({
        id: "test",
        name: "Test",
        provider: "mock",
        contextWindow: 100_000,
        maxOutputTokens: 512,
        supportsToolUse: true,
        supportsImages: false,
        supportsStreaming: true,
      }),
      dispose: vi.fn(),
    } as unknown as LLMProvider;

    const loop = new ToolCallingLoop(provider, new ToolRegistry(), {
      workspaceRoot: process.cwd(),
      abortSignal: new AbortController().signal,
      reportProgress: () => {},
      requestApproval: async () => false,
    });

    const messages: LLMMessage[] = [
      { role: "system", content: "System prompt" },
      { role: "user", content: "Turn 1" },
      { role: "assistant", content: "Reply 1" },
      { role: "user", content: "Turn 2" },
      { role: "assistant", content: "Reply 2" },
      { role: "user", content: "Turn 3" },
    ];

    const result = await loop.run(messages);
    expect(result.status).toBe("success");
    expect(result.text).toBe("Loop recovered.");
    expect(sentCounts).toHaveLength(2);
    expect(sentCounts[1]).toBeLessThan(sentCounts[0]);
  });
});
