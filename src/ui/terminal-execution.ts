import { ToolRegistry } from "../tools/registry";
import { runTerminalTool } from "../tools/run-terminal";
import {
  createExecutionBackend,
  executionBackendOptionsFromEnv,
  type ExecutionBackend,
} from "../safety/execution-backend";
import type { ToolExecutionContext, ToolResult } from "../tools/types";

export interface TerminalExecutionDeps {
  createRegistry?: () => Pick<ToolRegistry, "register" | "execute">;
  runTerminalTool?: typeof runTerminalTool;
  createBackend?: () => ExecutionBackend;
}

export interface ExecuteTerminalCommandOptions {
  command: string;
  executionId: string;
  workspaceRoot: string;
  postChunk: (text: string, done: boolean) => void;
  requestApproval: ToolExecutionContext["requestApproval"];
  abortSignal?: AbortSignal;
  policy?: ToolExecutionContext["policy"];
  sessionPolicy?: ToolExecutionContext["sessionPolicy"];
  permissionProfile?: ToolExecutionContext["permissionProfile"];
  headless?: boolean;
}

export async function executeTerminalCommand(
  options: ExecuteTerminalCommandOptions,
  deps: TerminalExecutionDeps = {},
): Promise<ToolResult> {
  const backend = (
    deps.createBackend ??
    (() => createExecutionBackend(executionBackendOptionsFromEnv(process.env)))
  )();

  options.postChunk(
    `Execution backend: ${backend.isolation.level} (${backend.isolation.reason ?? backend.name}, verified=${backend.isolation.verified}, resourceLimits=${backend.isolation.resourceLimits})\n`,
    false,
  );

  const registry = deps.createRegistry?.() ?? new ToolRegistry();
  registry.register(deps.runTerminalTool ?? runTerminalTool);

  const context: ToolExecutionContext = {
    workspaceRoot: options.workspaceRoot,
    abortSignal: options.abortSignal ?? new AbortController().signal,
    reportProgress: (text) => options.postChunk(text, false),
    requestApproval: options.requestApproval,
    executionBackend: backend,
    policy: options.policy,
    sessionPolicy: options.sessionPolicy,
    permissionProfile: options.permissionProfile,
    headless: options.headless,
  };

  const result = await registry.execute(
    "run_terminal_cmd",
    { command: options.command, timeout: 30000 },
    context,
  );

  const exitCode = result.metadata?.exitCode;
  const finalText = result.success
    ? `\nExit code: ${exitCode ?? "unknown"}\n`
    : `${result.output ? `${result.output}\n` : ""}\nExit code: ${exitCode ?? "unknown"}\n`;
  options.postChunk(finalText, true);
  return result;
}
