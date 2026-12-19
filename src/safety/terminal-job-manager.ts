/**
 * Background shell job registry (B1) — long-running `run_terminal_cmd` processes.
 */
import { execFileSync, spawn, type ChildProcess } from "child_process";
import * as fs from "fs";
import * as path from "path";
import { randomUUID } from "crypto";
import { buildEnvForJobs, shellArgvForJob } from "./terminal-job-spawn";

export type TerminalJobStatus = "running" | "exited" | "killed";

export interface TerminalJobRecord {
  id: string;
  command: string;
  cwd: string;
  pid: number | null;
  status: TerminalJobStatus;
  exitCode: number | null;
  signal: string | null;
  startedAt: string;
  endedAt?: string;
  logPath: string;
  truncated: boolean;
  /** Optional agent hint after the job finishes (B4). */
  followUpHint?: string;
}

const TEST_COMMAND =
  /\b(npm test|pnpm test|yarn test|vitest|pytest|cargo test|go test)\b/i;

export function followUpHintForCommand(command: string): string | undefined {
  if (!TEST_COMMAND.test(command)) return undefined;
  return (
    "Background test job finished. Consider `wait_for_diagnostics` on files you edited " +
    "or `lsp_diagnostics` for a quick type-error check."
  );
}

const MAX_MEMORY_BYTES = 512 * 1024;

function killTree(
  child: ChildProcess,
  platform: NodeJS.Platform,
  signal: NodeJS.Signals,
): void {
  const pid = child.pid;
  if (!pid) return;
  if (platform === "win32") {
    try {
      execFileSync("taskkill", ["/PID", String(pid), "/T", "/F"], {
        stdio: "ignore",
      });
    } catch {
      try {
        child.kill(signal);
      } catch {
        // gone
      }
    }
    return;
  }
  try {
    process.kill(-pid, signal);
  } catch {
    try {
      child.kill(signal);
    } catch {
      // gone
    }
  }
}

function jobsDir(workspaceRoot: string): string {
  return path.join(workspaceRoot, ".champ", "jobs");
}

function persistMeta(workspaceRoot: string, job: TerminalJobRecord): void {
  const dir = jobsDir(workspaceRoot);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(
    path.join(dir, `${job.id}.json`),
    JSON.stringify(job, null, 2),
    "utf8",
  );
}

function loadMeta(
  workspaceRoot: string,
  jobId: string,
): TerminalJobRecord | null {
  const filePath = path.join(jobsDir(workspaceRoot), `${jobId}.json`);
  try {
    return JSON.parse(fs.readFileSync(filePath, "utf8")) as TerminalJobRecord;
  } catch {
    return null;
  }
}

export class TerminalJobManager {
  private readonly platform: NodeJS.Platform;
  private readonly children = new Map<string, ChildProcess>();
  /** Live metadata objects tied to spawned children (updated on close). */
  private readonly liveJobs = new Map<string, TerminalJobRecord>();
  private readonly memoryLog = new Map<
    string,
    { stdout: string; stderr: string; bytes: number }
  >();
  private readonly logStreams = new Map<string, fs.WriteStream>();

  constructor(platform: NodeJS.Platform = process.platform) {
    this.platform = platform;
  }

  list(workspaceRoot: string): TerminalJobRecord[] {
    const dir = jobsDir(workspaceRoot);
    if (!fs.existsSync(dir)) return [];
    const jobs: TerminalJobRecord[] = [];
    for (const name of fs.readdirSync(dir)) {
      if (!name.endsWith(".json")) continue;
      try {
        jobs.push(
          JSON.parse(
            fs.readFileSync(path.join(dir, name), "utf8"),
          ) as TerminalJobRecord,
        );
      } catch {
        // skip
      }
    }
    return jobs.sort((a, b) => a.startedAt.localeCompare(b.startedAt));
  }

  read(
    workspaceRoot: string,
    jobId: string,
    options?: { tailLines?: number; offsetBytes?: number },
  ): { job: TerminalJobRecord; output: string } | { error: string } {
    const job = loadMeta(workspaceRoot, jobId);
    if (!job) return { error: `Job not found: ${jobId}` };
    const mem = this.memoryLog.get(jobId);
    let fileOutput = "";
    if (fs.existsSync(job.logPath)) {
      fileOutput = fs.readFileSync(job.logPath, "utf8");
    }
    const memOutput = mem ? mem.stdout + mem.stderr : "";
    // Prefer whichever source has content — the log file is created empty and
    // WriteStream buffering can lag behind memory on Windows.
    let output = fileOutput.length >= memOutput.length ? fileOutput : memOutput;
    if (options?.offsetBytes !== undefined && options.offsetBytes >= 0) {
      output = output.slice(options.offsetBytes);
    }
    if (options?.tailLines !== undefined && options.tailLines > 0) {
      const lines = output.split("\n");
      output = lines.slice(-options.tailLines).join("\n");
    }
    return { job, output };
  }

