import { describe, expect, it } from "vitest";
import {
  clampCursor,
  cursorSegments,
  deleteAtCursor,
  deleteBeforeCursor,
  fieldWithValue,
  insertAtCursor,
  moveCursor,
  type CursorField,
} from "@/tui/text-edit";

describe("TUI field cursor editing (#280)", () => {
  it("clamps a cursor to the bounds of its value", () => {
    expect(clampCursor("abc", -5)).toBe(0);
    expect(clampCursor("abc", 2)).toBe(2);
    expect(clampCursor("abc", 3)).toBe(3);
    expect(clampCursor("abc", 99)).toBe(3);
  });

  it("moves left and right without leaving the value", () => {
    const field: CursorField = { value: "abc", cursor: 1 };
    expect(moveCursor(field, "left")).toEqual({ value: "abc", cursor: 0 });
    expect(moveCursor(field, "right")).toEqual({ value: "abc", cursor: 2 });
    expect(moveCursor({ value: "abc", cursor: 0 }, "left")).toEqual({
      value: "abc",
      cursor: 0,
    });
    expect(moveCursor({ value: "abc", cursor: 3 }, "right")).toEqual({
      value: "abc",
      cursor: 3,
    });
  });

  it("jumps to the start and end of the value", () => {
    const field: CursorField = { value: "abcdef", cursor: 3 };
    expect(moveCursor(field, "home")).toEqual({ value: "abcdef", cursor: 0 });
    expect(moveCursor(field, "end")).toEqual({ value: "abcdef", cursor: 6 });
  });

  it("inserts typed and pasted text at the cursor", () => {
    expect(insertAtCursor({ value: "ac", cursor: 1 }, "b")).toEqual({
      value: "abc",
      cursor: 2,
    });
    expect(
      insertAtCursor({ value: "http://x", cursor: 7 }, "127.0.0.1"),
    ).toEqual({
      value: "http://127.0.0.1x",
      cursor: 16,
    });
    expect(insertAtCursor({ value: "abc", cursor: 3 }, "d")).toEqual({
      value: "abcd",
      cursor: 4,
    });
  });

  it("deletes before the cursor with Backspace", () => {
    expect(deleteBeforeCursor({ value: "abc", cursor: 2 })).toEqual({
      value: "ac",
      cursor: 1,
    });
    expect(deleteBeforeCursor({ value: "abc", cursor: 0 })).toEqual({
      value: "abc",
      cursor: 0,
    });
  });

  it("deletes at the cursor with forward Delete", () => {
    expect(deleteAtCursor({ value: "abc", cursor: 1 })).toEqual({
      value: "ac",
      cursor: 1,
    });
    expect(deleteAtCursor({ value: "abc", cursor: 3 })).toEqual({
      value: "abc",
      cursor: 3,
    });
  });

  it("clamps the cursor when switching to a shorter field value", () => {
    expect(fieldWithValue({ value: "long value", cursor: 9 }, "")).toEqual({
      value: "",
      cursor: 0,
    });
    expect(fieldWithValue({ value: "abc", cursor: 3 }, "xy")).toEqual({
      value: "xy",
      cursor: 2,
    });
  });

  it("splits a value around the cursor for visible rendering", () => {
    expect(cursorSegments("abc", 1)).toEqual({
      before: "a",
      at: "b",
      after: "c",
    });
    expect(cursorSegments("abc", 3)).toEqual({
      before: "abc",
      at: " ",
      after: "",
    });
    expect(cursorSegments("abc", 99)).toEqual({
      before: "abc",
      at: " ",
      after: "",
    });
  });
});
