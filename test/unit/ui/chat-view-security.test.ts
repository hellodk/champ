import { describe, it, expect, vi, beforeEach } from "vitest";

describe("P0-3 terminal execution helper", () => {
  it("routes through ToolRegistry.run_terminal_cmd and does not spawn directly", async () => {
    const spawnSpy = vi.fn();
    vi.doMock("child_process", async () => {
      const actual = await vi.importActual<any>("child_process");
      return { ...actual, spawn: spawnSpy };
    });

    const { executeTerminalCommand } = await import("@/ui/terminal-execution");

    const chunks: Array<{ text: string; done: boolean }> = [];
    const postChunk = (text: string, done: boolean) => {
      chunks.push({ text, done });
    };

    const requestApproval = vi.fn().mockResolvedValue(true);

    const fakeBackend = {
      name: "test",
      isolation: {
        level: "process-group" as const,
        verified: true,
        resourceLimits: "none" as const,
        reason: "test backend",
      },
      execute: vi.fn(),
    };

    const executeSpy = vi.fn().mockResolvedValue({
      success: true,
      output: "ok",
      metadata: { exitCode: 0 },
    });

    class FakeRegistry {
      register = vi.fn();
      execute = executeSpy;
    }

    await executeTerminalCommand(
      {
        command: "echo hi",
        executionId: "exec1",
        workspaceRoot: "/ws",
        postChunk,
        requestApproval,
        policy: undefined,
        permissionProfile: undefined,
      },
      {
        createBackend: () => fakeBackend as any,
        createRegistry: () => new FakeRegistry() as any,
        runTerminalTool: { name: "run_terminal_cmd" } as any,
      },
    );

    expect(spawnSpy).not.toHaveBeenCalled();
    expect(executeSpy).toHaveBeenCalledTimes(1);
    expect(executeSpy.mock.calls[0][0]).toBe("run_terminal_cmd");
    expect(executeSpy.mock.calls[0][1]).toEqual({
      command: "echo hi",
      timeout: 30000,
    });
    const ctx = executeSpy.mock.calls[0][2];
    expect(ctx.workspaceRoot).toBe("/ws");
    expect(ctx.executionBackend).toBe(fakeBackend);
    expect(typeof ctx.reportProgress).toBe("function");
    expect(typeof ctx.requestApproval).toBe("function");
  });

  it("reports isolation before execution and emits final exit code chunk", async () => {
    const { executeTerminalCommand } = await import("@/ui/terminal-execution");
    const chunks: Array<{ text: string; done: boolean }> = [];
    const fakeBackend = {
      name: "test",
      isolation: {
        level: "os" as const,
        verified: true,
        resourceLimits: "enforced" as const,
        reason: "bubblewrap",
      },
      execute: vi.fn(),
    };
    const executeSpy = vi.fn().mockResolvedValue({
      success: false,
      output: "STDOUT:\nboom",
      metadata: { exitCode: 2, stderr: "boom" },
    });
    class FakeRegistry {
      register = vi.fn();
      execute = executeSpy;
    }

    await executeTerminalCommand(
      {
        command: "bad",
        executionId: "exec2",
        workspaceRoot: "/ws",
        postChunk: (t, d) => chunks.push({ text: t, done: d }),
        requestApproval: vi.fn().mockResolvedValue(true),
      },
      {
        createBackend: () => fakeBackend as any,
        createRegistry: () => new FakeRegistry() as any,
        runTerminalTool: { name: "run_terminal_cmd" } as any,
      },
    );

    expect(
      chunks.some(
        (c) =>
          !c.done && c.text.includes("os") && c.text.includes("bubblewrap"),
      ),
    ).toBe(true);
    const final = chunks.filter((c) => c.done).at(-1);
    expect(final?.text).toContain("Exit code: 2");
    expect(final?.text).toContain("boom");
  });

  it("emits an unmistakable unsandboxed warning when isolation level is none", async () => {
    const { executeTerminalCommand } = await import("@/ui/terminal-execution");
    const chunks: Array<{ text: string; done: boolean }> = [];
    const fakeBackend = {
      name: "local",
      isolation: {
        level: "none" as const,
        verified: false,
        resourceLimits: "none" as const,
        reason: "no filesystem, network or syscall isolation",
      },
      execute: vi.fn(),
    };
    const executeSpy = vi.fn().mockResolvedValue({
      success: true,
      output: "ok",
      metadata: { exitCode: 0 },
    });
    class FakeRegistry {
      register = vi.fn();
      execute = executeSpy;
    }

    await executeTerminalCommand(
      {
        command: "ls",
        executionId: "exec3",
        workspaceRoot: "/ws",
        postChunk: (t, d) => chunks.push({ text: t, done: d }),
        requestApproval: vi.fn().mockResolvedValue(true),
      },
      {
        createBackend: () => fakeBackend as any,
        createRegistry: () => new FakeRegistry() as any,
        runTerminalTool: { name: "run_terminal_cmd" } as any,
      },
    );

    const banner = chunks.find((c) => !c.done)?.text ?? "";
    expect(banner).toContain("UNSANDBOXED");
    expect(banner).toContain("normal user OS permissions");
  });
});

