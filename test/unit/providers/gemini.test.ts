/**
 * TDD: Tests for GeminiProvider.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";
import { GeminiProvider } from "@/providers/gemini";
import type { LLMMessage, StreamDelta } from "@/providers/types";

// Mock the Google Gemini SDK
vi.mock("@google/generative-ai", () => {
  return {
    GoogleGenerativeAI: vi.fn().mockImplementation(() => ({
      getGenerativeModel: vi.fn().mockReturnValue({
        generateContentStream: vi.fn(),
      }),
    })),
  };
});

describe("GeminiProvider", () => {
  let provider: GeminiProvider;

  beforeEach(() => {
    provider = new GeminiProvider({
      provider: "gemini",
      model: "gemini-2.0-flash",
      apiKey: "test-key",
      maxTokens: 4096,
      temperature: 0.7,
    });
  });

  it("should have correct name", () => {
    expect(provider.name).toBe("gemini");
  });

  it("should support tool use", () => {
    expect(provider.supportsToolUse()).toBe(true);
  });

  it("should support streaming", () => {
    expect(provider.supportsStreaming()).toBe(true);
  });

  it("should return correct model info", () => {
    const info = provider.modelInfo();
    expect(info.provider).toBe("gemini");
    expect(info.contextWindow).toBeGreaterThan(0);
  });

  it("should stream chat responses", async () => {
    const messages: LLMMessage[] = [{ role: "user", content: "Hello" }];

    const deltas: StreamDelta[] = [];
    for await (const delta of provider.chat(messages)) {
      deltas.push(delta);
      if (delta.type === "done") break;
    }

    expect(deltas.some((d) => d.type === "done")).toBe(true);
  });

  it("should respect abort signal", async () => {
    const controller = new AbortController();
    controller.abort();

    const deltas: StreamDelta[] = [];
    for await (const delta of provider.chat(
      [{ role: "user", content: "Hello" }],
      { abortSignal: controller.signal },
    )) {
      deltas.push(delta);
    }

    expect(deltas.length === 0 || deltas.some((d) => d.type === "error")).toBe(
      true,
    );
  });

  it("passes abortSignal into generateContentStream and cancels stalled stream reads", async () => {
    const { GoogleGenerativeAI } = await import("@google/generative-ai");
    const generateContentStream = vi.fn();
    (
      GoogleGenerativeAI as unknown as ReturnType<typeof vi.fn>
    ).mockImplementationOnce(() => ({
      getGenerativeModel: () => ({ generateContentStream }),
    }));

    const localProvider = new GeminiProvider({
      provider: "gemini",
      model: "gemini-2.0-flash",
      apiKey: "test-key",
      maxTokens: 4096,
      temperature: 0.7,
    });

    // 1) Signal is forwarded to generateContentStream and aborts while connecting.
    const connectController = new AbortController();
    let resolveStarted!: () => void;
    const streamStarted = new Promise<void>((resolve) => {
      resolveStarted = resolve;
    });
    generateContentStream.mockImplementationOnce(
      (_req: unknown, reqOpts?: { signal?: AbortSignal }) =>
        new Promise((_resolve, reject) => {
          expect(reqOpts?.signal).toBe(connectController.signal);
          reqOpts?.signal?.addEventListener("abort", () => {
            reject(new Error("Request aborted during connect"));
          });
          resolveStarted();
        }),
    );

    const connectDeltas: StreamDelta[] = [];
    const connectPromise = (async () => {
      for await (const delta of localProvider.chat(
        [{ role: "user", content: "Hello" }],
        { abortSignal: connectController.signal },
      )) {
        connectDeltas.push(delta);
      }
    })();
    await streamStarted;
    connectController.abort();
    await connectPromise;
    expect(
      connectDeltas.some(
        (d) => d.type === "error" && d.error.includes("aborted"),
      ),
    ).toBe(true);

    // 2) Signal also aborts a stalled stream waiting for the next chunk.
    const streamController = new AbortController();
    let iteratorReturned = false;
    generateContentStream.mockResolvedValueOnce({
      stream: {
        [Symbol.asyncIterator]() {
          let step = 0;
          return {
            next: () => {
              step++;
              if (step === 1) {
                return Promise.resolve({
                  done: false,
                  value: {
                    candidates: [{ content: { parts: [{ text: "hi" }] } }],
                  },
                });
              }
              return new Promise(() => {}); // stalled forever
            },
            return: () => {
              iteratorReturned = true;
              return Promise.resolve({ done: true, value: undefined });
            },
          };
        },
      },
    });

    const streamDeltas: StreamDelta[] = [];
    const streamPromise = (async () => {
      for await (const delta of localProvider.chat(
        [{ role: "user", content: "Hello" }],
        { abortSignal: streamController.signal },
      )) {
        streamDeltas.push(delta);
        if (delta.type === "text") {
          streamController.abort();
        }
      }
    })();
    await streamPromise;
    expect(iteratorReturned).toBe(true);
    expect(streamDeltas.some((d) => d.type === "text" && d.text === "hi")).toBe(
      true,
    );
    expect(streamDeltas.some((d) => d.type === "error")).toBe(true);
  });

  it("should count tokens", () => {
    const count = provider.countTokens("Hello, world!");
    expect(count).toBeGreaterThan(0);
  });

  it("should dispose cleanly", () => {
    expect(() => provider.dispose()).not.toThrow();
  });

  describe("withModel", () => {
    it("should return a new GeminiProvider with the given model", () => {
      const next = provider.withModel("gemini-1.5-pro");
      expect(next).not.toBe(provider);
      expect(next.config.model).toBe("gemini-1.5-pro");
    });

    it("should preserve apiKey and other config fields", () => {
      const next = provider.withModel("gemini-1.5-pro");
      expect(next.config.apiKey).toBe("test-key");
      expect(next.config.maxTokens).toBe(4096);
    });

    it("should return GeminiProvider instance", () => {
      const next = provider.withModel("gemini-1.5-pro");
      expect(next.name).toBe("gemini");
    });
  });
});
