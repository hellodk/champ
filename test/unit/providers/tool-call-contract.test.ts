/**
 * TDD: provider adapters must agree on the tool-call StreamDelta contract.
 *
 * Covers single / multiple / interleaved calls, malformed arguments, retry
 * before commit, and repeated tool-call turns for Gemini, Ollama and fallback.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { LLMMessage, LLMProvider, StreamDelta } from "@/providers/types";

const geminiHarness = vi.hoisted(() => ({
  requests: [] as Array<{ req: Record<string, unknown> }>,
  chunks: [] as unknown[],
}));

vi.mock("@google/generative-ai", () => ({
  GoogleGenerativeAI: class {
    getGenerativeModel() {
      return {
        generateContentStream: async (req: Record<string, unknown>) => {
          geminiHarness.requests.push({ req });
          return {
            stream: (async function* () {
              for (const chunk of geminiHarness.chunks) yield chunk;
            })(),
          };
        },
      };
    }
  },
}));

import { GeminiProvider } from "@/providers/gemini";
import { OllamaProvider } from "@/providers/ollama";
import { FallbackProvider } from "@/providers/fallback-provider";

const TOOLS = [
  {
    name: "read_file",
    description: "read a file",
    parameters: {
      type: "object" as const,
      properties: { path: { type: "string", description: "path" } },
      required: ["path"],
    },
  },
  {
    name: "list_directory",
    description: "list a directory",
    parameters: {
      type: "object" as const,
      properties: { path: { type: "string", description: "path" } },
      required: [],
    },
  },
];

function geminiChunk(parts: unknown[]): unknown {
  return { candidates: [{ content: { parts } }] };
}

async function collect(
  iterable: AsyncIterable<StreamDelta>,
): Promise<StreamDelta[]> {
  const deltas: StreamDelta[] = [];
  for await (const delta of iterable) deltas.push(delta);
  return deltas;
}

type StartDelta = Extract<StreamDelta, { type: "tool_call_start" }>;
type EndDelta = Extract<StreamDelta, { type: "tool_call_end" }>;

function starts(deltas: StreamDelta[]): StartDelta[] {
  return deltas.filter((d): d is StartDelta => d.type === "tool_call_start");
}

function ends(deltas: StreamDelta[]): EndDelta[] {
  return deltas.filter((d): d is EndDelta => d.type === "tool_call_end");
}

function textOf(deltas: StreamDelta[]): string {
  return deltas
    .filter(
      (d): d is Extract<StreamDelta, { type: "text" }> => d.type === "text",
    )
    .map((d) => d.text)
    .join("");
}

function makeGemini(): GeminiProvider {
  return new GeminiProvider({
    provider: "gemini",
    model: "gemini-2.0-flash",
    apiKey: "test-key",
    maxTokens: 1024,
    temperature: 0,
  });
}

function ndjsonResponse(chunks: unknown[]): Response {
  const body = chunks.map((c) => `${JSON.stringify(c)}\n`).join("");
  return new Response(body, { status: 200 });
}

function makeOllama(): OllamaProvider {
  const provider = new OllamaProvider({
    provider: "ollama",
    model: "llama3.1",
    baseUrl: "http://ollama.test:11434",
    maxTokens: 1024,
    temperature: 0,
  });
  // Skip /api/show capability detection; this suite tests wire conversion.
  const inner = provider as unknown as Record<string, unknown>;
  inner["detectedContextWindow"] = 8192;
  inner["detectedToolSupport"] = true;
  inner["contextDetectionPromise"] = Promise.resolve();
  return provider;
}

function chatBody(
  fetchMock: ReturnType<typeof vi.fn>,
  call = 0,
): {
  messages: Array<{
    role: string;
    content?: string;
    tool_calls?: Array<{
      id?: string;
      function?: { name?: string; arguments?: unknown };
    }>;
    tool_name?: string;
  }>;
} {
  const init = fetchMock.mock.calls[call]?.[1] as RequestInit | undefined;
  if (!init) throw new Error(`no fetch call ${call}`);
  return JSON.parse(init.body as string) as ReturnType<typeof chatBody>;
}

function fakeProvider(
  name: string,
  run: (messages: LLMMessage[]) => AsyncIterable<StreamDelta>,
): LLMProvider {
  const seen: LLMMessage[][] = [];
  return {
    name,
    config: {
      provider: name,
      model: name,
      maxTokens: 10,
      temperature: 0,
    },
    chat: (messages: LLMMessage[]) => {
      seen.push(messages);
      return run(messages);
    },
    complete: () => (async function* () {})(),
    supportsToolUse: () => true,
    supportsStreaming: () => true,
    countTokens: (text: string) => text.length,
    modelInfo: () => ({
      id: name,
      name,
      provider: name,
      contextWindow: 4096,
      maxOutputTokens: 10,
      supportsToolUse: true,
      supportsImages: false,
      supportsStreaming: true,
    }),
    dispose: () => {},
    withModel: () => fakeProvider(name, run),
    // exposed for assertions
    ...({ seen } as unknown as Record<string, unknown>),
  } as LLMProvider;
}

async function* deltasOf(...deltas: StreamDelta[]): AsyncIterable<StreamDelta> {
  for (const delta of deltas) yield delta;
}

describe("Gemini native tool-call contract", () => {
  beforeEach(() => {
    geminiHarness.requests.length = 0;
    geminiHarness.chunks.length = 0;
  });

  it("emits a distinct id and the real function name for a single call", async () => {
    geminiHarness.chunks = [
      geminiChunk([
        { functionCall: { name: "read_file", args: { path: "a.ts" } } },
      ]),
    ];
    const deltas = await collect(
      makeGemini().chat([{ role: "user", content: "read a.ts" }], {
        tools: TOOLS,
      }),
    );
    const call = starts(deltas);
    expect(call).toHaveLength(1);
    expect(call[0]!.toolCall.name).toBe("read_file");
    expect(call[0]!.toolCall.id).not.toBe("read_file");
    expect(call[0]!.toolCall.arguments).toEqual({ path: "a.ts" });
    expect(ends(deltas).map((d) => d.toolCallId)).toEqual([
      call[0]!.toolCall.id,
    ]);
  });

  it("emits separate start/end pairs for multiple calls", async () => {
    geminiHarness.chunks = [
      geminiChunk([
        { functionCall: { name: "read_file", args: { path: "a.ts" } } },
        { functionCall: { name: "list_directory", args: { path: "." } } },
      ]),
    ];
    const deltas = await collect(
      makeGemini().chat([{ role: "user", content: "both" }], {
        tools: TOOLS,
      }),
    );
    expect(starts(deltas).map((d) => d.toolCall.name)).toEqual([
      "read_file",
      "list_directory",
    ]);
    const ids = starts(deltas).map((d) => d.toolCall.id);
    expect(new Set(ids).size).toBe(2);
    expect(ends(deltas).map((d) => d.toolCallId)).toEqual(ids);
  });

  it("keeps text and interleaved tool calls in stream order", async () => {
    geminiHarness.chunks = [
      geminiChunk([
        { text: "before " },
        { functionCall: { name: "read_file", args: { path: "a.ts" } } },
        { text: " middle " },
      ]),
      geminiChunk([
        { functionCall: { name: "list_directory", args: {} } },
        { text: " after" },
      ]),
    ];
    const deltas = await collect(
      makeGemini().chat([{ role: "user", content: "both" }], {
        tools: TOOLS,
      }),
    );
    expect(textOf(deltas)).toBe("before  middle  after");
    expect(starts(deltas).map((d) => d.toolCall.name)).toEqual([
      "read_file",
      "list_directory",
    ]);
    const types = deltas.map((d) => d.type).filter((t) => t !== "done");
    expect(types.indexOf("tool_call_start")).toBeLessThan(
      types.lastIndexOf("text"),
    );
  });

  it("normalises malformed arguments without emitting an error delta", async () => {
    geminiHarness.chunks = [
      geminiChunk([{ functionCall: { name: "read_file", args: "{not-json" } }]),
    ];
    const deltas = await collect(
      makeGemini().chat([{ role: "user", content: "read" }], {
        tools: TOOLS,
      }),
    );
    expect(deltas.some((d) => d.type === "error")).toBe(false);
    expect(starts(deltas)[0]!.toolCall.arguments).toEqual({});
  });

  it("uses function names (not call ids) for tool responses on repeated turns", async () => {
    geminiHarness.chunks = [geminiChunk([{ text: "ok" }])];
    const messages: LLMMessage[] = [
      { role: "user", content: "read and list" },
      {
        role: "assistant",
        content: "",
        toolCalls: [
          { id: "call_1", name: "read_file", arguments: { path: "a.ts" } },
          { id: "call_2", name: "list_directory", arguments: { path: "." } },
        ],
      },
      { role: "tool", content: "a.ts contents", toolCallId: "call_1" },
      { role: "tool", content: "file list", toolCallId: "call_2" },
      { role: "user", content: "summarise" },
    ];
    await collect(makeGemini().chat(messages, { tools: TOOLS }));
    const request = geminiHarness.requests[0]!.req as {
      contents: Array<{
        role: string;
        parts: Array<Record<string, { name?: string }>>;
      }>;
    };
    const functionCalls = request.contents
      .flatMap((c) => c.parts)
      .flatMap((p) => (p.functionCall ? [p.functionCall] : []));
    expect(functionCalls.map((c) => c.name)).toEqual([
      "read_file",
      "list_directory",
    ]);
    const responses = request.contents
      .flatMap((c) => c.parts)
      .flatMap((p) => (p.functionResponse ? [p.functionResponse] : []));
    expect(responses.map((r) => r.name)).toEqual([
      "read_file",
      "list_directory",
    ]);
    expect(responses.map((r) => r.name)).not.toContain("call_1");
    expect(responses.map((r) => r.name)).not.toContain("call_2");
  });
});

describe("Ollama native tool-call contract", () => {
  beforeEach(() => {
    vi.unstubAllGlobals();
  });

  it("emits one start/end pair per call and keeps interleaved text", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      ndjsonResponse([
        { message: { content: "before" } },
        {
          message: {
            tool_calls: [
              { function: { name: "read_file", arguments: { path: "a.ts" } } },
            ],
          },
        },
        { message: { content: "after" } },
        {
          message: {
            tool_calls: [
              {
                function: { name: "list_directory", arguments: { path: "." } },
              },
            ],
          },
        },
        { done: true },
      ]),
    );
    vi.stubGlobal("fetch", fetchMock);
    const deltas = await collect(
      makeOllama().chat([{ role: "user", content: "both" }], {
        tools: TOOLS,
      }),
    );
    expect(textOf(deltas)).toBe("beforeafter");
    expect(starts(deltas).map((d) => d.toolCall.name)).toEqual([
      "read_file",
      "list_directory",
    ]);
    const ids = starts(deltas).map((d) => d.toolCall.id);
    expect(new Set(ids).size).toBe(2);
    expect(ends(deltas).map((d) => d.toolCallId)).toEqual(ids);
  });

  it("normalises malformed tool arguments", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      ndjsonResponse([
        {
          message: {
            tool_calls: [
              { function: { name: "read_file", arguments: "not-json" } },
            ],
          },
        },
        { done: true },
      ]),
    );
    vi.stubGlobal("fetch", fetchMock);
    const deltas = await collect(
      makeOllama().chat([{ role: "user", content: "read" }], {
        tools: TOOLS,
      }),
    );
    expect(deltas.some((d) => d.type === "error")).toBe(false);
    expect(starts(deltas)[0]!.toolCall.arguments).toEqual({});
  });

  it("preserves assistant tool calls and tool names across repeated turns", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(
        ndjsonResponse([{ message: { content: "ok" }, done: true }]),
      );
    vi.stubGlobal("fetch", fetchMock);
    const provider = makeOllama();
    const messages: LLMMessage[] = [
      { role: "user", content: "read and list" },
      {
        role: "assistant",
        content: "",
        toolCalls: [
          { id: "call_1", name: "read_file", arguments: { path: "a.ts" } },
          { id: "call_2", name: "list_directory", arguments: { path: "." } },
        ],
      },
      { role: "tool", content: "a.ts contents", toolCallId: "call_1" },
      { role: "tool", content: "file list", toolCallId: "call_2" },
      { role: "user", content: "summarise" },
    ];
    await collect(provider.chat(messages, { tools: TOOLS }));

    const first = chatBody(fetchMock, 0).messages;
    const assistant = first.find((m) => m.role === "assistant");
    expect(assistant?.tool_calls?.map((c) => c.function?.name)).toEqual([
      "read_file",
      "list_directory",
    ]);
    expect(assistant?.tool_calls?.map((c) => c.id)).toEqual([
      "call_1",
      "call_2",
    ]);

    const toolMessages = first.filter((m) => m.role === "tool");
    expect(toolMessages.map((m) => m.tool_name)).toEqual([
      "read_file",
      "list_directory",
    ]);
    expect(toolMessages.map((m) => m.content)).toEqual([
      "a.ts contents",
      "file list",
    ]);

    // Second turn must not lose the previous tool-call history either.
    const nextMessages: LLMMessage[] = [
      ...messages,
      { role: "assistant", content: "summary" },
      { role: "user", content: "again" },
    ];
    await collect(provider.chat(nextMessages, { tools: TOOLS }));
    const second = chatBody(fetchMock, 1).messages;
    expect(second.filter((m) => m.role === "tool")).toHaveLength(2);
    expect(second.find((m) => m.role === "assistant")?.tool_calls).toHaveLength(
      2,
    );
  });
});

describe("FallbackProvider commit boundary", () => {
  it("retries and switches providers before any non-trivial delta", async () => {
    const firstCalls: string[] = [];
    const first = fakeProvider("first", () => {
      firstCalls.push("call");
      return deltasOf({ type: "text", text: "" });
    });
    // Throw on the first attempt only; the retry yields an empty stream.
    let attempts = 0;
    const retrying = fakeProvider("retrying", () => {
      attempts++;
      if (attempts === 1) {
        return (async function* () {
          throw new Error("transient");
        })();
      }
      return deltasOf();
    });
    const second = fakeProvider("second", () =>
      deltasOf({ type: "text", text: "second answer" }),
    );
    const fallback = new FallbackProvider([first, retrying, second], 2);
    const deltas = await collect(
      fallback.chat([{ role: "user", content: "hi" }]),
    );
    expect(textOf(deltas)).toBe("second answer");
    expect(attempts).toBe(2);
    expect(textOf(deltas)).not.toContain("first");
  });

  it("does not emit buffered trivial deltas when switching providers", async () => {
    const first = fakeProvider("first", () =>
      deltasOf(
        { type: "reasoning", text: "" },
        { type: "error", error: "first failed" },
      ),
    );
    const second = fakeProvider("second", () =>
      deltasOf({ type: "text", text: "recovered" }),
    );
    const deltas = await collect(
      new FallbackProvider([first, second]).chat([
        { role: "user", content: "hi" },
      ]),
    );
    expect(textOf(deltas)).toBe("recovered");
    expect(deltas.some((d) => d.type === "error")).toBe(false);
  });

  it("sticks with the active provider after text is committed", async () => {
    const second = fakeProvider("second", () =>
      deltasOf({ type: "text", text: "concatenated" }),
    );
    const seen = (second as unknown as { seen: unknown[] }).seen;
    const first = fakeProvider("first", () =>
      deltasOf(
        { type: "text", text: "partial " },
        { type: "error", error: "mid-stream failure" },
      ),
    );
    const fallback = new FallbackProvider([first, second]);
    const deltas = await collect(
      fallback.chat([{ role: "user", content: "hi" }]),
    );
    expect(textOf(deltas)).toBe("partial ");
    expect(seen).toHaveLength(0);
    expect(deltas.filter((d) => d.type === "error")).toHaveLength(1);
  });

  it("commits on reasoning and tool-call deltas too", async () => {
    for (const committed of [
      { type: "reasoning", text: "thinking" } as StreamDelta,
      {
        type: "tool_call_delta",
        toolCallId: "call_1",
        argumentsDelta: '{"path":',
      } as StreamDelta,
    ]) {
      const second = fakeProvider("second", () =>
        deltasOf({ type: "text", text: "should not appear" }),
      );
      const seen = (second as unknown as { seen: unknown[] }).seen;
      const first = fakeProvider("first", () =>
        deltasOf(committed, { type: "error", error: "failed after commit" }),
      );
      const deltas = await collect(
        new FallbackProvider([first, second]).chat([
          { role: "user", content: "hi" },
        ]),
      );
      expect(deltas).toContain(committed);
      expect(textOf(deltas)).toBe("");
      expect(seen).toHaveLength(0);
    }
  });

  it("keeps provider state isolated across repeated turns", async () => {
    const messagesA: LLMMessage[] = [{ role: "user", content: "turn A" }];
    const messagesB: LLMMessage[] = [{ role: "user", content: "turn B" }];
    const provider = fakeProvider("only", (messages) => {
      const text = messages[0]?.content as string;
      return deltasOf({ type: "text", text });
    });
    const seen = (provider as unknown as { seen: LLMMessage[][] }).seen;
    const fallback = new FallbackProvider([provider]);
    expect(textOf(await collect(fallback.chat(messagesA)))).toBe("turn A");
    expect(textOf(await collect(fallback.chat(messagesB)))).toBe("turn B");
    expect(seen).toEqual([messagesA, messagesB]);
  });
});
