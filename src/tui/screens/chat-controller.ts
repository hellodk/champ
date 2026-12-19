/**
 * Pure chat/transcript controller helpers extracted from `src/tui/app.tsx` (#341).
 */
import {
  isWheelButton,
  parseTuiMouseEvents,
  wheelDelta,
} from "../mouse-selection";
import type { Palette } from "../theme";
import type { ToolRecord } from "../tool-events";
import type { TurnTranscriptLine } from "../transcript";

export const ANSI_STYLE = /\x1b\[[0-9;?]*[ -/]*[@-~]/g;

/** Plain text as painted for a transcript line, used for selection offsets. */
export function lineDisplayText(line: TurnTranscriptLine): string {
  const body =
    line.segments?.map((segment) => segment.text).join("") ?? line.text;
  switch (line.kind) {
    case "spacer":
      return " ";
    case "user_prompt":
      return `  ${body}`;
    case "user_continuation":
      return `  ${body}`;
    case "assistant_first":
      return ` ${body} `;
    case "activity_running":
      return `    ⠋ ${body}${line.meta ? `  ${line.meta}` : ""}`;
    case "activity_summary":
      return `    ${line.expanded ? "▼" : "▸"} ${body}${line.meta ? `  ${line.meta}` : ""}`;
    case "activity_highlight":
      return `    ${body}`;
    case "activity_item":
      return `    ${body}${line.meta ? ` (${line.meta})` : ""}`;
    case "activity_detail":
    case "reasoning":
      return `        ${body}`;
    case "turn_footer":
      return `    ${body}`;
    case "error":
    case "notice":
    default:
      return line.kind === "error" ? `    ! ${body}` : `    ${body}`;
  }
}

export function highlightColor(
  name: string | undefined,
  palette: Palette,
): string {
  switch (name) {
    case "keyword":
    case "selector-tag":
    case "built_in":
      return palette.highlight;
    case "string":
    case "attr":
      return palette.success;
    case "number":
    case "literal":
      return palette.warning;
    case "comment":
      return palette.muted;
    case "title":
    case "function":
      return palette.accent;
    default:
      return palette.text;
  }
}

/** Locate the transcript content origin in the last painted frame. */
export function transcriptGeometry(rows: string[]): {
  startRow: number;
  startColumn: number;
} {
  const plainRows = rows.map((row) => row.replace(ANSI_STYLE, ""));
  const title = plainRows.findIndex((row) => row.includes("│ Session"));
  if (title >= 0) {
    const border = plainRows[title]?.indexOf("│") ?? -1;
    return { startRow: title + 2, startColumn: border >= 0 ? border + 3 : 3 };
  }
  const tabIdx = plainRows.findIndex((row) => row.includes("1 Chat"));
  if (tabIdx < 0) {
    return { startRow: 3, startColumn: 3 };
  }
  return { startRow: tabIdx + 2, startColumn: 3 };
}

/**
 * Parse SGR or X10 mouse wheel escape sequences after Ink strips the leading ESC
 * and sets `meta`.
 */
export function parseMouseScrollDelta(
  input: string,
  meta: boolean,
): number | null {
  const events = parseTuiMouseEvents(input, meta);
  if (!events) return null;
  let delta = 0;
  for (const event of events) {
    if (isWheelButton(event.button)) delta += wheelDelta(event.button);
  }
  return delta;
}

const MODE_BADGE_LABELS: Record<string, string> = {
  agent: "Auto",
  ask: "Ask",
  manual: "Manual",
  plan: "Plan",
  composer: "Composer",
};

/** User-visible routing mode label (no “Agent” in the TUI chrome). */
export function formatModeBadge(mode: string): string {
  const key = mode.trim().toLowerCase();
  if (!key) return MODE_BADGE_LABELS.agent;
  return (
    MODE_BADGE_LABELS[key] ??
    key.charAt(0).toUpperCase() + key.slice(1).toLowerCase()
  );
}

export function computeChangedFilesFromToolRecords(
  toolRecords: Record<string, ToolRecord>,
  limit = 4,
): string[] {
  return Array.from(
    new Set(
      Object.values(toolRecords).flatMap((record) =>
        record.result?.fileEditDiff?.path
          ? [record.result.fileEditDiff.path]
          : [],
      ),
    ),
  ).slice(-Math.max(1, limit));
}
