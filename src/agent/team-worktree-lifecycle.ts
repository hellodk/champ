/**
 * Isolated git worktree setup and diff/cleanup teardown for TeamRunner (#341).
 */
import { execFile } from "child_process";
import { WorktreeManager, type WorktreeHandle } from "./delegation/safety";
import type { TeamAgentRunState } from "./team-definition";

/** Create an isolated git worktree for an agent run when enabled. */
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

/** Capture git diff from an isolated agent worktree, optionally apply it, and clean up. */
export async function teardownAgentWorktree(params: {
  handle: WorktreeHandle;
  agentId: string;
  agentState: TeamAgentRunState;
  worktreeDiffs: Record<string, string>;
  onWarn: () => void;
  workspaceRoot?: string;
  applyDiff?: boolean;
  preserveWorktree?: boolean;
}): Promise<void> {
  const {
    handle,
    agentId,
    agentState,
    worktreeDiffs,
    onWarn,
    workspaceRoot,
    applyDiff,
    preserveWorktree,
  } = params;
  let diffCaptured = false;
  let capturedDiff = "";
  try {
    const diffText = (await handle.diff()).trim();
    if (diffText) {
      capturedDiff = diffText;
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

  if (diffCaptured && applyDiff && capturedDiff && workspaceRoot) {
    try {
      await applyPatchToWorkspace(workspaceRoot, capturedDiff);
    } catch (applyErr) {
      const msg =
        applyErr instanceof Error ? applyErr.message : String(applyErr);
      agentState.validationWarnings.push(
        `Failed to apply worktree diff to workspace (worktree preserved at ${handle.path}): ${msg}`,
      );
      onWarn();
      return;
    }
  }

  if (diffCaptured && !preserveWorktree) {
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

async function applyPatchToWorkspace(
  workspaceRoot: string,
  patch: string,
): Promise<void> {
  const payload = patch.endsWith("\n") ? patch : `${patch}\n`;
  await new Promise<void>((resolve, reject) => {
    const check = execFile(
      "git",
      ["apply", "--check", "-"],
      { cwd: workspaceRoot },
      (err, _stdout, stderr) => {
        if (err) {
          reject(new Error(stderr?.trim() || err.message));
          return;
        }
        const apply = execFile(
          "git",
          ["apply", "-"],
          { cwd: workspaceRoot },
          (applyErr, _aOut, aStderr) => {
            if (applyErr) {
              reject(new Error(aStderr?.trim() || applyErr.message));
              return;
            }
            resolve();
          },
        );
        apply.stdin?.write(payload);
        apply.stdin?.end();
      },
    );
    check.stdin?.write(payload);
    check.stdin?.end();
  });
}
