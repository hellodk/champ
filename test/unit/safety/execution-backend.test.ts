/**
 * Security regression tests for the execution backend abstraction.
 *
 * Contracts:
 * - child processes never inherit the full parent environment
 * - cwd and filesystem scope are validated before spawn
 * - OS isolation is only claimed when the backend can actually provide it
 * - cancellation and timeouts kill the whole process tree
 */
import { describe, it, expect, vi } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { EventEmitter } from "events";
import {
  LocalExecutionBackend,
  BubblewrapExecutionBackend,
  createExecutionBackend,
  executionBackendOptionsFromEnv,
  formatIsolationNotice,
  formatIsolationPreviewTag,
  type ExecutionRequest,
} from "@/safety/execution-backend";

function request(overrides: Partial<ExecutionRequest> = {}): ExecutionRequest {
  return {
    argv: [process.execPath, "-e", "process.stdout.write('ok')"],
    cwd: process.cwd(),
    allowedPaths: [process.cwd()],
    allowNetwork: false,
    envAllowlist: [],
    env: {},
    limits: { timeoutMs: 5_000, maxOutputBytes: 10_000 },
    ...overrides,
  };
}

describe("LocalExecutionBackend", () => {
  it("does not inherit process.env", async () => {
    process.env.CHAMP_SECRET_CANARY = "must-not-leak";
    const backend = new LocalExecutionBackend();
    const result = await backend.execute(
      request({
        allowNetwork: true,
        envAllowlist: ["PATH"],
        argv: [
          process.execPath,
          "-e",
          "process.stdout.write(JSON.stringify(process.env))",
        ],
      }),
    );
    const env = JSON.parse(result.stdout) as Record<string, string>;
    expect(env.CHAMP_SECRET_CANARY).toBeUndefined();
    expect(env.PATH).toBeDefined();
    delete process.env.CHAMP_SECRET_CANARY;
  });

  it("rejects a cwd outside the allowed filesystem scope", async () => {
    const backend = new LocalExecutionBackend();
    const result = await backend.execute(
      request({
        cwd: path.parse(process.cwd()).root,
        allowedPaths: [process.cwd()],
      }),
    );
    expect(result.exitCode).not.toBe(0);
    expect(result.output).toMatch(/scope|allowed/i);
  });

  it("rejects dangerous environment variable names", async () => {
    const backend = new LocalExecutionBackend();
    const result = await backend.execute(
      request({ env: { LD_PRELOAD: "/tmp/evil.so" } }),
    );
    expect(result.exitCode).not.toBe(0);
    expect(result.output).toMatch(/environment/i);
  });

  it("reports no OS isolation instead of claiming a sandbox it does not have", () => {
    const backend = new LocalExecutionBackend();
    expect(backend.isolation.level).toBe("none");
    expect(backend.isolation.verified).toBe(false);
  });

  it("kills the process tree on timeout", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-tree-"));
    const marker = path.join(dir, "survived");
    const backend = new LocalExecutionBackend();
    // Node-only argv keeps this test portable: no bash or `touch` on Windows.
    // The grandchild inherits the process group (Linux) / parent (Windows) so
    // it only survives if killTree fails.
    const grandchild = `setTimeout(() => require('fs').writeFileSync(${JSON.stringify(marker)}, 'survived'), 5000)`;
    const parent =
      `require('child_process').spawn(process.execPath, ['-e', ${JSON.stringify(grandchild)}], { stdio: 'ignore' });` +
      `setInterval(() => {}, 1000);`;
    const result = await backend.execute(
      request({
        allowNetwork: true,
        argv: [process.execPath, "-e", parent],
        limits: { timeoutMs: 300, maxOutputBytes: 1000 },
      }),
    );
    expect(result.timedOut).toBe(true);
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(fs.existsSync(marker)).toBe(false);
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("kills the process tree on abortSignal cancellation", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-abort-tree-"));
    const marker = path.join(dir, "survived");
    const backend = new LocalExecutionBackend();
    const controller = new AbortController();
    const grandchild = `setTimeout(() => require('fs').writeFileSync(${JSON.stringify(marker)}, 'survived'), 5000)`;
    const parent =
      `require('child_process').spawn(process.execPath, ['-e', ${JSON.stringify(grandchild)}], { stdio: 'ignore' });` +
      `setInterval(() => {}, 1000);`;
    setTimeout(() => controller.abort(), 120);
    const result = await backend.execute(
      request({
        allowNetwork: true,
        argv: [process.execPath, "-e", parent],
        abortSignal: controller.signal,
        limits: { timeoutMs: 5000, maxOutputBytes: 1000 },
      }),
    );
    expect(result.timedOut).toBe(false);
    expect(
      result.signal === "SIGTERM" ||
        (process.platform === "win32" && result.exitCode !== 0),
    ).toBe(true);
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(fs.existsSync(marker)).toBe(false);
    fs.rmSync(dir, { recursive: true, force: true });
  });
});

