/**
 * Atomic multi-hunk file edits (validate all, then apply all via staging).
 */
import * as fsp from "fs/promises";
import type { ToolExecutionContext } from "./types";
import { resolveInWorkspace } from "../utils/workspace-path";
import { formatNotFoundError } from "../utils/edit-match";

export interface FileHunk {
  path: string;
  old_content: string;
  new_content: string;
}

const MAX_EDIT_SIZE_BYTES = 10 * 1024 * 1024;

export async function applyFileHunks(
  hunks: FileHunk[],
  context: ToolExecutionContext,
  readFile: (absolutePath: string) => Promise<string>,
): Promise<
  | {
      ok: true;
      paths: string[];
      diffs: Array<{ path: string; oldContent: string; newContent: string }>;
    }
  | { ok: false; output: string }
> {
  if (!Array.isArray(hunks) || hunks.length === 0) {
    return {
      ok: false,
      output: "apply_hunks: hunks must be a non-empty array.",
    };
  }

  const current = new Map<string, string>();
  const originals = new Map<string, string>();
  const relativeByAbs = new Map<string, string>();

  const loadText = async (
    relativePath: string,
    absolutePath: string,
  ): Promise<string | { error: string }> => {
    if (current.has(absolutePath)) return current.get(absolutePath)!;
    let text: string;
    if (context.stagedEdits?.has(absolutePath)) {
      text = context.stagedEdits.getCurrent(absolutePath)!;
    } else {
      try {
        text = await readFile(absolutePath);
      } catch {
        return { error: `File not found or unreadable: ${relativePath}` };
      }
    }
    current.set(absolutePath, text);
    if (!originals.has(absolutePath)) originals.set(absolutePath, text);
    relativeByAbs.set(absolutePath, relativePath);
    return text;
  };

  for (const hunk of hunks) {
    const { path, old_content: oldContent, new_content: newContent } = hunk;
    if (typeof path !== "string" || !path.trim()) {
      return {
        ok: false,
        output: 'apply_hunks: each hunk needs a non-empty "path".',
      };
    }
    if (typeof oldContent !== "string" || typeof newContent !== "string") {
      return {
        ok: false,
        output: "apply_hunks: old_content and new_content must be strings.",
      };
    }
    if (
      Buffer.byteLength(oldContent, "utf-8") > MAX_EDIT_SIZE_BYTES ||
      Buffer.byteLength(newContent, "utf-8") > MAX_EDIT_SIZE_BYTES
    ) {
      return {
        ok: false,
        output: "Refused: hunk content exceeds the 10MB limit.",
      };
    }

    const resolved = resolveInWorkspace(context.workspaceRoot, path);
    if (!resolved) {
      return { ok: false, output: `Refused: "${path}" is outside workspace` };
    }

    const loaded = await loadText(path, resolved);
    if (typeof loaded === "object" && "error" in loaded) {
      return { ok: false, output: loaded.error };
    }
    const text = loaded;

    const firstIdx = text.indexOf(oldContent);
    if (firstIdx === -1) {
      return {
        ok: false,
        output: formatNotFoundError(path, text, oldContent),
      };
    }
    if (text.indexOf(oldContent, firstIdx + 1) !== -1) {
      return {
        ok: false,
        output: `Ambiguous match: old_content appears multiple times in ${path}.`,
      };
    }

    current.set(
      resolved,
      text.slice(0, firstIdx) +
        newContent +
        text.slice(firstIdx + oldContent.length),
    );
    relativeByAbs.set(resolved, path);
  }

  const paths: string[] = [];
  const diffs: Array<{ path: string; oldContent: string; newContent: string }> =
    [];
  for (const [absolutePath, finalText] of current) {
    const relativePath = relativeByAbs.get(absolutePath)!;
    const original = originals.get(absolutePath)!;
    if (finalText === original) continue;

    if (context.stagedEdits) {
      context.stagedEdits.stage(
        absolutePath,
        original,
        finalText,
        relativePath,
      );
    } else {
      await fsp.writeFile(absolutePath, finalText, "utf-8");
      context.editReviewTracker?.record({
        path: relativePath,
        oldContent: original,
        newContent: finalText,
      });
    }
    paths.push(relativePath);
    diffs.push({
      path: relativePath,
      oldContent: original,
      newContent: finalText,
    });
  }

  return { ok: true, paths, diffs };
}
