/**
 * Tools for background shell jobs (B1).
 */
import type { Tool, ToolExecutionContext, ToolResult } from "./types";
import { getTerminalJobManager } from "../safety/terminal-job-manager";

function formatJobLine(job: {
  id: string;
  status: string;
  command: string;
  pid: number | null;
  startedAt: string;
}): string {
  return `- ${job.id} [${job.status}] pid=${job.pid ?? "—"} started=${job.startedAt}\n  ${job.command}`;
}

export const listTerminalJobsTool: Tool = {
  name: "list_terminal_jobs",
  description:
    "List background shell jobs started with run_terminal_cmd (background: true) in this workspace.",
  parameters: { type: "object", properties: {}, required: [] },
  requiresApproval: false,
  async execute(
    _args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const jobs = getTerminalJobManager().list(context.workspaceRoot);
    if (jobs.length === 0) {
      return { success: true, output: "No background terminal jobs." };
    }
    return {
      success: true,
      output: `Jobs (${jobs.length}):\n${jobs.map(formatJobLine).join("\n")}`,
    };
  },
};

export const readTerminalJobTool: Tool = {
  name: "read_terminal_job",
  description:
    "Read stdout/stderr log output for a background terminal job by id.",
  parameters: {
    type: "object",
    properties: {
      jobId: {
        type: "string",
        description: "Job id returned by run_terminal_cmd.",
      },
      tailLines: {
        type: "number",
        description: "Return only the last N lines (optional).",
      },
      offsetBytes: {
        type: "number",
        description:
          "Skip the first N bytes of combined log output (optional).",
      },
    },
    required: ["jobId"],
  },
  requiresApproval: false,
  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const jobId = String(args.jobId ?? "").trim();
    if (!jobId) {
      return { success: false, output: "jobId is required" };
    }
    const tailLines =
      typeof args.tailLines === "number" ? args.tailLines : undefined;
    const offsetBytes =
      typeof args.offsetBytes === "number" ? args.offsetBytes : undefined;
    const result = getTerminalJobManager().read(context.workspaceRoot, jobId, {
      tailLines,
      offsetBytes,
    });
    if ("error" in result) {
      return { success: false, output: result.error };
    }
    const { job, output } = result;
    const header = `Job ${job.id} [${job.status}] exit=${job.exitCode ?? "—"} truncated=${job.truncated}`;
    const hint = job.followUpHint ? `\n\n${job.followUpHint}` : "";
    return {
      success: true,
      output: output.trim()
        ? `${header}\n\n${output}${hint}`
        : `${header}\n\n(no output yet)${hint}`,
    };
  },
};

export const killTerminalJobTool: Tool = {
  name: "kill_terminal_job",
  description:
    "Stop a background terminal job (SIGTERM, then SIGKILL). Does not remove job metadata.",
  parameters: {
    type: "object",
    properties: {
      jobId: { type: "string", description: "Job id to stop." },
    },
    required: ["jobId"],
  },
  requiresApproval: true,
  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const jobId = String(args.jobId ?? "").trim();
    if (!jobId) {
      return { success: false, output: "jobId is required" };
    }
    const result = getTerminalJobManager().kill(context.workspaceRoot, jobId);
    if ("error" in result) {
      return { success: false, output: result.error };
    }
    return {
      success: true,
      output: `Job ${result.id} marked killed (was pid=${result.pid ?? "—"}).`,
    };
  },
};

export const terminalJobTools: Tool[] = [
  listTerminalJobsTool,
  readTerminalJobTool,
  killTerminalJobTool,
];