describe("Windows shell fallback", () => {
  function capturingSpawn(captured: { cmd?: string; args?: string[] }) {
    return ((cmd: string, args: string[]) => {
      captured.cmd = cmd;
      captured.args = args;
      const child = new EventEmitter() as EventEmitter & {
        stdout: EventEmitter;
        stderr: EventEmitter;
        pid: number;
        kill: () => boolean;
      };
      child.stdout = new EventEmitter();
      child.stderr = new EventEmitter();
      child.pid = 1;
      child.kill = () => true;
      setImmediate(() => {
        child.stdout.emit("data", Buffer.from("ok"));
        child.emit("close", 0, null);
      });
      return child as never;
    }) as never;
  }

  it("uses bash on win32 when bash is available", async () => {
    const captured: { cmd?: string; args?: string[] } = {};
    const backend = new LocalExecutionBackend({
      platform: "win32",
      commandExists: (name) => name === "bash",
      spawn: capturingSpawn(captured),
    });
    await backend.execute(
      request({
        allowNetwork: true,
        argv: undefined,
        command: "echo hi",
        shell: "bash",
      }),
    );
    expect(captured.cmd).toBe("bash");
    expect(captured.args).toEqual(["-c", "echo hi"]);
  });

  it("falls back to powershell on win32 when bash is absent", async () => {
    const captured: { cmd?: string; args?: string[] } = {};
    const backend = new LocalExecutionBackend({
      platform: "win32",
      commandExists: (name) => name === "powershell" || name === "cmd",
      spawn: capturingSpawn(captured),
    });
    await backend.execute(
      request({
        allowNetwork: true,
        argv: undefined,
        command: "Write-Output hi",
        shell: "bash",
      }),
    );
    expect(captured.cmd).toBe("powershell");
    expect(captured.args).toEqual([
      "-NoProfile",
      "-NonInteractive",
      "-Command",
      "Write-Output hi",
    ]);
  });

  it("falls back to cmd on win32 when bash and powershell are absent", async () => {
    const captured: { cmd?: string; args?: string[] } = {};
    const backend = new LocalExecutionBackend({
      platform: "win32",
      commandExists: (name) => name === "cmd",
      spawn: capturingSpawn(captured),
    });
    await backend.execute(
      request({
        allowNetwork: true,
        argv: undefined,
        command: "echo hi",
        shell: "sh",
      }),
    );
    expect(captured.cmd).toBe("cmd");
    expect(captured.args).toEqual(["/d", "/c", "echo hi"]);
  });

  it("supports explicit powershell and cmd shells", async () => {
    const captured: { cmd?: string; args?: string[] } = {};
    const backend = new LocalExecutionBackend({
      platform: "win32",
      commandExists: () => true,
      spawn: capturingSpawn(captured),
    });
    await backend.execute(
      request({
        allowNetwork: true,
        argv: undefined,
        command: "Get-Date",
        shell: "powershell",
      }),
    );
    expect(captured.cmd).toBe("powershell");
    expect(captured.args).toEqual([
      "-NoProfile",
      "-NonInteractive",
      "-Command",
      "Get-Date",
    ]);

    await backend.execute(
      request({
        allowNetwork: true,
        argv: undefined,
        command: "dir",
        shell: "cmd",
      }),
    );
    expect(captured.cmd).toBe("cmd");
    expect(captured.args).toEqual(["/d", "/c", "dir"]);
  });

  it("does not fall back to powershell on linux when bash is requested", async () => {
    const captured: { cmd?: string; args?: string[] } = {};
    const backend = new LocalExecutionBackend({
      platform: "linux",
      commandExists: (name) => name === "powershell",
      spawn: capturingSpawn(captured),
    });
    await backend.execute(
      request({
        allowNetwork: true,
        argv: undefined,
        command: "echo hi",
        shell: "bash",
      }),
    );
    expect(captured.cmd).toBe("bash");
    expect(captured.args).toEqual(["-c", "echo hi"]);
  });

  it("rejects unsupported shell values", async () => {
    const backend = new LocalExecutionBackend({ platform: "win32" });
    const result = await backend.execute(
      request({
        argv: undefined,
        command: "echo hi",
        shell: "zsh" as never,
      }),
    );
    expect(result.exitCode).not.toBe(0);
    expect(result.output).toMatch(/unsupported shell/i);
  });
});

