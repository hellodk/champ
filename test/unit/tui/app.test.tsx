import React from "react";
import { render } from "ink-testing-library";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { App, parseMouseScrollDelta } from "@/tui/app";
import { writeToClipboard } from "@/tui/clipboard";
import type { TuiRuntime } from "@/tui/runtime";

vi.mock("@/tui/clipboard", async () => {
  const actual =
    await vi.importActual<typeof import("@/tui/clipboard")>("@/tui/clipboard");
  return { ...actual, writeToClipboard: vi.fn(async () => "osc52" as const) };
});

function runtime(overrides: Partial<TuiRuntime> = {}): TuiRuntime {
  return {
    header: {
      version: "2.0.2",
      model: "qwen3.5-4b",
      workspace: "/repo",
      sessionId: "sess_1",
      routingMode: "auto",
    },
    initialEndpoints: [
      {
        id: "ep_a",
        name: "Local",
        provider: "ollama",
        baseUrl: "http://localhost:11434",
        hasCredential: false,
        models: ["qwen3:8b"],
      },
    ],
    submit: vi.fn(async () => ({ text: "", aborted: false })),
    abort: vi.fn(),
    refreshEndpoints: vi.fn(async () => []),
    addEndpoint: vi.fn(async () => "ep_b"),
    updateEndpoint: vi.fn(async () => "updated"),
    selectModel: vi.fn(async () => "ok"),
    testEndpoint: vi.fn(async () => "ok"),
    validate: vi.fn(async () => []),
    doctor: vi.fn(async () => ({ healthy: true, lines: ["ok"] })),
    exportRedacted: vi.fn(async () => "{}"),
    exit: vi.fn(),
    ...overrides,
  };
}

/** Wait until Ink has mounted and subscribed to stdin before sending keys. */
async function waitReady(view: ReturnType<typeof render>): Promise<void> {
  await vi.waitFor(() => {
    expect(view.lastFrame()).toContain("type a message");
  });
  // Ink attaches the stdin listener in an effect that runs after the first
  // frame is painted; let it settle so the first keystroke is not dropped.
  await new Promise((resolve) => setTimeout(resolve, 50));
}

/** Locate a rendered string in the frame as 1-based terminal coordinates. */
function findCell(
  frame: string,
  needle: string,
): { row: number; column: number } {
  const rows = frame.split("\n");
  for (let row = 0; row < rows.length; row += 1) {
    const column = rows[row].indexOf(needle);
    if (column >= 0) return { row: row + 1, column: column + 1 };
  }
  throw new Error(`"${needle}" not found in frame`);
}

