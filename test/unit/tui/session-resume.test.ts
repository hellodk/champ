import { describe, expect, it } from "vitest";
import { reconstructTurnsFromHistory } from "@/tui/session-resume";
import type { LLMMessage } from "@/providers/types";

describe("reconstructTurnsFromHistory (#212)", () => {
  it("groups user prompts, assistant prose, native tool calls and tool results into turns", () => {
    const history: LLMMessage[] = [
      { role: "user", content: "Fix auth" },
      {
        role: "assistant",
        content: "Checking auth.ts.",
        toolCalls: [
          { id: "c1", name: "read_file", arguments: { path: "src/auth.ts" } },
        ],
      },
      {
        role: "tool",
        toolCallId: "c1",
        content: [
          { type: "tool_result", toolUseId: "c1", content: "const x = 1;" },
        ],
      },
      { role: "assistant", content: "Fixed the auth logic." },
    ];

    const { turns, toolRecords } = reconstructTurnsFromHistory(history);
    expect(turns).toHaveLength(1);
    expect(turns[0].userMessage).toBe("Fix auth");
    expect(turns[0].items.map((item) => item.kind)).toEqual([
      "assistant_text",
      "activity_group",
      "assistant_text",
    ]);
    expect(toolRecords.c1?.start.name).toBe("read_file");
    expect(toolRecords.c1?.result?.output).toContain("const x = 1;");
  });

  it("pairs prompt-based <tool_result> user messages without creating fake user turns", () => {
    const history: LLMMessage[] = [
      { role: "user", content: "Check files" },
      {
        role: "assistant",
        content: "Inspecting.",
        toolCalls: [
          { id: "p1", name: "list_directory", arguments: { path: "." } },
        ],
      },
      {
        role: "user",
        content:
          '<tool_result tool="list_directory" status="success">\nsrc/\n</tool_result>',
      },
      { role: "assistant", content: "Found src/." },
    ];

    const { turns, toolRecords } = reconstructTurnsFromHistory(history);
    expect(turns).toHaveLength(1);
    expect(turns[0].userMessage).toBe("Check files");
    expect(toolRecords.p1?.result?.success).toBe(true);
    expect(toolRecords.p1?.result?.output).toContain("src/");
  });

  it("keeps a completed tool call as done when its result is found (#219)", () => {
    const history: LLMMessage[] = [
      { role: "user", content: "Fix auth" },
      {
        role: "assistant",
        content: "",
        toolCalls: [{ id: "c1", name: "read_file", arguments: {} }],
      },
      {
        role: "tool",
        toolCallId: "c1",
        content: [{ type: "tool_result", toolUseId: "c1", content: "ok" }],
      },
    ];

    const { turns } = reconstructTurnsFromHistory(history);
    const entry = turns[0].items
      .flatMap((item) => (item.kind === "activity_group" ? item.group.entries : []))
      .find((entry) => entry.toolId === "c1");
    expect(entry?.status).toBe("done");
  });

  it("marks a failed tool call as failed when its result reports an error (#219)", () => {
    const history: LLMMessage[] = [
      { role: "user", content: "Run tests" },
      {
        role: "assistant",
        content: "",
        toolCalls: [{ id: "c1", name: "run_tests", arguments: {} }],
      },
      {
        role: "tool",
        toolCallId: "c1",
        content: [
          {
            type: "tool_result",
            toolUseId: "c1",
            content: "boom",
            isError: true,
          },
        ],
      },
    ];

    const { turns } = reconstructTurnsFromHistory(history);
    const entry = turns[0].items
      .flatMap((item) => (item.kind === "activity_group" ? item.group.entries : []))
      .find((entry) => entry.toolId === "c1");
    expect(entry?.status).toBe("failed");
  });

  it("marks an unresolved tool call as interrupted (#219)", () => {
    const history: LLMMessage[] = [
      { role: "user", content: "Fix auth" },
      {
        role: "assistant",
        content: "",
        toolCalls: [{ id: "c1", name: "read_file", arguments: {} }],
      },
    ];

    const { turns, toolRecords } = reconstructTurnsFromHistory(history);
    const entry = turns[0].items
      .flatMap((item) => (item.kind === "activity_group" ? item.group.entries : []))
      .find((entry) => entry.toolId === "c1");
    expect(entry?.status).toBe("interrupted");
    expect(toolRecords.c1?.result).toBeUndefined();
  });

  it("matches prompt-based <tool_result> to the correct tool and interrupts the rest (#219)", () => {
    const history: LLMMessage[] = [
      { role: "user", content: "Check files" },
      {
        role: "assistant",
        content: "",
        toolCalls: [
          { id: "p1", name: "list_directory", arguments: {} },
          { id: "p2", name: "read_file", arguments: {} },
        ],
      },
      {
        role: "user",
        content:
          '<tool_result tool="read_file" status="error">\nnot found\n</tool_result>',
      },
    ];

    const { turns, toolRecords } = reconstructTurnsFromHistory(history);
    const entries = turns[0].items.flatMap((item) =>
      item.kind === "activity_group" ? item.group.entries : [],
    );
    const p1 = entries.find((entry) => entry.toolId === "p1");
    const p2 = entries.find((entry) => entry.toolId === "p2");
    expect(p1?.status).toBe("interrupted");
    expect(p2?.status).toBe("failed");
    expect(toolRecords.p2?.result?.success).toBe(false);
  });
});
