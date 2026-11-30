/**
 * Optional `champ --commit`: stage only agent-touched paths and create one commit.
 */
import { GitUtils } from "../tools/git/git-utils";

const MAX_MESSAGE_CHARS = 240;

export async function commitAgentChanges(
  workspaceRoot: string,
  paths: string[],
  userTask: string,
): Promise<{ ok: true; hash: string } | { ok: false; reason: string }> {
  const unique = [...new Set(paths.map((p) => p.trim()).filter(Boolean))];
  if (unique.length === 0) {
    return { ok: false, reason: "no agent-modified files to commit" };
  }

  try {
    const staged = await GitUtils.stageFiles(workspaceRoot, unique);
    if (!staged) {
      return { ok: false, reason: "failed to stage agent-modified files" };
    }
    const message =
      userTask.trim().slice(0, MAX_MESSAGE_CHARS) || "champ: automated commit";
    const hash = await GitUtils.createCommit(workspaceRoot, message);
    return { ok: true, hash };
  } catch (err) {
    const reason = err instanceof Error ? err.message : String(err);
    return { ok: false, reason };
  }
}