describe("BubblewrapExecutionBackend", () => {
  it("only advertises OS isolation after a successful bwrap probe", () => {
    const unavailable = new BubblewrapExecutionBackend({
      platform: "linux",
      commandExists: () => false,
      probeVersion: () => null,
    });
    expect(unavailable.isolation.level).toBe("none");
    expect(unavailable.isolation.verified).toBe(false);

    const available = new BubblewrapExecutionBackend({
      platform: "linux",
      commandExists: () => true,
      probeVersion: () => "bubblewrap 0.8.0",
    });
    expect(available.isolation.level).toBe("os");
    expect(available.isolation.verified).toBe(true);
  });

  it("fails closed from the fleet env when OS isolation is required but missing", () => {
    const opts = executionBackendOptionsFromEnv({
      CHAMP_REQUIRE_OS_ISOLATION: "1",
    });
    expect(opts.requireIsolation).toBe("os");
    expect(() =>
      createExecutionBackend({
        ...opts,
        platform: "linux",
        commandExists: () => false,
        probeVersion: () => "",
      }),
    ).toThrow(/OS isolation required but unavailable/);

    expect(
      executionBackendOptionsFromEnv({ CHAMP_REQUIRE_OS_ISOLATION: "0" })
        .requireIsolation,
    ).toBe("none");
  });

  it("passes unshare, env reset, and workspace-only binds when isolated", async () => {
    const captured: { args?: string[]; opts?: Record<string, unknown> } = {};
    const backend = new BubblewrapExecutionBackend({
      platform: "linux",
      commandExists: () => true,
      probeVersion: () => "bubblewrap 0.8.0",
      spawn: ((cmd: string, args: string[], opts: unknown) => {
        captured.args = args;
        captured.opts = opts as Record<string, unknown>;
        const child = new EventEmitter() as EventEmitter & {
          stdout: EventEmitter;
          stderr: EventEmitter;
          pid: number;
          kill: () => boolean;
        };
        child.stdout = new EventEmitter();
        child.stderr = new EventEmitter();
        child.pid = 1;
        child.kill = () => true;
        setImmediate(() => {
          child.stdout.emit("data", Buffer.from("ok"));
          child.emit("close", 0, null);
        });
        return child as never;
      }) as never,
    });
    await backend.execute(
      request({
        cwd: process.cwd(),
        allowedPaths: [process.cwd()],
        envAllowlist: ["PATH"],
      }),
    );
    const args = captured.args ?? [];
    expect(args).toContain("--unshare-all");
    expect(args).toContain("--unsetenv");
    expect(args).toContain("--die-with-parent");
    expect(args).not.toContain("--share-net");
    expect(args).toContain(process.cwd());
    expect(captured.opts?.env).toEqual({});
  });

  it("allows allowNetwork: false when requireIsolation is 'os' and bubblewrap is available", async () => {
    const captured: { args?: string[] } = {};
    const backend = createExecutionBackend({
      ...executionBackendOptionsFromEnv({ CHAMP_REQUIRE_OS_ISOLATION: "1" }),
      platform: "linux",
      commandExists: () => true,
      probeVersion: () => "bubblewrap 0.8.0",
      spawn: ((_cmd: string, args: string[]) => {
        captured.args = args;
        const child = new EventEmitter() as EventEmitter & {
          stdout: EventEmitter;
          stderr: EventEmitter;
          pid: number;
          kill: () => boolean;
        };
        child.stdout = new EventEmitter();
        child.stderr = new EventEmitter();
        child.pid = 1;
        child.kill = () => true;
        setImmediate(() => {
          child.stdout.emit("data", Buffer.from("ok"));
          child.emit("close", 0, null);
        });
        return child as never;
      }) as never,
    });

    const result = await backend.execute(request({ allowNetwork: false }));
    expect(result.exitCode).toBe(0);
    expect(result.isolation.level).toBe("os");
    expect(captured.args).toContain("--unshare-all");
    expect(captured.args).not.toContain("--share-net");
  });

  it("reports an unmistakable unsandboxed warning vs OS sandbox notice", () => {
    const local = new LocalExecutionBackend();
    expect(formatIsolationNotice(local.isolation, local.name)).toContain(
      "UNSANDBOXED",
    );
    expect(formatIsolationNotice(local.isolation, local.name)).toContain(
      "normal user OS permissions",
    );
    expect(formatIsolationPreviewTag(local.isolation)).toContain("UNSANDBOXED");

    const bwrap = new BubblewrapExecutionBackend({
      platform: "linux",
      commandExists: () => true,
      probeVersion: () => "bubblewrap 0.8.0",
    });
    expect(formatIsolationNotice(bwrap.isolation, bwrap.name)).toContain(
      "OS sandbox active",
    );
    expect(formatIsolationPreviewTag(bwrap.isolation)).toBe("OS sandboxed");
  });

  it("refuses network access by default even when isolation is unavailable", async () => {
    const backend = new BubblewrapExecutionBackend({
      platform: "linux",
      commandExists: () => false,
      probeVersion: () => null,
    });
    const result = await backend.execute(request());
    expect(result.exitCode).not.toBe(0);
    expect(result.output).toMatch(/isolation|unavailable/i);
  });
});