async function openTasksScreen(view: ReturnType<typeof render>): Promise<void> {
  view.stdin.write("\x10"); // Ctrl+P command palette
  await new Promise((resolve) => setTimeout(resolve, 20));
  for (const ch of "tasks") {
    view.stdin.write(ch);
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  view.stdin.write("\r");
  await new Promise((resolve) => setTimeout(resolve, 20));
}

describe("Ink TUI", () => {
  it("moves back through transcript lines with PageUp and returns on End", async () => {
    const adapter = runtime({
      submit: vi.fn(async (_text, hooks) => {
        hooks.onText(
          Array.from({ length: 60 }, (_, i) => `line ${i}`).join("\n"),
        );
        return { text: "", aborted: false };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    for (const char of "hello") {
      view.stdin.write(char);
      await new Promise((resolve) => setTimeout(resolve, 15));
    }
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("line 59");
    });

    view.stdin.write("\x1b[5~"); // PageUp
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("(scrolled)");
    });
    view.stdin.write("\x1b[F"); // End
    await vi.waitFor(() => {
      expect(view.lastFrame()).not.toContain("(scrolled)");
    });
  });

  it("renders markdown headings, lists and highlighted code in the transcript (#193)", async () => {
    const adapter = runtime({
      submit: vi.fn(async (_text, hooks) => {
        hooks.onText(
          "# Result\n\n- first\n- second\n\n```ts\nconst value = 1;\n```",
        );
        return { text: "", aborted: false };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    for (const char of "run") {
      view.stdin.write(char);
      await new Promise((resolve) => setTimeout(resolve, 15));
    }
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Result");
      expect(frame).toContain("• first");
      expect(frame).toContain("const");
      expect(frame).toContain("qwen3.5-4b");
      expect(frame).not.toContain("sess_1");
    });
  });

  it("renders conversation text without user or assistant role prefixes", async () => {
    const adapter = runtime({
      submit: vi.fn(async (_text, hooks) => {
        hooks.onText?.("A direct answer.");
        hooks.onDone?.({ tools: 0, inputTokens: 12, outputTokens: 7 });
        return { text: "A direct answer.", aborted: false };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);

    // The composer keeps its own prompt rail; only transcript rows lose it.
    expect(view.lastFrame() ?? "").toContain("┃");
    view.stdin.write("hello from the user");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("hello from the user");
      expect(frame).toContain("A direct answer.");
    });

    const rows = (view.lastFrame() ?? "").split("\n");
    const userRow =
      rows.find((row) => row.includes("hello from the user")) ?? "";
    const assistantRow =
      rows.find((row) => row.includes("A direct answer.")) ?? "";
    expect(userRow.trim()).toBe("hello from the user");
    expect(assistantRow.trim()).toBe("A direct answer.");
    expect(userRow).not.toContain("┃");
    expect(assistantRow).not.toContain("Agent ·");
  });

  it("collapses tool output and expands it with Ctrl-E (#193)", async () => {
    const adapter = runtime({
      submit: vi.fn(async (_text, hooks) => {
        hooks.onTool("read_file", '{"path":"a.txt"}');
        return { text: "", aborted: false };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    for (const char of "run") {
      view.stdin.write(char);
      await new Promise((resolve) => setTimeout(resolve, 15));
    }
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("Ctrl-E to expand");
    });
    view.stdin.write("\u0005"); // Ctrl-E
    await vi.waitFor(() => {
      expect(view.lastFrame()).not.toContain("Ctrl-E to expand");
    });
  });

  it("renders the full-screen shell with header, tabs and prompt", () => {
    const view = render(<App runtime={runtime()} />);
    const frame = view.lastFrame() ?? "";
    expect(frame.toLowerCase()).toContain("champ");
    expect(frame).toContain("1 Chat");
    expect(frame).toContain("2 Agents");
    expect(frame).toContain("3 Models");
    expect(frame).toContain("4 Settings");
    expect(frame).toContain("qwen3.5-4b");
    expect(frame).toContain("›");
  });

  it("switches primary screens with the tab key", async () => {
    const view = render(<App runtime={runtime()} />);
    await waitReady(view);
    view.stdin.write("\t");
    await vi.waitFor(() => {
      const f = view.lastFrame() ?? "";
      expect(f).toContain("Agents");
    });
    view.stdin.write("\t");
    await vi.waitFor(() => {
      const f = view.lastFrame() ?? "";
      expect(f).toContain("Models");
    });
    view.stdin.write("\t");
    await vi.waitFor(() => {
      const f = view.lastFrame() ?? "";
      expect(f).toContain("Settings");
    });
  });

  it("submits typed chat input through the shared runtime adapter", async () => {
    const adapter = runtime();
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    for (const char of "hello model") {
      view.stdin.write(char);
      await new Promise((resolve) => setTimeout(resolve, 15));
    }
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(adapter.submit).toHaveBeenCalledWith(
        "hello model",
        expect.any(Object),
        expect.any(Function),
      );
    });
  });

  it("accepts pasted multi-character input in chat", async () => {
    const adapter = runtime();
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    // Paste multi-character string in a single write call
    view.stdin.write("create a python file to print hello world");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(adapter.submit).toHaveBeenCalledWith(
        "create a python file to print hello world",
        expect.any(Object),
        expect.any(Function),
      );
    });
  });

  it("allows typing question marks in chat prompts without jumping to help screen", async () => {
    const adapter = runtime();
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    for (const char of "where is Tawang?") {
      view.stdin.write(char);
      await new Promise((resolve) => setTimeout(resolve, 15));
    }
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(adapter.submit).toHaveBeenCalledWith(
        "where is Tawang?",
        expect.any(Object),
        expect.any(Function),
      );
    });
    // Should still be on the chat screen, not help screen
    expect(view.lastFrame()).toContain("Session");
  });

  it("renders tool execution as collapsed activity by default and expands with Ctrl-E (#212)", async () => {
    const adapter = runtime({
      submit: vi.fn(async (_text, events) => {
        events.onTool?.(
          "run_terminal",
          JSON.stringify({ command: "hostname" }),
        );
        events.onToolResult?.("run_terminal", "my-host.local\n", true);
        events.onText?.("The host is my-host.local.");
        events.onDone?.({
          tools: 1,
          inputTokens: 1200,
          outputTokens: 300,
          durationMs: 2400,
          contextUsed: 1500,
          contextWindow: 32768,
          contextPercent: 5,
          costUsd: 0,
          costKnown: true,
          costSource: "local",
          model: "/home/dk/models/Qwen3-4B-Q4_K_M.gguf",
        });
        return { text: "The host is my-host.local.", aborted: false };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    view.stdin.write("hostname");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Ran 1 command");
      expect(frame).toContain("The host is my-host.local.");
      expect(frame).not.toContain("Qwen3-4B-Q4_K_M");
      expect(frame).not.toContain("/home/dk/models/");
      expect(frame).not.toContain("[turn]");
      expect(frame).not.toContain("SYSTEM");
    });

    // Expand activity group with Ctrl-E
    view.stdin.write("\u0005");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Run hostname");
      expect(frame).toContain("Ctrl-E to collapse");
    });

    // Cycle verbosity low -> medium -> high with Ctrl-T
    view.stdin.write("\u0014"); // medium
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("medium");
      expect(frame).toContain("Run hostname");
    });
    view.stdin.write("\u0014"); // high
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("high");
      expect(frame).toContain("Qwen3-4B-Q4_K_M");
      expect(frame).toContain("my-host.local");
    });
  });

  it("changes transcript verbosity via /verbosity command", async () => {
    const adapter = runtime();
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    view.stdin.write("/verbosity high");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame.toLowerCase()).toContain("high");
    });

    view.stdin.write("/verbosity");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain(
        "Transcript verbosity: high (low | medium | high)",
      );
    });
  });

  it("displays clear approval prompt when approval is requested", async () => {
    let resolveApproval: (approved: boolean) => void = () => {};
    const adapter = runtime({
      submit: vi.fn(async (_text, _events, requestApproval) => {
        const approved = await requestApproval(
          "Run command: rm -rf /tmp/cache",
        );
        return { text: approved ? "Deleted" : "Denied", aborted: false };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    view.stdin.write("delete cache");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Approval Required");
      expect(frame).toContain("Run command: rm -rf /tmp/cache");
      expect(frame).toContain("[y] Approve · [n] Deny · default: Deny");
    });
    await new Promise((resolve) => setTimeout(resolve, 50));
    // Approve with 'y'
    view.stdin.write("y");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).not.toContain("Approval Required");
    });
  });

  it("renders left-rail prompt with mode badge and aborted footer (#215)", async () => {
    const adapter = runtime({
      header: {
        version: "2.7.0",
        model: "/models/Qwen3-4B-Q4_K_M.gguf",
        workspace: "/repo",
        sessionId: "sess_1",
        routingMode: "auto",
        mode: "plan",
      },
      submit: vi.fn(async (_text, hooks) => {
        hooks.onError?.("Request aborted");
        hooks.onDone?.({
          tools: 1,
          inputTokens: 1000,
          outputTokens: 50,
          durationMs: 2500,
          model: "/models/Qwen3-4B-Q4_K_M.gguf",
        });
        return { text: "", aborted: true };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    const initial = view.lastFrame() ?? "";
    expect(initial).toContain("┃");
    expect(initial).toContain("Plan");
    expect(initial).toContain("Qwen3-4B-Q4_K_M");

    view.stdin.write("hello");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Request aborted");
      expect(frame).toContain("aborted");
      expect(frame).not.toContain("Agent ·");
    });
  });

  it("deletes previous character on terminal Backspace (\\x7f) and forward-deletes on \\x1b[3~", async () => {
    const adapter = runtime();
    const view = render(<App runtime={adapter} />);
    await waitReady(view);

    view.stdin.write("abc");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("abc▌");
    });

    // Linux/macOS Backspace sends \x7f (Ink maps this to key.delete with meta=false)
    view.stdin.write("\x7f");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("ab▌");
      expect(view.lastFrame()).not.toContain("abc▌");
    });

    // Move left once and press Forward Delete (\x1b[3~, Ink maps to key.delete with meta=true)
    view.stdin.write("\x1b[D");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("a▌b");
    });
    view.stdin.write("\x1b[3~");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("a▌");
      expect(view.lastFrame()).not.toContain("a▌b");
    });
  });

  it("allows typing and queueing follow-up messages while a turn is running", async () => {
    let releaseFirst!: () => void;
    const submitted: string[] = [];
    const adapter = runtime({
      submit: vi.fn(async (text, hooks) => {
        submitted.push(text);
        if (submitted.length === 1) {
          await new Promise<void>((resolve) => {
            releaseFirst = resolve;
          });
        }
        hooks.onText?.(`reply:${text}`);
        hooks.onDone?.({ tools: 0, inputTokens: 10, outputTokens: 5 });
        return { text: `reply:${text}`, aborted: false };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);

    view.stdin.write("first task");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(submitted).toEqual(["first task"]);
      expect(view.lastFrame()).toContain("working…");
    });

    // User types a follow-up while the first turn is still running
    view.stdin.write("second task");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("second task▌");
    });

    // Submitting queues it and clears the composer
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("queued: 1");
    });

    // Finishing the first turn automatically runs the queued follow-up
    releaseFirst();
    await vi.waitFor(() => {
      expect(submitted).toEqual(["first task", "second task"]);
      expect(view.lastFrame()).toContain("reply:second task");
    });
  });

  it("scrolls transcript with mouse wheel and Ctrl-U / Ctrl-D", async () => {
    const longReply = Array.from(
      { length: 40 },
      (_, idx) => `Transcript line ${idx + 1}`,
    ).join("\n");
    const adapter = runtime({
      submit: vi.fn(async (_text, hooks) => {
        hooks.onText?.(longReply);
        hooks.onDone?.({ tools: 0, inputTokens: 10, outputTokens: 100 });
        return { text: longReply, aborted: false };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);

    view.stdin.write("show log");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("Transcript line 40");
    });

    // SGR mouse wheel up (\x1b[<64;10;10M) scrolls up into earlier lines
    view.stdin.write("\x1b[<64;10;10M");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("(scrolled)");
    });

    // Ctrl-D scrolls back down toward the bottom
    view.stdin.write("\x04");
    await vi.waitFor(() => {
      expect(view.lastFrame()).not.toContain("(scrolled)");
    });
  });

  it("parseMouseScrollDelta parses SGR and X10 wheel events", () => {
    expect(parseMouseScrollDelta("[<64;12;5M", true)).toBe(-3);
    expect(parseMouseScrollDelta("[<65;12;5M", true)).toBe(3);
    expect(parseMouseScrollDelta("[<66;12;5M", true)).toBe(0);
    expect(parseMouseScrollDelta("[<67;12;5M", true)).toBe(0);
    expect(parseMouseScrollDelta("[<0;12;5M", true)).toBe(0);
    expect(parseMouseScrollDelta("[M`!!", true)).toBe(-3);
    expect(parseMouseScrollDelta("[Ma!!", true)).toBe(3);
    expect(parseMouseScrollDelta("abc", false)).toBeNull();
    // Several wheel notches coalesced into one chunk
    expect(
      parseMouseScrollDelta("[<64;1;1M\x1b[<64;1;1M\x1b[<64;1;1M", true),
    ).toBe(-9);
    expect(parseMouseScrollDelta("[1;2A", true)).toBeNull();
  });

  it("marks a thrown turn as failed and its task as failed (#218)", async () => {
    const adapter = runtime({
      submit: vi.fn(async (_text, hooks) => {
        hooks.onDone?.({
          tools: 0,
          inputTokens: 10,
          outputTokens: 5,
          durationMs: 100,
        });
        throw new Error("boom");
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    view.stdin.write("hello");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("boom");
      expect(frame).toContain("failed");
    });

    await openTasksScreen(view);
    await vi.waitFor(() => {
      expect(view.lastFrame() ?? "").toContain("[failed]");
    });
  });

  it("marks an aborted task as cancelled (#218)", async () => {
    const adapter = runtime({
      submit: vi.fn(async (_text, hooks) => {
        hooks.onDone?.({
          tools: 0,
          inputTokens: 10,
          outputTokens: 5,
          durationMs: 100,
        });
        return { text: "", aborted: true };
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);
    view.stdin.write("hello");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(view.lastFrame() ?? "").toContain("aborted");
    });

    await openTasksScreen(view);
    await vi.waitFor(() => {
      expect(view.lastFrame() ?? "").toContain("[cancelled]");
    });
  });

  it("persists verbosity changes from /verbosity and Ctrl+T (#220)", async () => {
    const onVerbosityChange = vi.fn(async () => {});
    const adapter = runtime({ onVerbosityChange });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);

    view.stdin.write("/verbosity high");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(onVerbosityChange).toHaveBeenCalledWith("high");
    });

    view.stdin.write("\u0014"); // Ctrl-T
    await vi.waitFor(() => {
      expect(onVerbosityChange).toHaveBeenCalledWith("low");
    });
  });

  it("keeps in-memory verbosity when persistence fails (#220)", async () => {
    const adapter = runtime({
      onVerbosityChange: vi.fn(async () => {
        throw new Error("disk full");
      }),
    });
    const view = render(<App runtime={adapter} />);
    await waitReady(view);

    view.stdin.write("/verbosity high");
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame.toLowerCase()).toContain("high");
      expect(frame.toLowerCase()).toContain("not saved");
    });
  });

  describe("transcript clipboard (#231)", () => {
    beforeEach(() => {
      vi.mocked(writeToClipboard).mockClear();
    });

    async function withReply(text: string) {
      const adapter = runtime({
        submit: vi.fn(async (_text, hooks) => {
          hooks.onText?.(text);
          return { text, aborted: false };
        }),
      });
      const view = render(<App runtime={adapter} />);
      await waitReady(view);
      view.stdin.write("go");
      view.stdin.write("\r");
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("gamma");
      });
      return view;
    }

    it("copies a mouse-dragged selection on release", async () => {
      const view = await withReply("alpha\nbeta\ngamma");
      const { row, column } = findCell(view.lastFrame() ?? "", "alpha");
      view.stdin.write(`\x1b[<0;${column};${row}M`);
      view.stdin.write(`\x1b[<32;${column + 3};${row}M`);
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("Selected");
      });
      view.stdin.write(`\x1b[<0;${column + 3};${row}m`);
      await vi.waitFor(() => {
        expect(writeToClipboard).toHaveBeenCalled();
      });
      expect(view.lastFrame()).toContain("Copied");
    });

    it("copies the active selection with Ctrl+Shift+C", async () => {
      const view = await withReply("alpha\nbeta\ngamma");
      const { row, column } = findCell(view.lastFrame() ?? "", "beta");
      view.stdin.write(`\x1b[<0;${column};${row}M`);
      view.stdin.write(`\x1b[<32;${column + 2};${row}M`);
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("Selected");
      });
      view.stdin.write("\x1b[202;6u");
      await vi.waitFor(() => {
        expect(writeToClipboard).toHaveBeenCalled();
      });
    });

    it("keeps the selection while new transcript lines stream in", async () => {
      const view = await withReply("alpha\nbeta\ngamma");
      const { row, column } = findCell(view.lastFrame() ?? "", "alpha");
      view.stdin.write(`\x1b[<0;${column};${row}M`);
      view.stdin.write(`\x1b[<32;${column + 3};${row}M`);
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("Selected");
      });
      view.stdin.write("again");
      view.stdin.write("\r");
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("gamma");
      });
      view.stdin.write("\x1b[202;6u");
      await vi.waitFor(() => {
        expect(writeToClipboard).toHaveBeenCalled();
      });
    });

    it("clears the selection on a click outside the transcript", async () => {
      const view = await withReply("alpha\nbeta\ngamma");
      const { row, column } = findCell(view.lastFrame() ?? "", "alpha");
      view.stdin.write(`\x1b[<0;${column};${row}M`);
      view.stdin.write(`\x1b[<32;${column + 3};${row}M`);
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("Selected");
      });
      view.stdin.write("\x1b[<0;1;1M");
      await vi.waitFor(() => {
        expect(view.lastFrame()).not.toContain("Selected 3 chars");
      });
      view.stdin.write("\x1b[202;6u");
      expect(writeToClipboard).not.toHaveBeenCalled();
    });

    it("does not leak wheel escape codes into the composer", async () => {
      const view = await withReply("alpha\nbeta\ngamma");
      view.stdin.write("draft");
      view.stdin.write("\x1b[<64;10;10M");
      await vi.waitFor(() => {
        const frame = view.lastFrame() ?? "";
        expect(frame).toContain("draft");
        expect(frame).not.toContain("[<64");
      });
    });
  });
});
