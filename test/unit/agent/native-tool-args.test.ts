/**
 * Regression: native tool arguments streamed as indexed JSON deltas must be
 * accumulated per call ID and parsed only at tool_call_end.
 */
import { describe, it, expect, vi } from "vitest";
import { AgentController } from "@/agent/agent-controller";
import type { LLMProvider, StreamDelta } from "@/providers/types";
import type { ToolRegistry } from "@/tools/registry";

function providerWith(responses: StreamDelta[][]): LLMProvider {
  let i = 0;
  return {
    name: "mock",
    config: {
      provider: "mock",
      model: "test",
      maxTokens: 1024,
      temperature: 0,
    },
    chat: vi.fn().mockImplementation(async function* () {
      const deltas = responses[Math.min(i++, responses.length - 1)];
      for (const d of deltas) yield d;
    }),
    complete: vi.fn(),
    supportsToolUse: () => true,
    supportsStreaming: () => true,
    countTokens: () => 10,
    modelInfo: () => ({
      id: "test",
      name: "Test",
      provider: "mock",
      contextWindow: 4096,
      maxOutputTokens: 1024,
      supportsToolUse: true,
      supportsImages: false,
      supportsStreaming: true,
    }),
    dispose: vi.fn(),
  } as unknown as LLMProvider;
}

function registry(): ToolRegistry {
  return {
    getAll: vi.fn().mockReturnValue([]),
    getDefinitions: vi.fn().mockReturnValue([]),
    get: vi.fn(),
    register: vi.fn(),
    unregister: vi.fn(),
    execute: vi.fn().mockResolvedValue({ success: true, output: "ok" }),
  } as unknown as ToolRegistry;
}

const finalTurn: StreamDelta[] = [
  { type: "text", text: "Done." },
  { type: "done", usage: { inputTokens: 1, outputTokens: 1 } },
];

describe("AgentController native tool-call argument accumulation", () => {
  it("reassembles arguments split across multiple deltas", async () => {
    const reg = registry();
    const controller = new AgentController(
      providerWith([
        [
          {
            type: "tool_call_start",
            toolCall: { id: "c1", name: "read_file", arguments: {} },
          },
          { type: "tool_call_delta", toolCallId: "c1", argumentsDelta: '{"pa' },
          {
            type: "tool_call_delta",
            toolCallId: "c1",
            argumentsDelta: 'th":"',
          },
          {
            type: "tool_call_delta",
            toolCallId: "c1",
            argumentsDelta: 'a.ts"}',
          },
          { type: "tool_call_end", toolCallId: "c1" },
          { type: "done", usage: { inputTokens: 1, outputTokens: 1 } },
        ],
        finalTurn,
      ]),
      reg,
    );
    await controller.processMessage("read");
    expect(reg.execute).toHaveBeenCalledWith(
      "read_file",
      { path: "a.ts" },
      expect.anything(),
    );
  });

  it("keeps two interleaved calls from corrupting each other", async () => {
    const reg = registry();
    const controller = new AgentController(
      providerWith([
        [
          {
            type: "tool_call_start",
            toolCall: { id: "c1", name: "read_file", arguments: {} },
          },
          {
            type: "tool_call_start",
            toolCall: { id: "c2", name: "write_file", arguments: {} },
          },
          {
            type: "tool_call_delta",
            toolCallId: "c1",
            argumentsDelta: '{"p":',
          },
          {
            type: "tool_call_delta",
            toolCallId: "c2",
            argumentsDelta: '{"q":',
          },
          { type: "tool_call_delta", toolCallId: "c1", argumentsDelta: '"a"' },
          { type: "tool_call_delta", toolCallId: "c2", argumentsDelta: '"b"' },
          { type: "tool_call_delta", toolCallId: "c1", argumentsDelta: "}" },
          { type: "tool_call_delta", toolCallId: "c2", argumentsDelta: "}" },
          { type: "tool_call_end", toolCallId: "c2" },
          { type: "tool_call_end", toolCallId: "c1" },
          { type: "done", usage: { inputTokens: 1, outputTokens: 1 } },
        ],
        finalTurn,
      ]),
      reg,
    );
    await controller.processMessage("both");
    expect(reg.execute).toHaveBeenCalledWith(
      "write_file",
      { q: "b" },
      expect.anything(),
    );
    expect(reg.execute).toHaveBeenCalledWith(
      "read_file",
      { p: "a" },
      expect.anything(),
    );
  });

  it("does not execute a call whose streamed JSON is malformed", async () => {
    const reg = registry();
    const controller = new AgentController(
      providerWith([
        [
          {
            type: "tool_call_start",
            toolCall: { id: "c1", name: "read_file", arguments: {} },
          },
          { type: "tool_call_delta", toolCallId: "c1", argumentsDelta: "{bad" },
          { type: "tool_call_end", toolCallId: "c1" },
          { type: "done", usage: { inputTokens: 1, outputTokens: 1 } },
        ],
        finalTurn,
      ]),
      reg,
    );
    await controller.processMessage("read");
    expect(reg.execute).not.toHaveBeenCalled();
  });
});
