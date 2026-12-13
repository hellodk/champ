import { describe, expect, it } from "vitest";
import { graphemeCellWidth, stringCellWidth, stripAnsi, truncateCells } from "@/tui/display-width";
import { computeListViewport, moveListSelection } from "@/tui/list-viewport";

describe("terminal display-cell geometry (#357)", () => {
  it("measures ASCII, CJK, emoji and combining graphemes by cells", () => {
    expect(stringCellWidth("champ")).toBe(5);
    expect(stringCellWidth("界" )).toBe(2);
    expect(graphemeCellWidth("👩‍💻")).toBe(2);
    expect(stringCellWidth("e\u0301")).toBe(1);
  });
  it("strips ANSI for measurement and preserves style when truncating", () => {
    const styled = "\u001b[31m界界界\u001b[0m";
    expect(stripAnsi(styled)).toBe("界界界");
    const truncated = truncateCells(styled, 5);
    expect(stringCellWidth(truncated)).toBe(5);
    expect(truncated).toContain("\u001b[31m");
    expect(truncated).toContain("\u001b[0m");
  });
  it("never splits surrogate pairs or combining graphemes", () => {
    expect(truncateCells("A👩‍💻BC", 4)).toBe("A👩‍💻…");
    expect(truncateCells("e\u0301xyz", 2)).toBe("e\u0301…");
  });
  it("keeps chrome text within every supported terminal width", () => {
    for (const columns of [60, 80, 100, 120, 140]) {
      expect(stringCellWidth(truncateCells("workspace/界/👩‍💻-long-model-name", columns - 4))).toBeLessThanOrEqual(columns - 4);
      expect(stringCellWidth(truncateCells("provider · routing · permission · context · keyboard hints", columns - 4))).toBeLessThanOrEqual(columns - 4);
    }
    expect(stringCellWidth("🇮🇳")).toBe(2);
    expect(stringCellWidth("👨‍👩‍👧‍👦")).toBe(2);
    expect(stringCellWidth("कि")).toBeGreaterThan(0);
  });
  it("keeps the selected item visible at every supported list size", () => {
    for (const rows of [20, 28, 40]) for (const columns of [60, 80, 100, 120, 140]) {
      const v = computeListViewport(100, 73, Math.max(1, rows - 12));
      expect(v.start).toBeLessThanOrEqual(v.selectedIndex);
      expect(v.end).toBeGreaterThan(v.selectedIndex);
      expect(v.visibleCount).toBeLessThanOrEqual(rows - 12);
      expect(columns).toBeGreaterThan(0);
    }
    expect(moveListSelection(0, 4, -100)).toBe(0);
    expect(moveListSelection(3, 4, 100)).toBe(3);
  });
});
