/**
 * Validates command execution over SSH, output capture, timeout, and
 * sandboxing.
 *
 * The tool spawns `ssh` directly with `shell: false` and argv separation.
 * These tests mock child_process.spawn so nothing ever touches a real network.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";
import { EventEmitter } from "events";

const spawnMock = vi.fn();
const execMock = vi.fn();
vi.mock("child_process", () => ({
  spawn: (...args: unknown[]) => spawnMock(...args),
  exec: (...args: unknown[]) => execMock(...args),
}));

import {
  parseRemoteTarget,
  remoteRunTerminalTool,
} from "@/tools/remote-run-terminal";
import type { ToolExecutionContext } from "@/tools/types";

interface FakeChild {
  stdout: EventEmitter;
  stderr: EventEmitter;
  kill: ReturnType<typeof vi.fn>;
  on(event: string, cb: (...args: unknown[]) => void): void;
  emit(event: string, ...args: unknown[]): boolean;
}

function makeFakeChild(): FakeChild {
  const child = new EventEmitter() as unknown as FakeChild;
  child.stdout = new EventEmitter();
  child.stderr = new EventEmitter();
  child.kill = vi.fn();
  return child;
}

/** Install spawnMock to return `child` and capture its invocation. */
function stubSpawn(child: FakeChild): {
  cmd: string;
  args: string[];
  opts: unknown;
} {
  const captured = {
    cmd: "",
    args: [] as string[],
    opts: undefined as unknown,
  };
  spawnMock.mockImplementation((cmd: string, args: string[], opts: unknown) => {
    captured.cmd = cmd;
    captured.args = args;
    captured.opts = opts;
    return child;
  });
  return captured;
}

describe("remote run_terminal_cmd tool", () => {
  let context: ToolExecutionContext;

  beforeEach(() => {
    spawnMock.mockReset();
    execMock.mockReset();
    context = {
      workspaceRoot: "/test",
      abortSignal: new AbortController().signal,
      reportProgress: vi.fn(),
      requestApproval: vi.fn().mockResolvedValue(true),
    };
  });

  it("should have correct metadata", () => {
    expect(remoteRunTerminalTool.name).toBe("remote_run_terminal_cmd");
    expect(remoteRunTerminalTool.requiresApproval).toBe(true);
    expect(remoteRunTerminalTool.parameters.required).toContain("command");
    expect(remoteRunTerminalTool.parameters.required).toContain("remote");
  });

  it("should validate required remote target", async () => {
    const result = await remoteRunTerminalTool.execute(
      { command: 'echo "hello"', remote: "" },
      context,
    );

    expect(result.success).toBe(false);
    expect(result.output).toContain("remote");
  });

  it("should reject invalid targets, shell metacharacters, and ssh option injection", async () => {
    for (const bad of [
      "invalid-format",
      "user@host;rm -rf /",
      "user@host$(id)",
      "user@-oProxyCommand=evil",
      "-oProxyCommand=evil@host",
      "user@host name",
      "user@host:99999",
    ]) {
      expect(parseRemoteTarget(bad), bad).toBeNull();
      const result = await remoteRunTerminalTool.execute(
        { command: "ls", remote: bad },
        context,
      );
      expect(result.success, bad).toBe(false);
      expect(result.output).toContain("Invalid remote target format");
    }
    expect(spawnMock).not.toHaveBeenCalled();
    expect(execMock).not.toHaveBeenCalled();
  });

  it("should spawn ssh with shell:false and pass command substitutions verbatim in argv", async () => {
    const child = makeFakeChild();
    const captured = stubSpawn(child);
    const cmdWithSubstitution = 'echo $(hostname) "`uname -a`"';

    const p = remoteRunTerminalTool.execute(
      { command: cmdWithSubstitution, remote: "user@localhost:22" },
      context,
    );
    await new Promise((r) => setImmediate(r));
    child.emit("close", 0);

    const result = await p;
    expect(execMock).not.toHaveBeenCalled();
    expect(captured.cmd).toBe("ssh");
    expect(captured.args).toEqual([
      "-p",
      "22",
      "--",
      "user@localhost",
      cmdWithSubstitution,
    ]);
    expect(captured.opts).toMatchObject({ shell: false });
    expect(result.output).not.toContain("Invalid remote target format");
    expect(result.output).toContain("Exit code: 0");
  });

  it("should block dangerous commands via sandbox on remote", async () => {
    const result = await remoteRunTerminalTool.execute(
      {
        command: "rm -rf /",
        remote: "user@localhost:22",
      },
      context,
    );

    expect(result.success).toBe(false);
    expect(result.output).toContain("blocked");
    expect(spawnMock).not.toHaveBeenCalled();
  });

  it("should respect timeout on remote execution", async () => {
    const child = makeFakeChild();
    const captured = stubSpawn(child);

    const p = remoteRunTerminalTool.execute(
      { command: "sleep 100", remote: "user@host:22", timeout: 50 },
      context,
    );
    await new Promise((r) => setImmediate(r));

    await new Promise((r) => setTimeout(r, 90));
    expect(child.kill).toHaveBeenCalledWith("SIGKILL");
    expect(captured.opts).toMatchObject({ shell: false, timeout: 50 });
    child.emit("close", null, "SIGKILL");

    const result = await p;
    expect(result.success).toBe(false);
    expect(result.output).toContain("timed out");
  });

  it("should buffer output correctly", async () => {
    const child = makeFakeChild();
    stubSpawn(child);

    const p = remoteRunTerminalTool.execute(
      { command: "echo hello", remote: "user@host:22" },
      context,
    );
    await new Promise((r) => setImmediate(r));

    child.stdout.emit("data", Buffer.from("hello "));
    child.stdout.emit("data", Buffer.from("world\n"));
    child.stderr.emit("data", Buffer.from("a warning\n"));
    child.emit("close", 0);

    const result = await p;
    expect(result.success).toBe(true);
    expect(result.output).toContain("STDOUT:\nhello world");
    expect(result.output).toContain("STDERR:\na warning");
    expect(result.output).toContain("Exit code: 0");
  });

  it("should pass through abort signal", async () => {
    const controller = new AbortController();
    const abortContext: ToolExecutionContext = {
      ...context,
      abortSignal: controller.signal,
    };
    const child = makeFakeChild();
    stubSpawn(child);

    const p = remoteRunTerminalTool.execute(
      { command: "long-task", remote: "user@host:22" },
      abortContext,
    );
    await new Promise((r) => setImmediate(r));

    controller.abort();
    expect(child.kill).toHaveBeenCalledWith("SIGTERM");

    child.emit("close", null, "SIGTERM");
    const result = await p;
    expect(result.success).toBe(false);
    expect(result.output).toContain("signal SIGTERM");
  });
});
