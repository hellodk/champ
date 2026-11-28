import { describe, expect, it } from "vitest";
import {
  isLeftButton,
  isWheelButton,
  parseTuiMouseEvents,
  wheelDelta,
} from "@/tui/mouse-selection";

describe("TUI mouse event parser", () => {
  it("parses SGR press, drag and release events", () => {
    expect(parseTuiMouseEvents("[<0;12;7M", true)).toEqual([
      {
        button: 0,
        column: 12,
        row: 7,
        pressed: true,
        ctrl: false,
        alt: false,
        shift: false,
      },
    ]);
    expect(parseTuiMouseEvents("[<32;14;7M", true)).toEqual([
      {
        button: 32,
        column: 14,
        row: 7,
        pressed: true,
        ctrl: false,
        alt: false,
        shift: false,
      },
    ]);
    expect(parseTuiMouseEvents("[<0;14;7m", true)).toEqual([
      {
        button: 0,
        column: 14,
        row: 7,
        pressed: false,
        ctrl: false,
        alt: false,
        shift: false,
      },
    ]);
  });

  it("parses X10 press, drag and release events", () => {
    // X10 encodes button/column/row as byte + 32.
    expect(parseTuiMouseEvents("[M !!", true)).toEqual([
      {
        button: 0,
        column: 1,
        row: 1,
        pressed: true,
        ctrl: false,
        alt: false,
        shift: false,
      },
    ]);
    expect(parseTuiMouseEvents("[M@#!", true)?.[0]).toMatchObject({
      button: 32,
      column: 3,
      row: 1,
      pressed: true,
    });
    expect(parseTuiMouseEvents("[M`!!", true)?.[0]?.button).toBe(64);
  });

  it("parses several events in one stdin chunk, including raw ESC prefixes", () => {
    const events = parseTuiMouseEvents(
      "[<0;5;10M\x1b[<32;7;10M\x1b[<0;7;10m",
      true,
    );
    expect(events?.map((event) => event.button)).toEqual([0, 32, 0]);
    expect(events?.map((event) => event.pressed)).toEqual([true, true, false]);
    expect(events?.map((event) => event.column)).toEqual([5, 7, 7]);
  });

  it("ignores non-mouse input and events without the Ink ESC flag", () => {
    expect(parseTuiMouseEvents("[<0;5;10M", false)).toBeNull();
    expect(parseTuiMouseEvents("[1;2A", true)).toBeNull();
    expect(parseTuiMouseEvents("hello", true)).toBeNull();
  });

  it("keeps wheel classification identical to the existing scroll behaviour", () => {
    expect(isWheelButton(64)).toBe(true);
    expect(isWheelButton(65)).toBe(true);
    expect(isWheelButton(0)).toBe(false);
    expect(isWheelButton(32)).toBe(false);
    expect(wheelDelta(64)).toBe(-3);
    expect(wheelDelta(65)).toBe(3);
    expect(wheelDelta(66)).toBe(0);
    expect(wheelDelta(0)).toBe(0);
  });

  it("recognises only left-button presses and drags as selection events", () => {
    expect(isLeftButton(0)).toBe(true);
    expect(isLeftButton(32)).toBe(true);
    expect(isLeftButton(2)).toBe(false);
    expect(isLeftButton(64)).toBe(false);
  });
});
