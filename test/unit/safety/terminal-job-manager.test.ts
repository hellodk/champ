import { describe, expect, it, afterEach } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import {
  TerminalJobManager,
  resetTerminalJobManager,
} from "@/safety/terminal-job-manager";
import { removeDirWithRetry } from "../../helpers/remove-dir-retry";

describe("TerminalJobManager", () => {
  let workspace: string;

  afterEach(async () => {
    resetTerminalJobManager();
    if (workspace && fs.existsSync(workspace)) {
      await removeDirWithRetry(workspace);
    }
  });

  it("starts a background job and tails output", async () => {
    workspace = fs.mkdtempSync(path.join(os.tmpdir(), "term-job-"));
    const manager = new TerminalJobManager();
    const job = manager.start({
      workspaceRoot: workspace,
      command: 'echo "bg-hello"',
      cwd: workspace,
      envAllowlist: ["PATH", "LANG", "LC_ALL"],
    });
    expect(job.status).toBe("running");
    await new Promise((r) => setTimeout(r, 800));
    const read = manager.read(workspace, job.id);
    expect("error" in read).toBe(false);
    if (!("error" in read)) {
      expect(read.output).toContain("bg-hello");
      expect(read.job.status).toBe("exited");
    }
    const listed = manager.list(workspace);
    expect(listed.some((j) => j.id === job.id)).toBe(true);
  }, 10_000);

  it("killAllRunning stops in-process children", async () => {
    workspace = fs.mkdtempSync(path.join(os.tmpdir(), "term-kill-all-"));
    const manager = new TerminalJobManager();
    manager.start({
      workspaceRoot: workspace,
      command: "sleep 30",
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
