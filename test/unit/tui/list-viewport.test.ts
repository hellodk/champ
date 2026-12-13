import { describe, expect, it } from "vitest";
import { computeListViewport, moveListSelection } from "@/tui/list-viewport";

describe("secondary list viewport contract (#357)", () => {
  it("keeps the selection visible at top, middle and bottom for different viewport sizes", () => {
    for (const rows of [8, 16, 28]) {
      for (const selected of [0, 1, 7, 8, 50, 98, 99]) {
        const view = computeListViewport(100, selected, rows, 0);
        expect(view.start).toBeLessThanOrEqual(selected);
        expect(view.end).toBeGreaterThan(selected);
        expect(view.visibleCount).toBeLessThanOrEqual(rows);
      }
    }
    expect(computeListViewport(0, 0, 8)).toMatchObject({ start: 0, end: 0, visibleCount: 0 });
  });
  it("clamps invalid selection, offsets and page movement", () => {
    expect(computeListViewport(5, 99, 2, 99)).toMatchObject({ selectedIndex: 4, start: 3, end: 5 });
    expect(computeListViewport(5, -99, 2, -99)).toMatchObject({ selectedIndex: 0, start: 0, end: 2 });
    expect(moveListSelection(2, 0, 1)).toBe(0);
    expect(moveListSelection(2, 5, 100)).toBe(4);
  });
});
