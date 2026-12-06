import { describe, it, expect, vi } from "vitest";
import {
  ContextWindowManager,
  isContextOverflowOrMemoryError,
} from "@/providers/context-manager";
import type {
  LLMMessage,
  LLMProvider,
  ToolDefinition,
} from "@/providers/types";

function createCharProvider(contextWindow: number): LLMProvider {
  return {
    name: "char-mock",
    config: {
      provider: "char-mock",
      model: "test",
      maxTokens: 100,
      temperature: 0,
    },
    countTokens: (text: string) => Math.ceil(text.length / 4),
    modelInfo: () => ({
      id: "test",
      name: "Test",
      provider: "char-mock",
      contextWindow,
      maxOutputTokens: 100,
      supportsToolUse: true,
      supportsImages: true,
      supportsStreaming: true,
    }),
    chat: vi.fn(),
    complete: vi.fn(),
    supportsToolUse: () => true,
    supportsStreaming: () => true,
    dispose: vi.fn(),
  } as unknown as LLMProvider;
}

describe("ContextWindowManager — token estimation accuracy", () => {
  it("includes assistant toolCalls in estimateTokens", () => {
    const manager = new ContextWindowManager(createCharProvider(4000));
    const base: LLMMessage[] = [{ role: "assistant", content: "" }];
    const withToolCalls: LLMMessage[] = [
      {
        role: "assistant",
        content: "",
        toolCalls: [
          {
            id: "call_1",
            name: "read_file",
            arguments: { filePath: "src/very/long/path/to/file.ts" },
          },
        ],
      },
    ];

    expect(manager.estimateTokens(withToolCalls)).toBeGreaterThan(
      manager.estimateTokens(base),
    );
  });

  it("includes tool_use content blocks in estimateTokens", () => {
    const manager = new ContextWindowManager(createCharProvider(4000));
    const base: LLMMessage[] = [{ role: "assistant", content: [] }];
    const withToolUse: LLMMessage[] = [
      {
        role: "assistant",
        content: [
          {
            type: "tool_use",
            id: "tu_1",
            name: "edit_file",
            input: { filePath: "src/app.ts", oldText: "abc", newText: "xyz" },
          },
        ],
      },
    ];

    expect(manager.estimateTokens(withToolUse)).toBeGreaterThan(
      manager.estimateTokens(base),
    );
  });

  it("includes image content blocks in estimateTokens", () => {
    const manager = new ContextWindowManager(createCharProvider(4000));
    const base: LLMMessage[] = [{ role: "user", content: [] }];
    const withImage: LLMMessage[] = [
      {
        role: "user",
        content: [
          { type: "image", imageData: "aGVsbG8=", mimeType: "image/png" },
        ],
      },
    ];

    expect(manager.estimateTokens(withImage)).toBeGreaterThan(
      manager.estimateTokens(base) + 100,
    );
  });

  it("includes options.tools schemas in estimateTokens and fitMessages", () => {
    // Budget = 200 - 100 = 100 tokens
    const manager = new ContextWindowManager(createCharProvider(200));
    const tools: ToolDefinition[] = [
      {
        name: "search_codebase",
        description:
          "Search the entire repository for symbols, definitions, and references across all files.",
        parameters: {
          type: "object",
          properties: {
            query: {
              type: "string",
              description: "The search query string to match against symbols.",
            },
          },
          required: ["query"],
        },
      },
    ];
    const messages: LLMMessage[] = [
      { role: "system", content: "You are helpful." },
      { role: "user", content: "First turn ".repeat(10) },
      { role: "assistant", content: "First reply ".repeat(10) },
      { role: "user", content: "Latest question" },
    ];

    const withoutTools = manager.estimateTokens(messages);
    const withTools = manager.estimateTokens(messages, { tools });
    expect(withTools).toBeGreaterThan(withoutTools);

    const fitted = manager.fitMessages(messages, { tools });
    expect(fitted.length).toBeLessThan(messages.length);
    expect(manager.estimateTokens(fitted, { tools })).toBeLessThanOrEqual(
      manager.availableTokens(messages),
    );
  });
});

describe("ContextWindowManager.compactForRetry & overflow detection", () => {
  it("recognizes 507 and context-overflow error strings", () => {
    expect(
      isContextOverflowOrMemoryError(
        "507 model memory-admission failure (kv cache full)",
      ),
    ).toBe(true);
    expect(
      isContextOverflowOrMemoryError(
        "context_length_exceeded: too many tokens",
      ),
    ).toBe(true);
    expect(
      isContextOverflowOrMemoryError(
        "This model's maximum context length is 8192",
      ),
    ).toBe(true);
    expect(isContextOverflowOrMemoryError("401 Unauthorized")).toBe(false);
    expect(isContextOverflowOrMemoryError("429 Rate limit exceeded")).toBe(
      false,
    );
  });

  it("compacts multi-turn messages for retry using summarize", async () => {
    const manager = new ContextWindowManager(createCharProvider(4000));
    const messages: LLMMessage[] = [
      { role: "system", content: "System." },
      { role: "user", content: "Turn 1 ".repeat(30) },
      { role: "assistant", content: "Reply 1 ".repeat(30) },
      { role: "user", content: "Turn 2 ".repeat(30) },
      { role: "assistant", content: "Reply 2 ".repeat(30) },
      { role: "user", content: "Newest question" },
    ];

    const compacted = await manager.compactForRetry(
      messages,
      async () => "Summary of earlier turns.",
    );
    expect(compacted).not.toBeNull();
    expect(manager.estimateTokens(compacted!)).toBeLessThan(
      manager.estimateTokens(messages),
    );
    expect(compacted![compacted!.length - 1].content).toBe("Newest question");
  });

  it("shrinks tool results when only a single group remains", async () => {
    const manager = new ContextWindowManager(createCharProvider(4000));
    const messages: LLMMessage[] = [
      { role: "system", content: "System." },
      { role: "tool", content: "x".repeat(2000), toolCallId: "c1" },
    ];

    const compacted = await manager.compactForRetry(
      messages,
      async () => "unused",
    );
    expect(compacted).not.toBeNull();
    expect(manager.estimateTokens(compacted!)).toBeLessThan(
      manager.estimateTokens(messages),
    );
  });

  it("returns null when nothing can be compacted further", async () => {
    const manager = new ContextWindowManager(createCharProvider(4000));
    const messages: LLMMessage[] = [
      { role: "system", content: "System." },
      { role: "user", content: "Hi" },
    ];

    const compacted = await manager.compactForRetry(
      messages,
      async () => "unused",
    );
    expect(compacted).toBeNull();
  });
});
