/**
 * run_terminal_cmd tool: executes a shell command and captures output.
 *
 * Execution goes through an ExecutionBackend: a declared filesystem scope,
 * explicit environment allowlist, resource limits and process-tree
 * termination. The regex sandboxes remain as pre-execution filters.
 */
import * as fs from "fs";
import type { Tool, ToolResult, ToolExecutionContext } from "./types";
import { CommandSandbox } from "../safety/command-sandbox";
import { AdvancedCommandSandbox } from "../safety/advanced-command-sandbox";
import {
  createExecutionBackend,
  executionBackendOptionsFromEnv,
  executionLimitsFromEnv,
  formatIsolationPreviewTag,
  type ExecutionBackend,
} from "../safety/execution-backend";
import { PolicyEngine } from "../policy/engine";
import { terminalOutputBuffer } from "../agent/terminal-output-buffer";
import { checkGitSafety } from "../safety/git-safety";
import { safeCwd } from "../utils/safe-cwd";
import { getTerminalJobManager } from "../safety/terminal-job-manager";

const DEFAULT_TIMEOUT_MS = 30_000;
const MAX_OUTPUT_BYTES = 15_000;
const ENV_ALLOWLIST = ["PATH", "HOME", "LANG", "LC_ALL", "TMPDIR"];

const sandbox = new CommandSandbox();
let advancedSandbox: AdvancedCommandSandbox | undefined;
function getAdvancedSandbox(): AdvancedCommandSandbox {
  if (!advancedSandbox) {
    const cwd = safeCwd();
    advancedSandbox = new AdvancedCommandSandbox({
      workspacePath: cwd,
      allowedWorkspacePaths: [cwd],
    });
  }
  return advancedSandbox;
}

function getDefaultBackend(): ExecutionBackend {
  return createExecutionBackend(executionBackendOptionsFromEnv(process.env));
}

