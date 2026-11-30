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

function parseHooksFile(filePath: string): HookDefinition[] {
  try {
    const raw = fs.readFileSync(filePath, "utf8");
    const parsed = JSON.parse(raw) as HooksFile;
    if (!parsed || !Array.isArray(parsed.hooks)) return [];
    return parsed.hooks.filter(
      (h): h is HookDefinition =>
        !!h &&
        typeof h.command === "string" &&
        (h.event === "PreToolUse" || h.event === "PostToolUse"),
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

    let stderr = "";
    child.stderr?.on("data", (chunk: Buffer) => {
      stderr += chunk.toString();
    });

    child.on("error", (err) => {
      clearTimeout(timer);
      resolve({ blocked: `Hook failed to start: ${err.message}` });
    });

    child.on("close", (code) => {
      clearTimeout(timer);
      if (code === HOOK_DENY_EXIT) {
        const reason = stderr.trim() || "Hook denied this tool call.";
        resolve({ blocked: reason });
        return;
      }
      resolve({});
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
  for (const def of defs) {
    const result = await runHookCommand(def.command, def.args, full);
    if (result.blocked) return result;
  }
  return {};
}
