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
}

export function toTuiReviewSummaries(
  entries: ReviewRecord[],
): TuiReviewSummary[] {
  return entries.map((entry) => ({
    id: entry.id,
    status: entry.status,
    files: entry.edits.length,
    summary: entry.edits.map((edit) => edit.path).join(", ") || "no edits",
    diffs: entry.edits.map((edit) => ({
      path: edit.path,
      diff:
        buildEditPreview(edit.oldContent, edit.newContent, edit.path)
          ?.content ?? "(no textual change)",
    })),
  }));
}
