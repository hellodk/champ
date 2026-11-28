/**
 * Mouse event parsing for the full-screen TUI (#231).
 *
 * Ink 3 strips the leading ESC of an escape sequence and sets `key.meta`, so
 * mouse reports arrive as `[<0;12;7M` (SGR 1006) or `[M`!!` (X10) strings.
 * A single stdin chunk can also contain several reports, which is common when
 * the wheel is flicked or the pointer is dragged quickly.
 */

export interface TuiMouseEvent {
  /** Raw button byte including motion and modifier flags. */
  button: number;
  /** 1-based terminal column. */
  column: number;
  /** 1-based terminal row. */
  row: number;
  /** False for an SGR button-release report (`m`). */
  pressed: boolean;
  shift: boolean;
  alt: boolean;
  ctrl: boolean;
}

const SGR_REPORT = /\[<(\d+);(\d+);(\d+)([Mm])/g;

function modifiers(
  button: number,
): Pick<TuiMouseEvent, "shift" | "alt" | "ctrl"> {
  // xterm encoding: 4=Shift, 8=Meta/Alt, 16=Control.
  return {
    shift: (button & 4) !== 0,
    alt: (button & 8) !== 0,
    ctrl: (button & 16) !== 0,
  };
}

/**
 * Parse all mouse reports in one stdin chunk. Returns `null` when the chunk
 * contains no mouse report at all.
 */
export function parseTuiMouseEvents(
  input: string,
  meta: boolean,
): TuiMouseEvent[] | null {
  if (!meta) return null;

  const events: TuiMouseEvent[] = [];
  for (const match of input.matchAll(SGR_REPORT)) {
    const button = Number(match[1]);
    events.push({
      button,
      column: Number(match[2]),
      row: Number(match[3]),
      pressed: match[4] === "M",
      ...modifiers(button),
    });
  }
  if (events.length > 0) return events;

  // X10 encodes release as button code 3; button code 0 is a left press.
  let rest = input;
  while (rest.length > 0) {
    const start = rest.indexOf("[M");
    if (start < 0) break;
    const report = rest.slice(start);
    if (report.length < 5) break;
    const button = report.charCodeAt(2) - 32;
    const column = report.charCodeAt(3) - 32;
    const row = report.charCodeAt(4) - 32;
    if (button >= 0 && column > 0 && row > 0) {
      events.push({
        button,
        column,
        row,
        pressed: (button & 3) !== 3,
        ...modifiers(button),
      });
    }
    rest = report.slice(5);
  }

  return events.length > 0 ? events : null;
}

/** Wheel reports set bit 6; clicks and drags do not. */
export function isWheelButton(button: number): boolean {
  return (button & 64) !== 0;
}

/** Left-button press or left-button drag (motion bit 32), without wheel bits. */
export function isLeftButton(button: number): boolean {
  return !isWheelButton(button) && (button & 3) === 0;
}

/** Lines scrolled per wheel notch, matching the pre-#231 scroll behaviour. */
export function wheelDelta(button: number): number {
  if ((button & 66) !== 64) return 0;
  return (button & 1) === 0 ? -3 : 3;
}