  start(options: {
    workspaceRoot: string;
    command: string;
    cwd: string;
    jobId?: string;
    envAllowlist: string[];
    extraEnv?: Record<string, string>;
  }): TerminalJobRecord {
    const id = options.jobId?.trim() || randomUUID();
    const existing = loadMeta(options.workspaceRoot, id);
    if (existing && existing.status === "running") {
      throw new Error(`Job already running: ${id}`);
    }
    const logPath = path.join(jobsDir(options.workspaceRoot), `${id}.log`);
    fs.mkdirSync(path.dirname(logPath), { recursive: true });
    fs.writeFileSync(logPath, "", "utf8");
    const logStream = fs.createWriteStream(logPath, { flags: "a" });
    logStream.on("error", () => {
      /* ignore late writes after workspace teardown */
    });
    this.logStreams.set(id, logStream);

    const argv = shellArgvForJob(options.command, this.platform);
    const child = spawn(argv[0], argv.slice(1), {
      cwd: options.cwd,
      env: buildEnvForJobs(
        options.envAllowlist,
        options.extraEnv,
        this.platform,
      ),
      detached: this.platform !== "win32",
      stdio: ["ignore", "pipe", "pipe"],
    });

    const job: TerminalJobRecord = {
      id,
      command: options.command,
      cwd: options.cwd,
      pid: child.pid ?? null,
      status: "running",
      exitCode: null,
      signal: null,
      startedAt: new Date().toISOString(),
      logPath,
      truncated: false,
    };
    persistMeta(options.workspaceRoot, job);
    this.children.set(id, child);
    this.liveJobs.set(id, job);
    this.memoryLog.set(id, { stdout: "", stderr: "", bytes: 0 });

    const append = (stream: "stdout" | "stderr", text: string): void => {
      logStream.write(text);
      const mem = this.memoryLog.get(id)!;
      const key = stream;
      mem.bytes += text.length;
      if (mem.bytes > MAX_MEMORY_BYTES) job.truncated = true;
      if (mem[key].length < MAX_MEMORY_BYTES / 2) {
        mem[key] += text.slice(
          0,
          Math.max(0, MAX_MEMORY_BYTES / 2 - mem[key].length),
        );
      }
    };

    child.stdout?.on("data", (chunk: Buffer) =>
      append("stdout", chunk.toString()),
    );
    child.stderr?.on("data", (chunk: Buffer) =>
      append("stderr", chunk.toString()),
    );
    child.on("close", (code, signal) => {
      logStream.end();
      this.logStreams.delete(id);
      this.children.delete(id);
      this.liveJobs.delete(id);
      if (job.status !== "killed") {
        job.status = "exited";
      }
      job.exitCode = code;
      job.signal = signal;
      job.endedAt = job.endedAt ?? new Date().toISOString();
      if (job.status === "exited") {
        job.followUpHint = followUpHintForCommand(options.command);
      }
      persistMeta(options.workspaceRoot, job);
    });

    return job;
  }

  kill(
    workspaceRoot: string,
    jobId: string,
    signal: NodeJS.Signals = "SIGTERM",
  ): TerminalJobRecord | { error: string } {
    const job = loadMeta(workspaceRoot, jobId);
    if (!job) return { error: `Job not found: ${jobId}` };
    const child = this.children.get(jobId);
    if (child) {
      killTree(child, this.platform, signal);
      setTimeout(() => {
        if (this.children.has(jobId)) {
          killTree(child, this.platform, "SIGKILL");
        }
      }, 2_000).unref?.();
    } else if (job.pid && job.status === "running") {
      try {
        if (this.platform === "win32") {
          execFileSync("taskkill", ["/PID", String(job.pid), "/T", "/F"], {
            stdio: "ignore",
          });
        } else {
          process.kill(-job.pid, signal);
        }
      } catch {
        try {
          process.kill(job.pid, signal);
        } catch {
          // already gone
        }
      }
    }
    job.status = "killed";
    job.endedAt = new Date().toISOString();
    persistMeta(workspaceRoot, job);
    this.children.delete(jobId);
    this.liveJobs.delete(jobId);
    return job;
  }

  /** Stop every in-process background job (A4 / TUI exit). */
  killAllRunning(workspaceRoot: string): number {
    let count = 0;
    for (const [jobId, child] of this.children) {
      if (!child.pid) continue;
      killTree(child, this.platform, "SIGTERM");
      const job = this.liveJobs.get(jobId) ?? loadMeta(workspaceRoot, jobId);
      if (job && job.status === "running") {
        job.status = "killed";
        job.endedAt = new Date().toISOString();
        persistMeta(workspaceRoot, job);
      }
      this.children.delete(jobId);
      this.liveJobs.delete(jobId);
      count += 1;
    }
    return count;
  }

  /** Stop in-process jobs and close log handles (tests / process shutdown). */
  dispose(): void {
    for (const child of this.children.values()) {
      killTree(child, this.platform, "SIGKILL");
    }
    this.children.clear();
    this.liveJobs.clear();
    for (const stream of this.logStreams.values()) {
      try {
        stream.end();
      } catch {
        // ignore
      }
    }
    this.logStreams.clear();
  }
}

let defaultManager: TerminalJobManager | undefined;

export function getTerminalJobManager(): TerminalJobManager {
  if (!defaultManager) defaultManager = new TerminalJobManager();
  return defaultManager;
}

export function resetTerminalJobManager(): void {
  defaultManager?.dispose();
  defaultManager = undefined;
}
