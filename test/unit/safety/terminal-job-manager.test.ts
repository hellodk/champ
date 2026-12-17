import { describe, expect, it, afterEach, vi } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import {
  TerminalJobManager,
  resetTerminalJobManager,
} from "@/safety/terminal-job-manager";
import { removeDirWithRetry } from "../../helpers/remove-dir-retry";

function echoHelloCommand(): string {
  return process.platform === "win32" ? "echo bg-hello" : 'echo "bg-hello"';
}

function longRunningCommand(): string {
  return process.platform === "win32"
    ? "timeout /t 30 /nobreak >nul"
    : "sleep 30";
}

describe("TerminalJobManager", () => {
  let workspace: string;
  let manager: TerminalJobManager | undefined;

  afterEach(async () => {
    manager?.dispose();
    manager = undefined;
    resetTerminalJobManager();
    await new Promise((r) => setTimeout(r, 50));
    if (workspace && fs.existsSync(workspace)) {
      await removeDirWithRetry(workspace);
    }
  });

  it("starts a background job and tails output", async () => {
    workspace = fs.mkdtempSync(path.join(os.tmpdir(), "term-job-"));
    manager = new TerminalJobManager();
    const job = manager.start({
      workspaceRoot: workspace,
      command: echoHelloCommand(),
      cwd: workspace,
      envAllowlist: ["PATH", "LANG", "LC_ALL"],
    });
    expect(job.status).toBe("running");

    await vi.waitFor(
      () => {
        const read = manager!.read(workspace, job.id);
        expect("error" in read).toBe(false);
        if ("error" in read) return;
        expect(read.output).toContain("bg-hello");
        expect(read.job.status).toBe("exited");
      },
      { timeout: 8_000, interval: 100 },
    );

    const listed = manager.list(workspace);
    expect(listed.some((j) => j.id === job.id)).toBe(true);
  }, 15_000);

  it("killAllRunning stops in-process children", async () => {
    workspace = fs.mkdtempSync(path.join(os.tmpdir(), "term-kill-all-"));
    manager = new TerminalJobManager();
    manager.start({
      workspaceRoot: workspace,
      command: longRunningCommand(),
      cwd: workspace,
      jobId: "long",
      envAllowlist: ["PATH", "LANG", "LC_ALL"],
    });
    const killed = manager.killAllRunning(workspace);
    expect(killed).toBe(1);
    await new Promise((r) => setTimeout(r, 400));
    const job = manager.list(workspace).find((j) => j.id === "long");
    expect(job?.status).toBe("killed");
  }, 10_000);
});