describe("execution resource limits", () => {
  const fakeChild = (captured: { cmd?: string; args?: string[] }) => {
    const child = new EventEmitter() as EventEmitter & {
      stdout: EventEmitter;
      stderr: EventEmitter;
      pid: number;
      kill: () => boolean;
    };
    child.stdout = new EventEmitter();
    child.stderr = new EventEmitter();
    child.pid = 1;
    child.kill = () => true;
    setImmediate(() => {
      child.stdout.emit("data", Buffer.from("ok"));
      child.emit("close", 0, null);
    });
    void captured;
    return child as never;
  };

  it("rejects memory/CPU/file limits that cannot be enforced", async () => {
    const spawn = vi.fn();
    const backend = new LocalExecutionBackend({
      platform: "linux",
      commandExists: () => false,
      spawn: spawn as never,
    });
    const result = await backend.execute(
      request({
        allowNetwork: true,
        limits: { timeoutMs: 5_000, maxOutputBytes: 10_000, memoryMb: 256 },
      }),
    );
    expect(result.exitCode).not.toBe(0);
    expect(result.output).toMatch(/resource limit|prlimit/i);
    expect(spawn).not.toHaveBeenCalled();
  });

  it("wraps a local command with prlimit when resource limits are available", async () => {
    const captured: { cmd?: string; args?: string[] } = {};
    const backend = new LocalExecutionBackend({
      platform: "linux",
      commandExists: () => true,
      spawn: ((cmd: string, args: string[]) => {
        captured.cmd = cmd;
        captured.args = args;
        return fakeChild(captured);
      }) as never,
    });
    await backend.execute(
      request({
        allowNetwork: true,
        limits: {
          timeoutMs: 5_000,
          maxOutputBytes: 10_000,
          memoryMb: 256,
          cpuSeconds: 3,
          fileSizeMb: 8,
        },
      }),
    );
    expect(captured.cmd).toBe("prlimit");
    expect(captured.args).toContain("--as=268435456");
    expect(captured.args).toContain("--cpu=3");
    expect(captured.args).toContain("--fsize=16384");
    expect(captured.args).toContain("--");
  });

  it("wraps bubblewrap itself so resource limits cover the whole sandbox", async () => {
    const captured: { cmd?: string; args?: string[] } = {};
    const backend = new BubblewrapExecutionBackend({
      platform: "linux",
      commandExists: () => true,
      probeVersion: () => "bubblewrap 0.8.0",
      spawn: ((cmd: string, args: string[]) => {
        captured.cmd = cmd;
        captured.args = args;
        return fakeChild(captured);
      }) as never,
    });
    await backend.execute(
      request({
        limits: { timeoutMs: 5_000, maxOutputBytes: 10_000, memoryMb: 128 },
      }),
    );
    expect(captured.cmd).toBe("prlimit");
    expect(captured.args).toContain("bwrap");
    expect(captured.args).toContain("--unshare-all");
  });

  it("rejects invalid resource limit values", async () => {
    const backend = new LocalExecutionBackend({
      platform: "linux",
      commandExists: () => true,
    });
    const result = await backend.execute(
      request({
        limits: { timeoutMs: 5_000, maxOutputBytes: 10_000, memoryMb: -1 },
      }),
    );
    expect(result.exitCode).not.toBe(0);
    expect(result.output).toMatch(/memory limit|resource limit/i);
  });
});

