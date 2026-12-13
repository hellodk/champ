/**
 * Pure viewport windowing and cursor navigation helpers for scrollable TUI lists.
 *
 * Keeps the selected row visible across Up/Down/PageUp/PageDown and adapts
 * row budgets cleanly to 20/28/40-row terminals.
 */

export interface ListViewportOptions {
  totalItems: number;
  selectedIndex: number;
  availableRows: number;
  scrollOffset?: number;
}

export interface ListViewportResult {
  availableRows: number;
  selectedIndex: number;
  scrollOffset: number;
  startIndex: number;
  endIndex: number;
  hasAbove: boolean;
  hasBelow: boolean;
  aboveCount: number;
  belowCount: number;
}

const DEFAULT_TERMINAL_ROWS = 28;
const DEFAULT_MIN_LIST_ROWS = 4;

/**
 * Compute how many list rows fit on screen after subtracting header, tabs,
 * footer, and screen-specific chrome rows.
 */
export function availableListRows(
  terminalRows: number | undefined,
  reservedRows: number,
  minRows = DEFAULT_MIN_LIST_ROWS,
): number {
  const effectiveRows =
    terminalRows !== undefined &&
    Number.isFinite(terminalRows) &&
    terminalRows > 0
      ? Math.floor(terminalRows)
      : DEFAULT_TERMINAL_ROWS;
  return Math.max(minRows, effectiveRows - Math.max(0, reservedRows));
}

/** Clamp a cursor index within `[0, totalItems - 1]` (or `0` when empty). */
export function clampListCursor(index: number, totalItems: number): number {
  if (totalItems <= 0) return 0;
  return Math.max(0, Math.min(totalItems - 1, Math.floor(index)));
}

/** Move a cursor by `delta` steps, clamped to valid item bounds. */
export function moveListCursor(
  current: number,
  delta: number,
  totalItems: number,
): number {
  return clampListCursor(current + delta, totalItems);
}

/** Move a cursor by one viewport page up (-1) or down (+1). */
export function pageListCursor(
  current: number,
  direction: -1 | 1,
  availableRows: number,
  totalItems: number,
): number {
  const step = Math.max(1, Math.floor(availableRows) - 1);
  return moveListCursor(current, direction * step, totalItems);
}

/** Legacy compact viewport shape used by a few regression tests. */
export interface LegacyListViewport {
  total: number;
  rows: number;
  selectedIndex: number;
  offset: number;
  start: number;
  end: number;
  visibleCount: number;
}

function computeListViewportWindow({
  totalItems,
  selectedIndex,
  availableRows,
  scrollOffset = 0,
}: ListViewportOptions): ListViewportResult {
  const rows = Math.max(1, Math.floor(availableRows));
  if (totalItems <= 0) {
    return {
      availableRows: rows,
      selectedIndex: 0,
      scrollOffset: 0,
      startIndex: 0,
      endIndex: 0,
      hasAbove: false,
      hasBelow: false,
      aboveCount: 0,
      belowCount: 0,
    };
  }

  const clampedIndex = clampListCursor(selectedIndex, totalItems);
  const maxOffset = Math.max(0, totalItems - rows);
  let offset = Math.max(0, Math.min(maxOffset, Math.floor(scrollOffset)));

  if (clampedIndex < offset) {
    offset = clampedIndex;
  } else if (clampedIndex >= offset + rows) {
    offset = clampedIndex - rows + 1;
  }
  offset = Math.max(0, Math.min(maxOffset, offset));

  const startIndex = offset;
  const endIndex = Math.min(totalItems, startIndex + rows);
  const aboveCount = startIndex;
  const belowCount = Math.max(0, totalItems - endIndex);

  return {
    availableRows: rows,
    selectedIndex: clampedIndex,
    scrollOffset: offset,
    startIndex,
    endIndex,
    hasAbove: aboveCount > 0,
    hasBelow: belowCount > 0,
    aboveCount,
    belowCount,
  };
}

export function computeListViewport(
  options: ListViewportOptions,
): ListViewportResult;
export function computeListViewport(
  total: number,
  selectedIndex: number,
  availableRows: number,
  scrollOffset?: number,
): LegacyListViewport;
export function computeListViewport(
  totalOrOptions: number | ListViewportOptions,
  selectedIndex?: number,
  availableRows?: number,
  scrollOffset = 0,
): ListViewportResult | LegacyListViewport {
  if (typeof totalOrOptions === "object") {
    return computeListViewportWindow(totalOrOptions);
  }
  const view = computeListViewportWindow({
    totalItems: totalOrOptions,
    selectedIndex: selectedIndex ?? 0,
    availableRows: availableRows ?? 1,
    scrollOffset,
  });
  return {
    total: totalOrOptions,
    rows: view.availableRows,
    selectedIndex: view.selectedIndex,
    offset: view.scrollOffset,
    start: view.startIndex,
    end: view.endIndex,
    visibleCount: view.endIndex - view.startIndex,
  };
}

/** @deprecated Prefer `moveListCursor` — kept for older tests. */
export function moveListSelection(
  index: number,
  total: number,
  delta: number,
): number {
  return moveListCursor(index, delta, total);
}

/** Return the visible items along with their original list indices. */
export function visibleSlice<T>(
  items: readonly T[],
  viewport: ListViewportResult,
): Array<{ item: T; index: number }> {
  return items
    .slice(viewport.startIndex, viewport.endIndex)
    .map((item, offset) => ({
      item,
      index: viewport.startIndex + offset,
    }));
}
