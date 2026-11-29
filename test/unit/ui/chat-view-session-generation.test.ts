/**
 * TDD for P1-7: session generation guards, whitespace-preserving stream
 * deltas, and batch ids on edit summaries.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";
import * as vscode from "vscode";
import { ChatViewProvider } from "@/ui/chat-view-provider";
import type { AgentController } from "@/agent/agent-controller";

function createMockAgent(
  overrides: Record<string, unknown> = {},
): AgentController {
  return {
    processMessage: vi.fn().mockResolvedValue({ text: "ok", toolCalls: [] }),
    reset: vi.fn(),
    getHistory: vi.fn().mockReturnValue([]),
    onStreamDelta: vi.fn().mockReturnValue(() => {}),
    getMode: vi.fn().mockReturnValue("chat"),
    setEditReviewTracker: vi.fn(),
    ...overrides,
  } as unknown as AgentController;
}

function createMockWebviewView(postMessage: ReturnType<typeof vi.fn>) {
  let listener: ((msg: unknown) => void) | null = null;
  return {
    webview: {
      postMessage,
      onDidReceiveMessage: vi.fn((fn: (msg: unknown) => void) => {
        listener = fn;
        return { dispose: vi.fn() };
      }),
      options: {},
      html: "",
      asWebviewUri: vi.fn((uri: unknown) => uri),
      cspSource: "vscode-resource:",
    },
    onDidChangeVisibility: vi.fn(() => ({ dispose: vi.fn() })),
    onDidDispose: vi.fn(() => ({ dispose: vi.fn() })),
    visible: true,
    fireMessage(msg: unknown): void {
      listener?.(msg);
    },
  };
}

function streamDeltaTexts(postMessage: ReturnType<typeof vi.fn>): string[] {
  return postMessage.mock.calls
    .map((call) => call[0] as { type?: string; text?: string })
    .filter((msg) => msg.type === "streamDelta")
    .map((msg) => msg.text ?? "");
}

describe("P1-7 ChatViewProvider session generation and stream fidelity", () => {
  let postMessage: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    vi.clearAllMocks();
    (
      vscode.workspace.getConfiguration as ReturnType<typeof vi.fn>
    ).mockReturnValue({
      get: vi.fn(),
    });
    postMessage = vi.fn();
  });

  it("refuses a queued message once new chat has started a new session", async () => {
    const agent = createMockAgent({
      processMessage: vi.fn(() => new Promise<unknown>(() => {})),
    });
    const provider = new ChatViewProvider(
      {
        fsPath: "/ext",
        scheme: "file",
        path: "/ext",
        toString: () => "/ext",
      } as never,
      agent,
    );
    const view = createMockWebviewView(postMessage);
    provider.resolveWebviewView(view as never, {} as never, {} as never);

    view.fireMessage({ type: "userMessage", text: "queued" });
    view.fireMessage({ type: "newChat" });
    await new Promise((resolve) => setImmediate(resolve));

    expect(agent.reset).toHaveBeenCalled();
    expect(agent.processMessage).not.toHaveBeenCalled();
  });

  it("ignores stale stream callbacks after new chat", async () => {
    let deltaListener: ((delta: unknown) => void) | null = null;
    const agent = createMockAgent({
      processMessage: vi.fn(() => new Promise<unknown>(() => {})),
      onStreamDelta: vi.fn((fn: (delta: unknown) => void) => {
        deltaListener = fn;
        return () => {};
      }),
    });
    const provider = new ChatViewProvider(
      {
        fsPath: "/ext",
        scheme: "file",
        path: "/ext",
        toString: () => "/ext",
      } as never,
      agent,
    );
    const view = createMockWebviewView(postMessage);
    provider.resolveWebviewView(view as never, {} as never, {} as never);

    view.fireMessage({ type: "userMessage", text: "start" });
    await new Promise((resolve) => setImmediate(resolve));
    expect(deltaListener).not.toBeNull();

    view.fireMessage({ type: "newChat" });
    deltaListener?.({ type: "text", text: "stale" });

    expect(streamDeltaTexts(postMessage)).toEqual([]);
  });

  it("preserves leading and trailing whitespace in text deltas", async () => {
    let deltaListener: ((delta: unknown) => void) | null = null;
    const agent = createMockAgent({
      processMessage: vi.fn(() => new Promise<unknown>(() => {})),
      onStreamDelta: vi.fn((fn: (delta: unknown) => void) => {
        deltaListener = fn;
        return () => {};
      }),
    });
    const provider = new ChatViewProvider(
      {
        fsPath: "/ext",
        scheme: "file",
        path: "/ext",
        toString: () => "/ext",
      } as never,
      agent,
    );
    const view = createMockWebviewView(postMessage);
    provider.resolveWebviewView(view as never, {} as never, {} as never);

    view.fireMessage({ type: "userMessage", text: "go" });
    await new Promise((resolve) => setImmediate(resolve));

    deltaListener?.({ type: "text", text: "  keep this \n" });

    expect(streamDeltaTexts(postMessage)).toEqual(["  keep this \n"]);
  });

  it("includes a batch id in editSummary messages for hunk-state keying", async () => {
    const provider = new ChatViewProvider(
      {
        fsPath: "/ext",
        scheme: "file",
        path: "/ext",
        toString: () => "/ext",
      } as never,
      createMockAgent(),
    );
    const view = createMockWebviewView(postMessage);
    provider.resolveWebviewView(view as never, {} as never, {} as never);
    (
      provider as unknown as {
        emitEditSummary: (
          edits: Array<{
            path: string;
            oldContent: string;
            newContent: string;
          }>,
        ) => void;
      }
    ).emitEditSummary([
      { path: "src/a.ts", oldContent: "old", newContent: "new" },
    ]);

    const summary = postMessage.mock.calls
      .map((call) => call[0] as { type?: string; batchId?: string })
      .find((msg) => msg.type === "editSummary");
    expect(typeof summary?.batchId).toBe("string");
    expect(summary?.batchId?.length).toBeGreaterThan(0);
  });
});
