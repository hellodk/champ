/**
 * Text-selection model for the TUI transcript (#231).
 *
 * Ink renders the Session panel with a double-bordered header (3 rows), a tab
 * row (1 row), then the panel border and title (2 rows) before transcript
 * content. Content starts one column inside the panel border and padding.
 * These constants convert terminal report coordinates into transcript line and
 * character offsets without depending on React internals.
 */

/** 1-based terminal row of the first transcript content line. */
export const TRANSCRIPT_CONTENT_START_ROW = 7;
/** 1-based terminal column of the first character of a transcript line. */
export const TRANSCRIPT_CONTENT_START_COLUMN = 3;

export interface TextPosition {
  /** Absolute index into the transcript line array. */
  line: number;
  /** 0-based character offset into that line. */
  column: number;
}

export interface TextSelection {
  anchor: TextPosition;
  head: TextPosition;
}

export interface SelectionSpan {
  before: string;
  selected: string;
  after: string;
}

export interface ScreenGeometry {
  startRow: number;
  startColumn: number;
}

const DEFAULT_GEOMETRY: ScreenGeometry = {
  startRow: TRANSCRIPT_CONTENT_START_ROW,
  startColumn: TRANSCRIPT_CONTENT_START_COLUMN,
};

/**
 * Convert a mouse report into a transcript position, or `null` when outside.
 * Callers can pass geometry measured from the last painted frame; the defaults
 * cover a terminal where the tab strip fits on one row.
 */
export function positionFromScreen(
  row: number,
  column: number,
  firstVisibleLine: number,
  visibleLineCount: number,
  geometry: ScreenGeometry = DEFAULT_GEOMETRY,
): TextPosition | null {
  const offset = row - geometry.startRow;
  if (offset < 0 || offset >= visibleLineCount) return null;
  return {
    line: firstVisibleLine + offset,
    column: Math.max(0, column - geometry.startColumn),
  };
}

export function normalizeSelection(
  selection: TextSelection | null,
): { start: TextPosition; end: TextPosition } | null {
  if (!selection) return null;
  const { anchor, head } = selection;
  const forwards =
    anchor.line < head.line ||
    (anchor.line === head.line && anchor.column <= head.column);
  return forwards ? { start: anchor, end: head } : { start: head, end: anchor };
}

export function clampPosition(
  position: TextPosition,
  lines: readonly string[],
): TextPosition {
  const line = Math.max(0, Math.min(position.line, lines.length - 1));
  const width = lines[line]?.length ?? 0;
  return {
    line,
    column: Math.max(0, Math.min(position.column, width)),
  };
}

/** Copy the selected text, preserving line breaks between transcript lines. */
export function extractSelection(
  lines: readonly string[],
  selection: TextSelection | null,
): string {
  const range = normalizeSelection(selection);
  if (!range || lines.length === 0) return "";
  const start = clampPosition(range.start, lines);
  const end = clampPosition(range.end, lines);
  const parts: string[] = [];
  for (let line = start.line; line <= end.line; line += 1) {
    const text = lines[line] ?? "";
    const from = line === start.line ? start.column : 0;
    const to = line === end.line ? end.column : text.length;
    parts.push(text.slice(from, Math.max(from, to)));
  }
  return parts.join("\n");
}

/** Split one rendered line into spans so the selected part can be inverted. */
export function splitLineSelection(
  lineIndex: number,
  text: string,
  selection: TextSelection | null,
): SelectionSpan | null {
  const range = normalizeSelection(selection);
  if (!range || lineIndex < range.start.line || lineIndex > range.end.line) {
    return null;
  }
  const from = lineIndex === range.start.line ? range.start.column : 0;
  const to = lineIndex === range.end.line ? range.end.column : text.length;
  const start = Math.max(0, Math.min(from, text.length));
  const end = Math.max(start, Math.min(to, text.length));
  return {
    before: text.slice(0, start),
    selected: text.slice(start, end),
    after: text.slice(end),
  };
}
