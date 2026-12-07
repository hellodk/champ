import * as path from "path";
import { MUTATING_TEAM_TOOLS } from "../cli/team-ownership";
import {
  OwnershipRegistry,
  WorktreeManager,
  type WorktreeHandle,
} from "./delegation/safety";
import type { EditReviewTracker } from "./edit-review-tracker";
import { StagedEdits } from "./staged-edits";
import type { TeamAgentRunState } from "./team-definition";

export {
  MUTATING_TEAM_TOOLS,
  OwnershipRegistry,
  StagedEdits,
  WorktreeManager,
  type WorktreeHandle,
};

const flushLocks = new Map<string, Promise<unknown>>();

/**
 * Serialize async operations under a string key using a shared lock map.
 */
export function withSerialLock<T>(
  locks: Map<string, Promise<unknown>>,
  key: string,
  fn: () => Promise<T>,
): Promise<T> {
  const previous = locks.get(key) ?? Promise.resolve();
  const run = previous.then(fn, fn);
  const stored: Promise<unknown> = run.then(
    (value) => {
      if (locks.get(key) === stored) locks.delete(key);
      return value;
    },
    (err) => {
      if (locks.get(key) === stored) locks.delete(key);
      throw err;
    },
  );
  locks.set(key, stored);
  return stored as Promise<T>;
}

/**
 * Serialize staged edit flushes per run so conflict checks are atomic.
 */
export function withFlushLock<T>(
  key: string,
  fn: () => Promise<T>,
): Promise<T> {
  return withSerialLock(flushLocks, key, fn);
}

const MUTATING_PATH_ARG_KEYS = [
  "filePath",
  "file_path",
  "path",
  "targetPath",
  "filename",
] as const;

/**
 * Resolve normalized workspace-relative (or absolute if outside workspace)
 * target file paths for mutating team tools.
 */
export function resolveMutatingToolTargets(
  toolName: string,
  args: Record<string, unknown>,
  workspaceRoot: string,
): string[] {
  if (!MUTATING_TEAM_TOOLS.has(toolName)) return [];
  for (const key of MUTATING_PATH_ARG_KEYS) {
    const raw = args[key];
    if (typeof raw === "string" && raw.trim().length > 0) {
      const resolved = path.resolve(workspaceRoot, raw.trim());
      const rel = path.relative(workspaceRoot, resolved).replace(/\\/g, "/");
      return [
        rel && !rel.startsWith("..") ? rel : resolved.replace(/\\/g, "/"),
      ];
    }
  }
  return [];
}

/**
 * Claim declared exclusive file ownership for an agent before execution.
 */
export function claimDeclaredAgentOwnership(
  ownership: OwnershipRegistry,
  agentId: string,
  declaredPaths?: readonly string[],
): { claimed: boolean; error?: string } {
  if (!declaredPaths || declaredPaths.length === 0) {
    return { claimed: false };
  }
  try {
    ownership.claim(agentId, [...declaredPaths], "exclusive");
    return { claimed: true };
  } catch (err) {
    return {
      claimed: false,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

/**
 * Claim exclusive ownership for runtime-discovered mutating tool targets.
 */
export function claimRuntimeToolTargets(
  ownership: OwnershipRegistry,
  agentId: string,
  targets: readonly string[],
): { claimed: boolean; error?: string } {
  let claimed = false;
  for (const targetPath of targets) {
    const existing = ownership.claimsFor(agentId);
    const nextPaths = existing.includes(targetPath)
      ? existing
      : [...existing, targetPath];
    try {
      ownership.claim(agentId, nextPaths, "exclusive");
      claimed = true;
    } catch (err) {
      return {
        claimed,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }
  return { claimed };
}

/**
 * Create an isolated git worktree for an agent run when enabled.
 */
export async function setupAgentWorktree(params: {
  runId: string;
  agentId: string;
  workspaceRoot?: string;
  worktreeManager?: Pick<WorktreeManager, "create">;
}): Promise<{ handle?: WorktreeHandle; error?: string }> {
  if (!params.workspaceRoot) {
    return {
      error: `Agent "${params.agentId}" requires isolated worktree execution, but workspaceRoot is not configured`,
    };
  }
  const mgr = params.worktreeManager ?? new WorktreeManager();
  const wtTaskId = `${params.runId}-${params.agentId}`.replace(
    /[^A-Za-z0-9_-]/g,
    "-",
  );
  const handle = await mgr.create(params.workspaceRoot, wtTaskId);
  return { handle };
}

/**
 * Capture git diff from an isolated agent worktree and clean it up.
 */
export async function teardownAgentWorktree(params: {
  handle: WorktreeHandle;
  agentId: string;
  agentState: TeamAgentRunState;
  worktreeDiffs: Record<string, string>;
  onWarn: () => void;
}): Promise<void> {
  const { handle, agentId, agentState, worktreeDiffs, onWarn } = params;
  let diffCaptured = false;
  try {
    const diffText = (await handle.diff()).trim();
    if (diffText) {
      agentState.worktreeDiff = diffText;
      worktreeDiffs[agentId] = diffText;
    }
    diffCaptured = true;
  } catch (diffErr) {
    const msg = diffErr instanceof Error ? diffErr.message : String(diffErr);
    agentState.validationWarnings.push(
      `Failed to capture worktree diff (worktree preserved at ${handle.path}): ${msg}`,
    );
    onWarn();
  }
  if (diffCaptured) {
    try {
      await handle.cleanup();
    } catch (cleanupErr) {
      const msg =
        cleanupErr instanceof Error ? cleanupErr.message : String(cleanupErr);
      agentState.validationWarnings.push(
        `Failed to clean up worktree at ${handle.path}: ${msg}`,
      );
      onWarn();
    }
  }
}

/**
 * Flush an agent's staged edits under a per-run serial lock and record diffs.
 */
export async function flushAgentStagedEdits(params: {
  runId: string;
  stagedEdits: StagedEdits;
  signal: AbortSignal;
  filesChanged: string[];
  editReviewTracker?: EditReviewTracker;
}): Promise<{ conflictError?: string }> {
  const { runId, stagedEdits, signal, filesChanged, editReviewTracker } =
    params;
  if (stagedEdits.size() === 0) return {};
  try {
    const flushed = await withFlushLock(runId, () => stagedEdits.flush(signal));
    for (const change of flushed) {
      if (!filesChanged.includes(change.relativePath)) {
        filesChanged.push(change.relativePath);
      }
      editReviewTracker?.record({
        path: change.relativePath,
        oldContent: change.oldContent,
        newContent: change.newContent,
      });
    }
    return {};
  } catch (flushErr) {
    stagedEdits.clear();
    return {
      conflictError:
        flushErr instanceof Error ? flushErr.message : String(flushErr),
    };
  }
}
