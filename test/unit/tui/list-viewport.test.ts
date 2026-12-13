import { describe, expect, it } from "vitest";
import {
  availableListRows,
  clampListCursor,
  computeListViewport,
  moveListCursor,
  pageListCursor,
  visibleSlice,
} from "@/tui/list-viewport";

describe("list-viewport helpers (#357)", () => {
  it("computes available rows across 20, 28, and 40 row terminals", () => {
    expect(availableListRows(20, 11, 4)).toBe(9);
    expect(availableListRows(28, 11, 4)).toBe(17);
    expect(availableListRows(40, 11, 4)).toBe(29);
    expect(availableListRows(12, 11, 4)).toBe(4);
    expect(availableListRows(undefined, 11, 4)).toBe(17);
  });

  it("keeps selected row visible across Up/Down and PageUp/PageDown", () => {
    const items = Array.from({ length: 25 }, (_, i) => `item-${i}`);
    let cursor = 0;
    let vp = computeListViewport({
      totalItems: items.length,
      selectedIndex: cursor,
      availableRows: 6,
      scrollOffset: 0,
    });
    expect(vp.startIndex).toBe(0);
    expect(vp.endIndex).toBe(6);
    expect(vp.hasAbove).toBe(false);
    expect(vp.hasBelow).toBe(true);
    expect(vp.belowCount).toBe(19);

    // PageDown moves cursor by availableRows - 1 = 5
    cursor = pageListCursor(cursor, 1, 6, items.length);
    expect(cursor).toBe(5);
    vp = computeListViewport({
      totalItems: items.length,
      selectedIndex: cursor,
      availableRows: 6,
      scrollOffset: vp.scrollOffset,
    });
    expect(vp.startIndex).toBe(0);
    expect(vp.endIndex).toBe(6);

    // Move down past window end
    cursor = moveListCursor(cursor, 1, items.length);
    expect(cursor).toBe(6);
    vp = computeListViewport({
      totalItems: items.length,
      selectedIndex: cursor,
      availableRows: 6,
      scrollOffset: vp.scrollOffset,
    });
    expect(vp.startIndex).toBe(1);
    expect(vp.endIndex).toBe(7);
    expect(vp.hasAbove).toBe(true);
    expect(vp.aboveCount).toBe(1);

    const slice = visibleSlice(items, vp);
    expect(slice[slice.length - 1]).toEqual({ item: "item-6", index: 6 });

    // PageUp back
    cursor = pageListCursor(cursor, -1, 6, items.length);
    expect(cursor).toBe(1);
    vp = computeListViewport({
      totalItems: items.length,
      selectedIndex: cursor,
      availableRows: 6,
      scrollOffset: vp.scrollOffset,
    });
    expect(vp.startIndex).toBe(1);
  });

  it("handles empty lists and out-of-range cursors safely", () => {
    expect(clampListCursor(5, 0)).toBe(0);
    expect(clampListCursor(-3, 4)).toBe(0);
    expect(clampListCursor(10, 4)).toBe(3);

    const vp = computeListViewport({
      totalItems: 0,
      selectedIndex: 3,
      availableRows: 8,
    });
    expect(vp.startIndex).toBe(0);
    expect(vp.endIndex).toBe(0);
    expect(vp.hasAbove).toBe(false);
    expect(vp.hasBelow).toBe(false);
    expect(visibleSlice([], vp)).toEqual([]);
  });
});
