import { describe, it, expect, vi } from "vitest";
import { AgentController } from "../../../src/agent/agent-controller";
import { ToolRegistry } from "../../../src/tools/registry";
import type {
  LLMMessage,
  LLMProvider,
  StreamDelta,
} from "../../../src/providers/types";

function makeProvider(summaryText = "Summary of earlier turns."): LLMProvider {
  return {
    name: "test-provider",
    supportsToolUse: () => true,
    modelInfo: () => ({
      id: "test-model",
      name: "test-model",
      contextWindow: 8192,
      supportsTools: true,
    }),
    countTokens: (text: string) => Math.ceil(text.length / 4),
    chat: vi.fn(async function* (): AsyncIterable<StreamDelta> {
      yield { type: "text", text: summaryText };
      yield {
        type: "done",
        usage: { inputTokens: 20, outputTokens: 10 },
      };
    }),
  } as unknown as LLMProvider;
}

describe("AgentController.compactHistory", () => {
  it("returns compacted=false when history has 0 or 1 atomic group", async () => {
    const controller = new AgentController(makeProvider(), new ToolRegistry());
    expect(await controller.compactHistory()).toEqual({
      compacted: false,
      beforeCount: 0,
      afterCount: 0,
      elided: 0,
    });

    controller.setHistory([{ role: "user", content: "hi" }]);
    expect(await controller.compactHistory()).toEqual({
      compacted: false,
      beforeCount: 1,
      afterCount: 1,
      elided: 0,
    });
  });

  it("summarises older turns and preserves recent atomic groups", async () => {
    const provider = makeProvider("User greeted and asked about files.");
    const controller = new AgentController(provider, new ToolRegistry());
    const history: LLMMessage[] = [
      { role: "user", content: "hello" },
      { role: "assistant", content: "hi there" },
      { role: "user", content: "check src/cli.ts" },
      { role: "assistant", content: "checked src/cli.ts" },
      { role: "user", content: "latest question" },
      { role: "assistant", content: "latest answer" },
    ];
    controller.setHistory(history);

    const result = await controller.compactHistory({ keepRecentGroups: 2 });
    expect(result.compacted).toBe(true);
    expect(result.beforeCount).toBe(6);
    expect(result.elided).toBe(4);
    expect(result.afterCount).toBe(3);
    expect(result.summary).toBe("User greeted and asked about files.");

    const compacted = controller.getHistory();
    expect(compacted).toHaveLength(3);
    expect(compacted[0].role).toBe("system");
    expect(String(compacted[0].content)).toContain(
      "Summary of earlier conversation:",
    );
    expect(String(compacted[0].content)).toContain(
      "User greeted and asked about files.",
    );
    expect(result.kept).toBe(2);
    expect(compacted[1]).toEqual({ role: "user", content: "latest question" });
    expect(compacted[2]).toEqual({
      role: "assistant",
      content: "latest answer",
    });
  });

  it("never splits an assistant tool call from its tool result", async () => {
    const controller = new AgentController(
      makeProvider("Earlier summary."),
      new ToolRegistry(),
    );
    controller.setHistory([
      { role: "user", content: "turn 1" },
      { role: "assistant", content: "reply 1" },
      {
        role: "assistant",
        content: "calling read_file",
        toolCalls: [{ id: "tc1", name: "read_file", arguments: { path: "a" } }],
      },
      { role: "tool", toolCallId: "tc1", content: "file contents" },
    ]);

    const result = await controller.compactHistory({ keepRecentGroups: 1 });
    expect(result.compacted).toBe(true);
    const compacted = controller.getHistory();
    // Summary + assistant tool_call + tool result (kept together as 1 atomic group)
    expect(compacted).toHaveLength(3);
    expect(compacted[1].toolCalls?.[0].id).toBe("tc1");
    expect(compacted[2].role).toBe("tool");
  });

  it("falls back gracefully when the provider summariser throws", async () => {
    const failingProvider = {
      ...makeProvider(),
      chat: vi.fn(async function* (): AsyncIterable<StreamDelta> {
        yield { type: "error", error: "offline" };
      }),
    } as unknown as LLMProvider;
    const controller = new AgentController(failingProvider, new ToolRegistry());
    controller.setHistory([
      { role: "user", content: "a" },
      { role: "assistant", content: "b" },
      { role: "user", content: "c" },
    ]);

    const result = await controller.compactHistory({ keepRecentGroups: 1 });
    expect(result.compacted).toBe(true);
    expect(result.afterCount).toBe(2);
    expect(String(controller.getHistory()[0].content)).toContain(
      "Earlier conversation context not available.",
    );
  });

  it("notifies onHistoryCompacted listeners only when history is replaced", async () => {
    const controller = new AgentController(makeProvider(), new ToolRegistry());
    const listener = vi.fn();
    controller.onHistoryCompacted(listener);

    controller.setHistory([{ role: "user", content: "only" }]);
    await controller.compactHistory();
    expect(listener).not.toHaveBeenCalled();

    controller.setHistory([
      { role: "user", content: "a" },
      { role: "assistant", content: "b" },
      { role: "user", content: "c" },
    ]);
    await controller.compactHistory({ keepRecentGroups: 1 });
    expect(listener).toHaveBeenCalledTimes(1);
  });
});
