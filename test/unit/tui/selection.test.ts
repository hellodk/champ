import { describe, expect, it } from "vitest";
import {
  clampPosition,
  extractSelection,
  normalizeSelection,
  positionFromScreen,
  splitLineSelection,
  TRANSCRIPT_CONTENT_START_COLUMN,
  TRANSCRIPT_CONTENT_START_ROW,
  type TextSelection,
} from "@/tui/selection";

describe("TUI transcript text selection", () => {
  it("maps terminal coordinates to transcript line and character offsets", () => {
    expect(TRANSCRIPT_CONTENT_START_ROW).toBe(7);
    expect(TRANSCRIPT_CONTENT_START_COLUMN).toBe(3);
    expect(positionFromScreen(7, 3, 0, 4)).toEqual({ line: 0, column: 0 });
    expect(positionFromScreen(8, 5, 10, 4)).toEqual({ line: 11, column: 2 });
    // Clicks on the panel border/title or past the last visible line are outside.
    expect(positionFromScreen(6, 5, 0, 4)).toBeNull();
    expect(positionFromScreen(11, 5, 0, 4)).toBeNull();
    // Columns left of the content area clamp to the start of the line.
    expect(positionFromScreen(7, 1, 0, 4)).toEqual({ line: 0, column: 0 });
  });

  it("normalizes a backwards selection into start and end", () => {
    const backwards: TextSelection = {
      anchor: { line: 2, column: 4 },
      head: { line: 0, column: 1 },
    };
    expect(normalizeSelection(backwards)).toEqual({
      start: { line: 0, column: 1 },
      end: { line: 2, column: 4 },
    });
    expect(normalizeSelection(null)).toBeNull();
  });

  it("clamps positions to the available lines", () => {
    expect(clampPosition({ line: 9, column: 99 }, ["ab", "cde"])).toEqual({
      line: 1,
      column: 3,
    });
  });

  it("extracts single-line and multi-line selections", () => {
    const lines = ["alpha", "beta", "gamma"];
    expect(
      extractSelection(lines, {
        anchor: { line: 0, column: 1 },
        head: { line: 0, column: 4 },
      }),
    ).toBe("lph");
    expect(
      extractSelection(lines, {
        anchor: { line: 0, column: 1 },
        head: { line: 2, column: 3 },
      }),
    ).toBe("lpha\nbeta\ngam");
    // Reversed drags produce the same text.
    expect(
      extractSelection(lines, {
        anchor: { line: 2, column: 3 },
        head: { line: 0, column: 1 },
      }),
    ).toBe("lpha\nbeta\ngam");
    expect(extractSelection(lines, null)).toBe("");
  });

  it("splits a line into unselected/selected spans for highlighting", () => {
    const selection: TextSelection = {
      anchor: { line: 0, column: 1 },
      head: { line: 1, column: 2 },
    };
    expect(splitLineSelection(0, "alpha", selection)).toEqual({
      before: "a",
      selected: "lpha",
      after: "",
    });
    expect(splitLineSelection(1, "beta", selection)).toEqual({
      before: "",
      selected: "be",
      after: "ta",
    });
    expect(splitLineSelection(2, "gamma", selection)).toBeNull();
  });
});