describe("createExecutionBackend", () => {
  it("does not silently downgrade when OS isolation is required", () => {
    expect(() =>
      createExecutionBackend({
        requireIsolation: "os",
        platform: "linux",
        commandExists: () => false,
        probeVersion: () => null,
      }),
    ).toThrow(/isolation/i);
  });

  it("returns the explicitly non-isolated backend when isolation is optional", () => {
    const backend = createExecutionBackend({
      requireIsolation: "none",
      platform: "linux",
      commandExists: () => false,
      probeVersion: () => null,
    });
    expect(backend.isolation.level).toBe("none");
    expect(backend.isolation.networkRestricted).toBe(false);
  });

  it("fails closed before spawn when allowNetwork=false falls back to local backend (#346)", async () => {
    const spawnSpy = vi.fn();
    const backend = createExecutionBackend({
      platform: "linux",
      commandExists: () => false,
      probeVersion: () => null,
      spawn: spawnSpy as never,
    });

    const result = await backend.execute(request({ allowNetwork: false }));
    expect(result.exitCode).not.toBe(0);
    expect(result.output).toMatch(/allowNetwork:\s*false/i);
    expect(result.isolation.level).toBe("none");
    expect(result.isolation.networkRestricted).toBe(false);
    expect(spawnSpy).not.toHaveBeenCalled();
  });

  it("allows allowNetwork=true on local fallback while reporting unsandboxed status (#346)", async () => {
    const spawnSpy = vi.fn((_cmd: string, _args: readonly string[]) => {
      const child = new EventEmitter() as EventEmitter & {
        stdout: EventEmitter;
        stderr: EventEmitter;
        pid: number;
        kill: () => boolean;
      };
      child.stdout = new EventEmitter();
      child.stderr = new EventEmitter();
      child.pid = 42;
      child.kill = () => true;
      setImmediate(() => {
        child.stdout.emit("data", Buffer.from("ok"));
        child.emit("close", 0, null);
      });
      return child as never;
    });

    const backend = createExecutionBackend({
      platform: "linux",
      commandExists: () => false,
      probeVersion: () => null,
      spawn: spawnSpy as never,
    });

    const result = await backend.execute(request({ allowNetwork: true }));
    expect(result.exitCode).toBe(0);
    expect(result.isolation.level).toBe("none");
    expect(result.isolation.networkRestricted).toBe(false);
    expect(spawnSpy).toHaveBeenCalledTimes(1);
  });

  it("permits allowNetwork=false on local fallback only with explicit CHAMP_ALLOW_UNSANDBOXED_NETWORK=1 opt-in (#346)", async () => {
    const spawnSpy = vi.fn((_cmd: string, _args: readonly string[]) => {
      const child = new EventEmitter() as EventEmitter & {
        stdout: EventEmitter;
        stderr: EventEmitter;
        pid: number;
        kill: () => boolean;
      };
      child.stdout = new EventEmitter();
      child.stderr = new EventEmitter();
      child.pid = 43;
      child.kill = () => true;
      setImmediate(() => {
        child.stdout.emit("data", Buffer.from("ok"));
        child.emit("close", 0, null);
      });
      return child as never;
    });

    const opts = executionBackendOptionsFromEnv({
      CHAMP_ALLOW_UNSANDBOXED_NETWORK: "1",
    });
    expect(opts.allowUnsandboxedNetworkFallback).toBe(true);

    const backend = createExecutionBackend({
      ...opts,
      platform: "linux",
      commandExists: () => false,
      probeVersion: () => null,
      spawn: spawnSpy as never,
    });

    const result = await backend.execute(request({ allowNetwork: false }));
    expect(result.exitCode).toBe(0);
    expect(result.isolation.level).toBe("none");
    expect(result.isolation.networkRestricted).toBe(false);
    expect(spawnSpy).toHaveBeenCalledTimes(1);
  });
});
