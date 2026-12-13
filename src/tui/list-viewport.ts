/** Shared viewport geometry for cursor-driven TUI lists. */
export interface ListViewport {
  total: number;
  rows: number;
  selectedIndex: number;
  offset: number;
  start: number;
  end: number;
  visibleCount: number;
}

export function computeListViewport(
  total: number,
  selectedIndex: number,
  availableRows: number,
  requestedOffset = 0,
): ListViewport {
  const count = Math.max(0, Math.floor(Number.isFinite(total) ? total : 0));
  const rows = Math.max(1, Math.floor(Number.isFinite(availableRows) ? availableRows : 1));
  const selected = count === 0 ? 0 : Math.min(count - 1, Math.max(0, Math.floor(selectedIndex)));
  const maxOffset = Math.max(0, count - rows);
  let offset = Math.min(maxOffset, Math.max(0, Math.floor(requestedOffset)));
  if (selected < offset) offset = selected;
  if (selected >= offset + rows) offset = selected - rows + 1;
  const start = Math.min(maxOffset, Math.max(0, offset));
  const end = Math.min(count, start + rows);
  return { total: count, rows, selectedIndex: selected, offset: start, start, end, visibleCount: end - start };
}

export function moveListSelection(index: number, total: number, delta: number): number {
  if (total <= 0) return 0;
  return Math.min(total - 1, Math.max(0, Math.floor(index) + Math.trunc(delta)));
}
