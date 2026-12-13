/**
 * Isolated git worktree setup and diff/cleanup teardown for TeamRunner (#341).
 */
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

/** Capture git diff from an isolated agent worktree and clean it up. */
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
