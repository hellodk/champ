/**
 * TDD: Tests for OllamaProvider.
 * Tests local model interaction, streaming, model listing.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";
import { OllamaProvider } from "@/providers/ollama";
import type { LLMMessage, StreamDelta } from "@/providers/types";

// Mock fetch for Ollama HTTP calls
const mockFetch = vi.fn();
vi.stubGlobal("fetch", mockFetch);

describe("OllamaProvider", () => {
  let provider: OllamaProvider;

  beforeEach(() => {
    mockFetch.mockReset();
    provider = new OllamaProvider({
      provider: "ollama",
      model: "llama3.1",
      baseUrl: "http://localhost:11434",
      maxTokens: 2048,
      temperature: 0.7,
    });
  });

  it("should have correct name", () => {
    expect(provider.name).toBe("ollama");
  });

  it("should default baseUrl to localhost:11434", () => {
    const p = new OllamaProvider({
      provider: "ollama",
      model: "llama3.1",
      maxTokens: 2048,
      temperature: 0.7,
    });
    expect(p.config.baseUrl).toBe("http://localhost:11434");
  });

  it("should support streaming", () => {
    expect(provider.supportsStreaming()).toBe(true);
  });

  it("should report tool use support based on model capabilities", () => {
    // Ollama supports tool use for some models
    const result = provider.supportsToolUse();
    expect(typeof result).toBe("boolean");
  });

  it("should stream chat responses", async () => {
    // Mock the Ollama /api/chat endpoint
    const mockStream = new ReadableStream({
      start(controller) {
        controller.enqueue(
          new TextEncoder().encode(
            JSON.stringify({ message: { content: "Hello" }, done: false }) +
              "\n",
          ),
        );
        controller.enqueue(
          new TextEncoder().encode(
            JSON.stringify({
              message: { content: " world" },
              done: true,
              eval_count: 10,
              prompt_eval_count: 5,
            }) + "\n",
          ),
        );
        controller.close();
      },
    });

    mockFetch.mockResolvedValue({
      ok: true,
      body: mockStream,
    });

    const messages: LLMMessage[] = [{ role: "user", content: "Hi" }];
    const deltas: StreamDelta[] = [];
    for await (const delta of provider.chat(messages)) {
      deltas.push(delta);
    }

    expect(deltas.length).toBeGreaterThan(0);
    const textDeltas = deltas.filter((d) => d.type === "text");
    expect(textDeltas.length).toBeGreaterThan(0);
  });

  it("should stream completion responses for autocomplete", async () => {
    const mockStream = new ReadableStream({
      start(controller) {
        controller.enqueue(
          new TextEncoder().encode(
            JSON.stringify({ response: "function hello() {", done: false }) +
              "\n",
          ),
        );
        controller.enqueue(
          new TextEncoder().encode(
            JSON.stringify({ response: "}", done: true }) + "\n",
          ),
        );
        controller.close();
      },
    });

    mockFetch.mockResolvedValue({ ok: true, body: mockStream });

    const deltas: StreamDelta[] = [];
    for await (const delta of provider.complete("function he")) {
      deltas.push(delta);
    }

    expect(deltas.some((d) => d.type === "text")).toBe(true);
  });

  it("should handle connection errors gracefully", async () => {
    mockFetch.mockRejectedValue(new Error("Connection refused"));

    const messages: LLMMessage[] = [{ role: "user", content: "Hi" }];
    const deltas: StreamDelta[] = [];
    for await (const delta of provider.chat(messages)) {
      deltas.push(delta);
    }

    expect(deltas.some((d) => d.type === "error")).toBe(true);
  });

  it("should return model info", () => {
    const info = provider.modelInfo();
    expect(info.provider).toBe("ollama");
    expect(info.id).toBe("llama3.1");
  });

  it("should dispose cleanly", () => {
    expect(() => provider.dispose()).not.toThrow();
  });
});

describe("supportsToolUse with capability detection", () => {
  let provider: OllamaProvider;

  beforeEach(() => {
    mockFetch.mockReset();
    provider = new OllamaProvider({
      provider: "ollama",
      model: "llama3.1",
      baseUrl: "http://localhost:11434",
      maxTokens: 2048,
      temperature: 0.7,
    });
  });

  it("returns true when Ollama reports tools capability", async () => {
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        model_info: { "llama.context_length": 8192 },
        capabilities: ["completion", "tools", "insert"],
      }),
    });

    // Trigger detection
    provider.modelInfo();
    // Wait for detection
    await new Promise((r) => setTimeout(r, 10));

    expect(provider.supportsToolUse()).toBe(true);
  });

  it("returns false when Ollama reports no tools capability", async () => {
    const noToolsProvider = new OllamaProvider({
      provider: "ollama",
      model: "some-model",
      baseUrl: "http://localhost:11434",
      maxTokens: 2048,
      temperature: 0.7,
    });

    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        model_info: { "llama.context_length": 8192 },
        capabilities: ["completion"], // no "tools"
      }),
    });

    noToolsProvider.modelInfo();
    await new Promise((r) => setTimeout(r, 10));

    expect(noToolsProvider.supportsToolUse()).toBe(false);
  });

  it("falls back to name-based check when capabilities field is absent (old Ollama)", async () => {
    const llama31Provider = new OllamaProvider({
      provider: "ollama",
      model: "llama3.1",
      baseUrl: "http://localhost:11434",
      maxTokens: 2048,
      temperature: 0.7,
    });

    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: async () => ({
        model_info: { "llama.context_length": 8192 },
        // No capabilities field
      }),
    });

    llama31Provider.modelInfo();
    await new Promise((r) => setTimeout(r, 10));

    // Falls back to name-based check — llama3.1 is in TOOL_CALLING_MODELS_FALLBACK
    expect(llama31Provider.supportsToolUse()).toBe(true);
  });
});

// Helper: build a ReadableStream from an array of NDJSON objects
function createMockStream(
  chunks: Array<Record<string, unknown>>,
): ReadableStream {
  return new ReadableStream({
    start(controller) {
      for (const chunk of chunks) {
        controller.enqueue(
          new TextEncoder().encode(JSON.stringify(chunk) + "\n"),
        );
      }
      controller.close();
    },
  });
}

describe("stripThinkingTokens (streaming)", () => {
  let provider: OllamaProvider;

  beforeEach(() => {
    mockFetch.mockReset();
    provider = new OllamaProvider({
      provider: "ollama",
      model: "qwen3:8b",
      baseUrl: "http://localhost:11434",
      maxTokens: 2048,
      temperature: 0.7,
    });
  });

  it("suppresses complete thinking blocks in a single chunk", async () => {
    mockFetch
      .mockResolvedValueOnce({
        ok: true,
        json: async () => ({ model_info: {} }),
      }) // detectModelCapabilities
      .mockResolvedValueOnce({
        ok: true,
        body: createMockStream([
          {
            message: {
              content: "<think>internal reasoning</think>actual answer",
            },
            done: false,
          },
          {
            message: { content: "" },
            done: true,
            prompt_eval_count: 5,
            eval_count: 10,
          },
        ]),
      });

    const chunks: string[] = [];
    for await (const delta of provider.chat([
      { role: "user", content: "test" },
    ])) {
      if (delta.type === "text" && delta.text) chunks.push(delta.text);
    }

    const fullText = chunks.join("");
    expect(fullText).not.toContain("<think>");
    expect(fullText).not.toContain("internal reasoning");
    expect(fullText).toContain("actual answer");
  });

  it("suppresses reasoning across multiple chunks", async () => {
    mockFetch
      .mockResolvedValueOnce({
        ok: true,
        json: async () => ({ model_info: {} }),
      }) // detectModelCapabilities
      .mockResolvedValueOnce({
        ok: true,
        body: createMockStream([
          { message: { content: "<think>start of" }, done: false },
          { message: { content: "middle reasoning" }, done: false }, // must be suppressed
          { message: { content: "end</think>real answer" }, done: false },
          {
            message: { content: "" },
            done: true,
            prompt_eval_count: 5,
            eval_count: 10,
          },
        ]),
      });

    const chunks: string[] = [];
    for await (const delta of provider.chat([
      { role: "user", content: "test" },
    ])) {
      if (delta.type === "text" && delta.text) chunks.push(delta.text);
    }

    const fullText = chunks.join("");
    expect(fullText).not.toContain("middle reasoning");
    expect(fullText).not.toContain("start of");
    expect(fullText).toContain("real answer");
  });

  it("emits reasoning deltas for <think>...</think> blocks without leaking into text (#212)", async () => {
    mockFetch
      .mockResolvedValueOnce({
        ok: true,
        json: async () => ({ model_info: {} }),
      })
      .mockResolvedValueOnce({
        ok: true,
        body: createMockStream([
          { message: { content: "<think>step 1 " }, done: false },
          { message: { content: "step 2</think>final answer" }, done: false },
          {
            message: { content: "" },
            done: true,
            prompt_eval_count: 5,
            eval_count: 10,
          },
        ]),
      });

    const textChunks: string[] = [];
    const reasoningChunks: string[] = [];
    for await (const delta of provider.chat([
      { role: "user", content: "test" },
    ])) {
      if (delta.type === "text") textChunks.push(delta.text);
      if (delta.type === "reasoning") reasoningChunks.push(delta.text);
    }

    expect(textChunks.join("")).toBe("final answer");
    expect(reasoningChunks.join("")).toBe("step 1 step 2");
  });

  it("resets thinking state between separate chat calls", async () => {
    // First call — normal response
    mockFetch
      .mockResolvedValueOnce({
        ok: true,
        json: async () => ({ model_info: {} }),
      }) // detectModelCapabilities (first chat triggers it)
      .mockResolvedValueOnce({
        ok: true,
        body: createMockStream([
          { message: { content: "clean response" }, done: false },
          {
            message: { content: "" },
            done: true,
            prompt_eval_count: 5,
            eval_count: 10,
          },
        ]),
      })
      // Second call — no new detection needed (already resolved)
      .mockResolvedValueOnce({
        ok: true,
        body: createMockStream([
          { message: { content: "clean response" }, done: false },
          {
            message: { content: "" },
            done: true,
            prompt_eval_count: 5,
            eval_count: 10,
          },
        ]),
      });

    for (let i = 0; i < 2; i++) {
      const chunks: string[] = [];
      for await (const delta of provider.chat([
        { role: "user", content: "hi" },
      ])) {
        if (delta.type === "text" && delta.text) chunks.push(delta.text);
      }
      expect(chunks.join("")).toContain("clean response");
    }
  });
});

describe("context window detection is awaited before trimForContext", () => {
  let provider: OllamaProvider;

  beforeEach(() => {
    mockFetch.mockReset();
    provider = new OllamaProvider({
      provider: "ollama",
      model: "small-model",
      baseUrl: "http://localhost:11434",
      maxTokens: 2048,
      temperature: 0.7,
    });
  });

  it("uses detected context window (4096) to trim messages, not the 8192 default", async () => {
    // First fetch: /api/show detection → 4096 context window
    // Second fetch: /api/chat streaming response
    mockFetch
      .mockResolvedValueOnce({
        ok: true,
        json: async () => ({
          model_info: { "llama.context_length": 4096 },
        }),
      })
      .mockResolvedValueOnce({
        ok: true,
        body: createMockStream([
          { message: { content: "ok" }, done: false },
          {
            message: { content: "" },
            done: true,
            prompt_eval_count: 1,
            eval_count: 1,
          },
        ]),
      });

    // Build 50 messages of ~250 chars each ≈ 73 tokens each = ~3650 total tokens.
    // budget at 4096: floor(4096 * 0.75) = 3072 → only ~42 messages fit → trimmed
    // budget at 8192: floor(8192 * 0.75) = 6144 → all 50 fit → NOT trimmed
    const messages: LLMMessage[] = [];
    for (let i = 0; i < 50; i++) {
      messages.push({
        role: i % 2 === 0 ? "user" : "assistant",
        content: "x".repeat(250),
      });
    }

    const deltas: unknown[] = [];
    for await (const d of provider.chat(messages)) {
      deltas.push(d);
    }

    // Two fetch calls: detection first, then /api/chat
    expect(mockFetch).toHaveBeenCalledTimes(2);

    // Inspect the messages actually sent to Ollama
    const chatCall = mockFetch.mock.calls[1];
    const chatBody = JSON.parse(
      (chatCall[1] as RequestInit).body as string,
    ) as {
      messages: Array<{ role: string; content: string }>;
    };

    // With a 4096-token context window, only ~42 of the 50 messages fit in the
    // 0.75 budget. If the default 8192 were used all 50 would fit.
    expect(chatBody.messages.length).toBeLessThan(50);
  });
});

describe("served context window truth (#119)", () => {
  let provider: OllamaProvider;

  beforeEach(() => {
    mockFetch.mockReset();
    provider = new OllamaProvider({
      provider: "ollama",
      model: "small-model",
      baseUrl: "http://localhost:11434",
      maxTokens: 2048,
      temperature: 0.7,
    });
  });

  const runChat = async () => {
    const deltas: unknown[] = [];
    for await (const d of provider.chat([{ role: "user", content: "hi" }])) {
      deltas.push(d);
    }
    return deltas;
  };

  it("prefers the runtime num_ctx parameter over model_info context_length", async () => {
    mockFetch
      .mockResolvedValueOnce({
        ok: true,
        json: async () => ({
          model_info: { "llama.context_length": 8192 },
          parameters: 'stop "<|start_header_id|>"\nnum_ctx 2048',
          modelfile: "FROM llama3.1\nnum_ctx 32768",
        }),
      })
      .mockResolvedValueOnce({
        ok: true,
        body: createMockStream([
          { message: { content: "ok" }, done: false },
          {
            message: { content: "" },
            done: true,
            prompt_eval_count: 1,
            eval_count: 1,
          },
        ]),
      });
    await runChat();
    // parameters num_ctx (2048) wins over modelfile (32768) and model_info (8192)
    expect(provider.modelInfo().contextWindow).toBe(2048);
  });

  it("caps the effective window with the config contextWindow", async () => {
    const capped = new OllamaProvider({
      provider: "ollama",
      model: "small-model",
      baseUrl: "http://localhost:11434",
      maxTokens: 2048,
      temperature: 0.7,
      contextWindow: 4096,
    });
    mockFetch
      .mockResolvedValueOnce({
        ok: true,
        json: async () => ({
          model_info: { "llama.context_length": 65536 },
        }),
      })
      .mockResolvedValueOnce({
        ok: true,
        body: createMockStream([
          { message: { content: "ok" }, done: false },
          {
            message: { content: "" },
            done: true,
            prompt_eval_count: 1,
            eval_count: 1,
          },
        ]),
      });
    const deltas: unknown[] = [];
    for await (const d of capped.chat([{ role: "user", content: "hi" }])) {
      deltas.push(d);
    }
    expect(capped.modelInfo().contextWindow).toBe(4096);
  });

  it("caps oversized error bodies and redacts credentials in Ollama error responses", async () => {
    const encoder = new TextEncoder();
    let cancelled = false;
    const oversizedError = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(
          encoder.encode(
            "out of memory sk-ollama-secret-123456 " + "x".repeat(32768),
          ),
        );
      },
      cancel() {
        cancelled = true;
      },
    });

    mockFetch
      .mockResolvedValueOnce({ ok: false, status: 404 })
      .mockResolvedValueOnce(
        new Response(oversizedError, {
          status: 400,
          statusText: "Bad Request",
        }),
      );

    const deltas: Array<{ type: string; error?: string }> = [];
    for await (const d of provider.chat([{ role: "user", content: "hi" }])) {
      deltas.push(d as { type: string; error?: string });
    }

    expect(cancelled).toBe(true);
    const err = deltas.find((d) => d.type === "error");
    expect(err?.error).toContain("Ollama request failed:");
    expect(err?.error).not.toContain("sk-ollama-secret-123456");
    expect((err?.error ?? "").length).toBeLessThan(1200);
  });
});
