/**
 * Operator hooks: external commands that can tighten (never loosen) tool execution.
 */
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import type {
  HookDefinition,
  HookEvent,
  HookPayload,
  HookRunResult,
  HooksFile,
} from "./types";

const HOOK_TIMEOUT_MS = 5_000;
const HOOK_DENY_EXIT = 2;

const VALID_HOOK_EVENTS = new Set<HookEvent>([
  "PreToolUse",
  "PostToolUse",
  "SessionStart",
  "UserPromptSubmit",
  "Stop",
]);

function parseHooksFile(filePath: string): HookDefinition[] {
  try {
    const raw = fs.readFileSync(filePath, "utf8");
    const parsed = JSON.parse(raw) as HooksFile;
    if (!parsed || !Array.isArray(parsed.hooks)) return [];
    return parsed.hooks.filter(
      (h): h is HookDefinition =>
        !!h && typeof h.command === "string" && VALID_HOOK_EVENTS.has(h.event),
    );
  } catch {
    return [];
  }
}

export function loadHookDefinitions(workspaceRoot: string): HookDefinition[] {
  const home = process.env.HOME ?? process.env.USERPROFILE ?? "";
  const userFile = path.join(home, ".champ", "hooks.json");
  const projectFile = path.join(workspaceRoot, ".champ", "hooks.json");
  return [...parseHooksFile(userFile), ...parseHooksFile(projectFile)];
}

function parseHookStdout(stdout: string): Partial<HookRunResult> {
  const trimmed = stdout.trim();
  if (!trimmed.startsWith("{")) return {};
  try {
    const parsed = JSON.parse(trimmed) as {
      blocked?: unknown;
      additionalContext?: unknown;
      updatedArgs?: unknown;
    };
    if (!parsed || typeof parsed !== "object") return {};
    return {
      ...(typeof parsed.blocked === "string" && parsed.blocked.trim()
        ? { blocked: parsed.blocked.trim() }
        : {}),
      ...(typeof parsed.additionalContext === "string" &&
      parsed.additionalContext.trim()
        ? { additionalContext: parsed.additionalContext.trim() }
        : {}),
      ...(parsed.updatedArgs &&
      typeof parsed.updatedArgs === "object" &&
      !Array.isArray(parsed.updatedArgs)
        ? { updatedArgs: parsed.updatedArgs as Record<string, unknown> }
        : {}),
    };
  } catch {
    return {};
  }
}

function runHookCommand(
  command: string,
  args: string[] | undefined,
  payload: HookPayload,
): Promise<HookRunResult> {
  return new Promise((resolve) => {
    const child = spawn(command, args ?? [], {
      stdio: ["pipe", "pipe", "pipe"],
      env: process.env,
    });

    const timer = setTimeout(() => {
      child.kill("SIGTERM");
      resolve({ blocked: `Hook timed out after ${HOOK_TIMEOUT_MS}ms` });
    }, HOOK_TIMEOUT_MS);

    let stdout = "";
    let stderr = "";
    child.stdout?.on("data", (chunk: Buffer) => {
      stdout += chunk.toString();
    });
    child.stderr?.on("data", (chunk: Buffer) => {
      stderr += chunk.toString();
    });

    child.on("error", (err) => {
      clearTimeout(timer);
      resolve({ blocked: `Hook failed to start: ${err.message}` });
    });

    child.on("close", (code) => {
      clearTimeout(timer);
      const parsed = parseHookStdout(stdout);
      if (code === HOOK_DENY_EXIT) {
        const reason =
          parsed.blocked || stderr.trim() || "Hook denied this tool call.";
        resolve({ blocked: reason });
        return;
      }
      resolve(parsed);
    });

    child.stdin?.on("error", () => undefined);
    try {
      child.stdin?.write(JSON.stringify(payload));
      child.stdin?.end();
    } catch {
      // Hook exited before reading stdin — stderr/exit code still apply.
    }
  });
}

export async function runHooks(
  event: HookEvent,
  payload: Omit<HookPayload, "event">,
  workspaceRoot: string,
): Promise<HookRunResult> {
  const defs = loadHookDefinitions(workspaceRoot).filter(
    (d) => d.event === event,
  );
  const full: HookPayload = { ...payload, event };
  const contexts: string[] = [];
  let updatedArgs: Record<string, unknown> | undefined;
  for (const def of defs) {
    const result = await runHookCommand(def.command, def.args, {
      ...full,
      args: updatedArgs ? { ...full.args, ...updatedArgs } : full.args,
    });
    if (result.blocked) return result;
    if (result.additionalContext) contexts.push(result.additionalContext);
    if (result.updatedArgs) {
      updatedArgs = { ...(updatedArgs ?? {}), ...result.updatedArgs };
    }
  }
  return {
    ...(contexts.length > 0 ? { additionalContext: contexts.join("\n") } : {}),
    ...(updatedArgs ? { updatedArgs } : {}),
  };
}