export const runTerminalTool: Tool = {
  name: "run_terminal_cmd",
  description:
    "Execute a shell command in the workspace directory. Returns stdout, stderr, and exit code.",
  parameters: {
    type: "object",
    properties: {
      command: {
        type: "string",
        description: "Shell command to execute",
      },
      timeout: {
        type: "number",
        description: "Timeout in milliseconds (default 30000)",
      },
      background: {
        type: "boolean",
        description:
          "Run without waiting for completion; returns a job id to tail with read_terminal_job.",
      },
      jobId: {
        type: "string",
        description: "Optional stable id for a background job.",
      },
      detach: {
        type: "boolean",
        description:
          "Alias for background — ignore turn abort and keep the process running.",
      },
    },
    required: ["command"],
  },
  requiresApproval: true,

  getPreview(
    args: Record<string, unknown>,
    context?: ToolExecutionContext,
  ): import("./types").ToolPreview | undefined {
    const command = args.command as string | undefined;
    if (!command) return undefined;
    const cwd =
      context?.workspaceRoot && fs.existsSync(context.workspaceRoot)
        ? context.workspaceRoot
        : (context?.workspaceRoot ?? safeCwd());
    let tag = "UNSANDBOXED — runs with full user OS permissions";
    let isIsolated = false;
    let networkRestricted = false;
    try {
      const backend = context?.executionBackend ?? getDefaultBackend();
      tag = formatIsolationPreviewTag(backend.isolation);
      isIsolated =
        backend.isolation.level === "os" && backend.isolation.verified;
      networkRestricted = backend.isolation.networkRestricted ?? isIsolated;
    } catch {
      // If CHAMP_REQUIRE_OS_ISOLATION=1 and bwrap is missing, keep conservative label.
    }
    return {
      type: "command",
      content: command,
      label: `Run terminal (${tag})`,
      category: "shell",
      cwd,
      isolation: tag,
      networkRestricted,
      ...(!isIsolated
        ? {
            warning:
              "Runs without an OS sandbox; command inherits normal user permissions and network access is not restricted.",
          }
        : {}),
    };
  },

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const command = args.command as string;
    const timeoutMs =
      (args.timeout as number | undefined) ?? DEFAULT_TIMEOUT_MS;

    const policy =
      context.policy ??
      (context.sessionPolicy
        ? new PolicyEngine({ session: context.sessionPolicy })
        : undefined);
    if (policy) {
      const evaluation = policy.evaluate(
        { kind: "shell", id: command, args },
        { headless: context.headless === true },
      );
      if (evaluation.decision === "DENY") {
        return {
          success: false,
          output: `Command denied by policy (${evaluation.source}): ${evaluation.reason}`,
        };
      }
    }

    const gitSafety = checkGitSafety(command);
    if (!gitSafety.allowed) {
      return {
        success: false,
        output: `Command blocked by git safety: ${gitSafety.reason}`,
      };
    }

    // Sandbox check first — this happens even after approval as a safety net.
    const check = sandbox.check(command);
    if (!check.allowed) {
      return {
        success: false,
        output: `Command blocked by safety sandbox: ${check.reason}`,
      };
    }

    // Defense-in-depth: advanced sandbox enforces path/allowlist restrictions
    // only when an explicit allowlist/denylist is configured, so it does not
    // block legitimate commands in the default permissive mode.
    const advanced = getAdvancedSandbox();
    if (advanced.isRestrictedMode()) {
      const advCheck = advanced.check(command);
      if (!advCheck.allowed) {
        return {
          success: false,
          output: `Command blocked by advanced sandbox: ${advCheck.reason}`,
        };
      }
    }

    // Fall back to the process cwd if the workspace root doesn't exist on disk.
    const cwd = fs.existsSync(context.workspaceRoot)
      ? context.workspaceRoot
      : safeCwd();

    const runInBackground =
      args.background === true ||
      args.detach === true ||
      (typeof args.background === "string" && args.background === "true");
    if (runInBackground) {
      try {
        const job = getTerminalJobManager().start({
          workspaceRoot: context.workspaceRoot,
          command,
          cwd,
          jobId: typeof args.jobId === "string" ? args.jobId.trim() : undefined,
          envAllowlist: ENV_ALLOWLIST,
          extraEnv: { TERM: "dumb" },
        });
        context.auditLog?.record(
          "terminal_run",
          `tool=run_terminal_cmd background=true jobId=${job.id} pid=${job.pid ?? "null"}`,
        );
        return {
          success: true,
          output: [
            `Background job started: ${job.id}`,
            `PID: ${job.pid ?? "unknown"}`,
            `Log: ${job.logPath}`,
            "Use read_terminal_job to tail output or list_terminal_jobs to inspect status.",
          ].join("\n"),
          metadata: {
            exitCode: 0,
            isolation: { backgroundJobId: job.id, pid: job.pid },
          },
        };
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        return {
          success: false,
          output: `Failed to start background job: ${message}`,
        };
      }
    }

    const result = await (
      context.executionBackend ?? getDefaultBackend()
    ).execute({
      command,
      shell: "bash",
      cwd,
      allowedPaths: [cwd],
      allowNetwork: false,
      envAllowlist: ENV_ALLOWLIST,
      env: { TERM: "dumb" },
      limits: executionLimitsFromEnv(timeoutMs, MAX_OUTPUT_BYTES),
      abortSignal: context.abortSignal,
      onOutput: (stream, text) => {
        if (stream === "stdout") context.reportProgress?.(text);
      },
    });

    const sections: string[] = [];
    if (result.stdout.trim()) sections.push(`STDOUT:\n${result.stdout}`);
    if (result.stderr.trim()) sections.push(`STDERR:\n${result.stderr}`);
    if (result.truncated) sections.push("[truncated]");
    if (result.timedOut) {
      sections.push(`Command timed out and was killed after ${timeoutMs}ms`);
    }
    sections.push(
      `Exit code: ${result.exitCode ?? (result.signal ? `signal ${result.signal}` : "unknown")}`,
    );

    // Write combined output to shared buffer so @Terminal context can read it.
    terminalOutputBuffer.write(result.output);

    const networkRestricted = result.isolation?.networkRestricted === true;
    context.auditLog?.record(
      "terminal_run",
      `tool=run_terminal_cmd isolation=${result.isolation?.level ?? "unknown"} networkRestricted=${networkRestricted} exitCode=${result.exitCode ?? "null"}`,
    );

    return {
      success: result.exitCode === 0 && !result.timedOut,
      output: sections.join("\n\n"),
      metadata: {
        ...(result.exitCode !== null && result.exitCode !== undefined
          ? { exitCode: result.exitCode }
          : {}),
        ...(result.stderr.trim() ? { stderr: result.stderr.trim() } : {}),
        isolation: result.isolation,
      },
    };
  },
};
