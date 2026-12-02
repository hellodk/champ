/**
 * Review rows for the TUI. The store keeps full before/after text; the screen
 * needs the same capped hunk preview the approval dialog already builds.
 */
import { buildEditPreview } from "../utils/edit-match";
import type { TuiReviewSummary } from "./runtime";

export interface ReviewEdit {
  path: string;
  oldContent: string;
  newContent: string;
}

export interface ReviewRecord {
  id: string;
  status: string;
  edits: ReviewEdit[];
  conflictReasons?: Record<string, string>;
}

export function toTuiReviewSummaries(
  entries: ReviewRecord[],
): TuiReviewSummary[] {
  return entries.map((entry) => ({
    id: entry.id,
    status: entry.status,
    files: entry.edits.length,
    summary: entry.edits.map((edit) => edit.path).join(", ") || "no edits",
    ...(entry.conflictReasons && Object.keys(entry.conflictReasons).length > 0
      ? { conflictReasons: entry.conflictReasons }
      : {}),
    diffs: entry.edits.map((edit) => ({
      path: edit.path,
      diff:
        buildEditPreview(edit.oldContent, edit.newContent, edit.path)
          ?.content ?? "(no textual change)",
    })),
  }));
}