import * as vscode from "vscode";

vi.mock("@/utils/workspace-path", () => ({
  resolveInWorkspace: vi.fn((root: string, p: string) => {
    if (p.startsWith("/etc") || p.includes("..")) return null;
    if (p.startsWith("/")) return p.startsWith(root) ? p : null;
    return `${root}/${p}`.replace(/\/\//g, "/");
  }),
}));

import { ChatViewProvider } from "@/ui/chat-view-provider";
import type { AgentController } from "@/agent/agent-controller";

function createMockAgent(): AgentController {
  return {
    processMessage: vi
      .fn()
      .mockResolvedValue({ text: "response", toolCalls: [] }),
    reset: vi.fn(),
    getHistory: vi.fn().mockReturnValue([]),
    onStreamDelta: vi.fn().mockReturnValue(() => {}),
    getMode: vi.fn().mockReturnValue("chat"),
    setEditReviewTracker: vi.fn(),
  } as unknown as AgentController;
}

function createMockWebviewView(postMessageMock: ReturnType<typeof vi.fn>) {
  let messageListener: ((msg: unknown) => void) | null = null;
  return {
    webview: {
      postMessage: postMessageMock,
      onDidReceiveMessage: vi.fn((listener: (msg: unknown) => void) => {
        messageListener = listener;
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
      messageListener?.(msg);
    },
  };
}

describe("P0-4 revertFileEdit containment and verification", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    (vscode.workspace as any).workspaceFolders = [
      {
        uri: { fsPath: "/test-workspace", scheme: "file" },
        name: "test",
        index: 0,
      },
    ];
  });

  it("rejects path outside workspace and does not write", async () => {
    const postMessage = vi.fn();
    const agent = createMockAgent();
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

    view.fireMessage({
      type: "revertEdit",
      path: "/etc/passwd",
      restoreContent: "bad",
    });
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(vscode.workspace.fs.writeFile).not.toHaveBeenCalled();
    const errors = postMessage.mock.calls.filter((c) => c[0]?.type === "error");
    expect(errors.length).toBeGreaterThan(0);
  });

  it("does not overwrite file when current content differs from recorded newContent", async () => {
    const postMessage = vi.fn();
    const agent = createMockAgent();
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

    // Simulate an edit summary being emitted so host records exist
    (provider as any).emitEditSummary([
      { path: "src/a.ts", oldContent: "old", newContent: "new" },
    ]);

    // Current file has been changed by human
    (vscode.workspace.fs.readFile as any).mockResolvedValue(
      new TextEncoder().encode("human changed"),
    );

    view.fireMessage({
      type: "revertEdit",
      path: "src/a.ts",
      restoreContent: "old-from-webview",
    });
    await new Promise((resolve) => setTimeout(resolve, 20));

    expect(vscode.workspace.fs.writeFile).not.toHaveBeenCalled();
    const errors = postMessage.mock.calls.filter((c) => c[0]?.type === "error");
    expect(
      errors.some((c) =>
        String(c[0].message).includes("file changed since the edit"),
      ),
    ).toBe(true);
  });
});
