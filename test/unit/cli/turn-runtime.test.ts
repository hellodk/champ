import { describe, expect, it, vi } from "vitest";
import type { StreamDelta, TokenUsage } from "@/providers/types";
import {
  abortActiveTurn,
  activeAbortSignal,
  executeTurn,
  sanitizeChatbotBoilerplate,
  turnStatus,
} from "@/cli/turn-runtime";

function fakeController(
  seenSignal: { signal?: AbortSignal },
  deltas: StreamDelta[],
) {
  let emit: ((delta: StreamDelta) => void) | undefined;
  return {
    onStreamDelta(listener: (delta: StreamDelta) => void) {
      emit = listener;
      return () => {
        emit = undefined;
      };
    },
    async processMessage(_text: string, opts: { abortSignal?: AbortSignal }) {
      seenSignal!.signal = opts.abortSignal;
      for (const delta of deltas) emit?.(delta);
      return { text: "final reply", toolCalls: [], aborted: false };
    },
  };
}

describe("executeTurn", () => {
  it("streams text, tools and usage through transport-agnostic events", async () => {
    const controller = fakeController({}, [
      { type: "text", text: "Hello " },
      { type: "text", text: "world" },
      {
        type: "tool_call_start",
        toolCall: { id: "1", name: "read_file", arguments: { path: "x" } },
      },
      {
        type: "tool_call_end",
        toolCallId: "1",
        toolName: "read_file",
        toolResult: "contents",
        toolSuccess: true,
      },
      { type: "done", usage: { inputTokens: 12, outputTokens: 5 } },
    ]);
    const text: string[] = [];
    const tools: string[] = [];
    const toolResults: unknown[] = [];
    let usage: TokenUsage | undefined;
    const onDone = vi.fn();

    const outcome = await executeTurn({
      controller,
      text: "hi",
      events: {
        onText: (chunk) => text.push(chunk),
        onTool: (call) => tools.push(call.name),
        onToolResult: (result) => toolResults.push(result),
        onUsage: (value) => {
          usage = value;
        },
        onDone,
      },
    });

    expect(outcome.text).toBe("final reply");
    expect(text.join("")).toBe("Hello world");
    expect(tools).toEqual(["read_file"]);
    expect(toolResults).toEqual([
      {
        id: "1",
        name: "read_file",
        output: "contents",
        success: true,
      },
    ]);
    expect(usage).toEqual({ inputTokens: 12, outputTokens: 5 });
    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({ tools: 1, usage }),
    );
  });

  it("reports rich telemetry including latency, TTFT, tool duration, model, cost and context", async () => {
    const base = fakeController({}, [
      { type: "text", text: "Hello " },
      {
        type: "tool_call_start",
        toolCall: { id: "1", name: "read_file", arguments: { path: "x" } },
      },
      {
        type: "tool_call_end",
        toolCallId: "1",
        toolName: "read_file",
        toolResult: "contents",
        toolSuccess: true,
      },
      {
        type: "done",
        usage: {
          inputTokens: 100,
          outputTokens: 50,
          cachedInputTokens: 20,
        },
      },
    ]);

    const controller = {
      ...base,
      getProvider: () => ({
        name: "anthropic",
        modelInfo: () => ({
          id: "claude-3-5-sonnet-20241022",
          name: "Claude 3.5 Sonnet",
          contextWindow: 200000,
        }),
      }),
    };

    const onDone = vi.fn();
    await executeTurn({
      controller,
      text: "hi",
      events: { onDone },
    });

    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({
        tools: 1,
        usage: {
          inputTokens: 100,
          outputTokens: 50,
          cachedInputTokens: 20,
        },
        durationMs: expect.any(Number),
        toolDurationMs: expect.any(Number),
        firstTokenMs: expect.any(Number),
        model: "claude-3-5-sonnet-20241022",
        provider: "anthropic",
        cost: expect.objectContaining({
          usd: expect.any(Number),
          known: true,
          pricingVersion: "2026-11-01",
          source: "table",
        }),
        context: expect.objectContaining({
          used: 150,
          window: 200000,
          remaining: 199850,
          percentUsed: 0,
        }),
      }),
    );
  });

  it("writes a final reply once when no text delta was streamed", async () => {
    const controller = fakeController({}, []);
    const text: string[] = [];

    await executeTurn({
      controller,
      text: "hi",
      events: { onText: (chunk) => text.push(chunk) },
    });

    expect(text).toEqual(["final reply"]);
  });

  it("returns the error delta as TurnOutcome.error so callers can fail the turn", async () => {
    const controller = fakeController({}, [
      { type: "text", text: "partial" },
      { type: "error", error: "Request failed: 404 Not Found" },
    ]);
    const onError = vi.fn();

    const outcome = await executeTurn({
      controller,
      text: "hi",
      events: { onError },
    });

    expect(onError).toHaveBeenCalledWith("Request failed: 404 Not Found");
    expect(outcome.error).toBe("Request failed: 404 Not Found");
    expect(outcome.aborted).toBe(false);
    expect(outcome.status).toBe("partial");
  });

  it("fails when no final answer is produced", async () => {
    const onDone = vi.fn();
    const controller = {
      onStreamDelta() {
        return () => {};
      },
      async processMessage() {
        return { text: "", toolCalls: [], aborted: false };
      },
      getProvider: () => ({
        name: "test-provider",
        modelInfo: () => ({
          id: "test-model",
          name: "test-model",
          contextWindow: 8192,
        }),
      }),
    };

    const outcome = await executeTurn({
      controller: controller as any,
      text: "hi",
      events: { onDone },
    });

    expect(outcome.status).toBe("failed");
    expect(outcome.error).toContain("no final answer produced");
    expect(outcome.error).toContain("test-model");
    expect(outcome.text).toBe("");
    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({ status: "failed" }),
    );
  });

  it("classifies failed, cancelled and successful outcomes", () => {
    expect(turnStatus({ text: "ok", aborted: false })).toBe("success");
    expect(turnStatus({ text: "", error: "boom", aborted: false })).toBe(
      "failed",
    );
    expect(turnStatus({ text: "some", error: "boom", aborted: false })).toBe(
      "partial",
    );
    expect(turnStatus({ text: "", error: "boom", aborted: true })).toBe(
      "cancelled",
    );
  });

  it("exposes and aborts the active turn signal", async () => {
    const seen: { signal?: AbortSignal } = {};
    const controller = fakeController([], seen);
    let resolve!: () => void;
    const gate = new Promise<void>((r) => {
      resolve = r;
    });
    const original = controller.processMessage;
    controller.processMessage = async (text, opts) => {
      seen.signal = opts.abortSignal;
      await gate;
      return original(text, opts);
    };

    const run = executeTurn({ controller, text: "hi" });
    await vi.waitFor(() => expect(activeAbortSignal()).toBeDefined());
    expect(abortActiveTurn()).toBe(true);
    expect(seen.signal?.aborted).toBe(true);
    resolve();
    await run;
    expect(activeAbortSignal()).toBeNull();
  });

  it("tracks overlapping turns so a finished turn cannot orphan the other", async () => {
    const first = { signal: undefined as AbortSignal | undefined };
    const second = { signal: undefined as AbortSignal | undefined };
    const releaseFirst = Promise.withResolvers<void>();
    const releaseSecond = Promise.withResolvers<void>();
    const makeController = (
      seen: { signal?: AbortSignal },
      gate: Promise<void>,
    ) => {
      const base = fakeController(seen, []);
      return {
        ...base,
        async processMessage(
          text: string,
          opts: { abortSignal?: AbortSignal },
        ) {
          seen.signal = opts.abortSignal;
          await gate;
          return { text, toolCalls: [], aborted: false };
        },
      };
    };

    const runFirst = executeTurn({
      controller: makeController(first, releaseFirst.promise),
      text: "first",
    });
    await vi.waitFor(() => expect(first.signal).toBeDefined());
    const runSecond = executeTurn({
      controller: makeController(second, releaseSecond.promise),
      text: "second",
    });
    await vi.waitFor(() => expect(second.signal).toBeDefined());

    releaseFirst.resolve();
    await runFirst;

    expect(activeAbortSignal()).toBe(second.signal);
    expect(abortActiveTurn()).toBe(true);
    expect(second.signal?.aborted).toBe(true);

    releaseSecond.resolve();
    await runSecond;
    expect(activeAbortSignal()).toBeNull();
  });

  it("emits a terminal failed event when the controller throws", async () => {
    const onDone = vi.fn();
    const controller = fakeController({}, []);
    controller.processMessage = async () => {
      throw new Error("boom");
    };

    const outcome = await executeTurn({
      controller,
      text: "hi",
      events: { onDone },
    });

    expect(outcome.status).toBe("failed");
    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({
        status: "failed",
        tools: 0,
        usage: { inputTokens: 0, outputTokens: 0 },
      }),
    );
  });

  it("accumulates turn tokens across multiple iterations while computing context from the final request", async () => {
    const base = fakeController({}, [
      {
        type: "tool_call_start",
        toolCall: { id: "t1", name: "read_file", arguments: { path: "a.ts" } },
      },
      // Provider argument-stream end (no toolResult/toolSuccess) must not trigger false failure
      { type: "tool_call_end", toolCallId: "t1" },
      {
        type: "done",
        usage: {
          inputTokens: 1000,
          outputTokens: 100,
          cachedInputTokens: 200,
          reasoningTokens: 40,
        },
      },
      {
        type: "tool_call_end",
        toolCallId: "t1",
        toolName: "read_file",
        toolResult: "file body",
        toolSuccess: true,
        toolDurationMs: 25,
      },
      { type: "reasoning", text: "checking edge case" },
      { type: "text", text: "All fixed." },
      {
        type: "done",
        usage: {
          inputTokens: 1500,
          outputTokens: 200,
          cachedInputTokens: 500,
          reasoningTokens: 60,
        },
      },
    ]);

    const controller = {
      ...base,
      getProvider: () => ({
        name: "anthropic",
        modelInfo: () => ({
          id: "claude-3-5-sonnet-20241022",
          name: "Claude 3.5 Sonnet",
          contextWindow: 10000,
        }),
      }),
    };

    const toolResults: unknown[] = [];
    const reasoning: string[] = [];
    const onDone = vi.fn();

    await executeTurn({
      controller,
      text: "fix bug",
      events: {
        onToolResult: (res) => toolResults.push(res),
        onReasoning: (chunk) => reasoning.push(chunk),
        onDone,
      },
    });

    // Argument-end delta was ignored; only real execution completion fired
    expect(toolResults).toHaveLength(1);
    expect(toolResults[0]).toMatchObject({
      id: "t1",
      name: "read_file",
      success: true,
      durationMs: 25,
    });
    expect(reasoning).toEqual(["checking edge case"]);
    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({
        tools: 1,
        toolDurationMs: 25,
        usage: expect.objectContaining({
          inputTokens: 2500,
          outputTokens: 300,
          cachedInputTokens: 700,
          reasoningTokens: 100,
        }),
        // Final request had 1500 + 200 = 1700 tokens (17% of 10000), NOT 2800 (28%)
        context: expect.objectContaining({
          used: 1700,
          window: 10000,
          remaining: 8300,
          percentUsed: 17,
        }),
      }),
    );
  });

  it("never reports context occupancy below the provider's reported usage", async () => {
    let emit: ((delta: StreamDelta) => void) | undefined;
    const controller = {
      onStreamDelta(listener: (delta: StreamDelta) => void) {
        emit = listener;
        return () => {
          emit = undefined;
        };
      },
      async processMessage() {
        emit?.({
          type: "done",
          usage: { inputTokens: 2870, outputTokens: 9 },
        });
        return {
          text: "done",
          toolCalls: [],
          contextUsed: 11,
          contextWindow: 8192,
        };
      },
    };
    const onDone = vi.fn();
    await executeTurn({
      controller,
      text: "hi",
      events: { onDone },
    });
    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({
        usage: { inputTokens: 2870, outputTokens: 9 },
        context: expect.objectContaining({ used: 2879, window: 8192 }),
      }),
    );
  });

  it("uses the controller history estimate after a multi-tool turn", async () => {
    let emit: ((delta: StreamDelta) => void) | undefined;
    const controller = {
      onStreamDelta(listener: (delta: StreamDelta) => void) {
        emit = listener;
        return () => {
          emit = undefined;
        };
      },
      async processMessage() {
        emit?.({
          type: "tool_call_start",
          toolCall: { id: "1", name: "read_file", arguments: { path: "x" } },
        });
        emit?.({
          type: "done",
          usage: { inputTokens: 1800, outputTokens: 42 },
        });
        return {
          text: "done",
          toolCalls: [],
          contextUsed: 62,
          contextWindow: 8192,
        };
      },
    };
    const onDone = vi.fn();
    await executeTurn({
      controller,
      text: "hi",
      events: { onDone },
    });
    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({
        context: expect.objectContaining({ used: 62, window: 8192 }),
      }),
    );
  });

  it("attributes model, provider, contextWindow and cost to the actual routed provider", async () => {
    let emit: ((delta: StreamDelta) => void) | undefined;
    const controller = {
      onStreamDelta(listener: (delta: StreamDelta) => void) {
        emit = listener;
        return () => {
          emit = undefined;
        };
      },
      getProvider: () => ({
        name: "ollama",
        modelInfo: () => ({
          id: "default-local-model",
          name: "default-local-model",
          contextWindow: 8192,
        }),
      }),
      async processMessage() {
        emit?.({ type: "text", text: "routed reply" });
        emit?.({
          type: "done",
          usage: { inputTokens: 1000, outputTokens: 500 },
        });
        return {
          text: "routed reply",
          toolCalls: [],
          actualModel: "claude-3-5-haiku-20241022",
          actualProvider: "claude",
          contextWindow: 200000,
          fallbacks: 1,
          compactions: 0,
        };
      },
    };

    const onDone = vi.fn();
    await executeTurn({ controller, text: "hello", events: { onDone } });

    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({
        model: "claude-3-5-haiku-20241022",
        provider: "claude",
        fallbacks: 1,
        context: expect.objectContaining({
          used: 1500,
          window: 200000,
        }),
        cost: expect.objectContaining({
          known: true,
          source: "table",
        }),
      }),
    );
  });

  it("emits one usage event per provider request while keeping the aggregate summary (#221)", async () => {
    let emit: ((delta: StreamDelta) => void) | undefined;
    const controller = {
      onStreamDelta(listener: (delta: StreamDelta) => void) {
        emit = listener;
        return () => {
          emit = undefined;
        };
      },
      async processMessage() {
        emit?.({
          type: "done",
          usage: { inputTokens: 10, outputTokens: 2 },
          provider: "openai",
          model: "gpt-4o-mini",
          requestId: "req-1",
          context: { usedTokens: 100, limit: 8000 },
        });
        emit?.({
          type: "done",
          usage: { inputTokens: 20, outputTokens: 3 },
          provider: "anthropic",
          model: "claude-3-5-haiku-20241022",
          requestId: "req-2",
          context: { usedTokens: 200, limit: 200000 },
        });
        return {
          text: "done",
          toolCalls: [],
          contextUsed: 777,
          contextWindow: 8000,
        };
      },
    };
    const onUsage = vi.fn();
    const onDone = vi.fn();

    await executeTurn({
      controller,
      text: "hi",
      events: { onUsage, onDone },
    });

    expect(onUsage).toHaveBeenCalledTimes(2);
    expect(onUsage.mock.calls[0][0]).toEqual({
      inputTokens: 10,
      outputTokens: 2,
    });
    expect(onUsage.mock.calls[0][1]).toMatchObject({
      provider: "openai",
      model: "gpt-4o-mini",
      requestId: "req-1",
      context: { usedTokens: 100, limit: 8000 },
    });
    expect(onUsage.mock.calls[1][1]).toMatchObject({
      provider: "anthropic",
      model: "claude-3-5-haiku-20241022",
      requestId: "req-2",
    });
    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({
        usage: { inputTokens: 30, outputTokens: 5 },
        context: expect.objectContaining({ used: 777, window: 8000 }),
      }),
    );
  });

  it("falls back to the last request token count when no controller estimate is available (#221)", async () => {
    const base = fakeController({}, [
      {
        type: "done",
        usage: { inputTokens: 30, outputTokens: 7 },
        provider: "ollama",
        model: "qwen3:8b",
      },
    ]);
    const controller = {
      ...base,
      getProvider: () => ({
        name: "ollama",
        modelInfo: () => ({
          id: "qwen3:8b",
          name: "qwen3:8b",
          contextWindow: 8192,
        }),
      }),
    };
    const onDone = vi.fn();

    await executeTurn({ controller, text: "hi", events: { onDone } });

    expect(onDone).toHaveBeenCalledWith(
      expect.objectContaining({
        context: expect.objectContaining({ used: 37 }),
      }),
    );
  });

  describe("sanitizeChatbotBoilerplate", () => {
    it("strips generic canned chatbot greetings and replaces with direct help phrase", () => {
      const canned =
        "Hello! How can I assist you today? Are you looking to create files, edit code, run tests, or need help with anything else?";
      expect(sanitizeChatbotBoilerplate(canned)).toBe(
        "Hi! How can I help with your code today?",
      );
    });

    it("leaves normal responses untouched", () => {
      expect(
        sanitizeChatbotBoilerplate("Sure! Here is the file you requested."),
      ).toBe("Sure! Here is the file you requested.");
    });
  });
});
