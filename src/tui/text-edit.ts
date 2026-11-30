/**
 * Cursor-aware editing primitives for the TUI's hand-rolled text fields.
 *
 * Ink 3 does not provide a text input component with a cursor, so the setup
 * wizard and the config setter keep their own value and cursor position.
 */

export interface CursorField {
  value: string;
  cursor: number;
}

export function clampCursor(value: string, cursor: number): number {
  if (!Number.isFinite(cursor)) return 0;
  return Math.max(0, Math.min(value.length, cursor));
}

/** Replace the value while keeping the cursor inside its bounds. */
export function fieldWithValue(field: CursorField, value: string): CursorField {
  return { value, cursor: clampCursor(value, field.cursor) };
}

export type CursorMove = "left" | "right" | "home" | "end";

export function moveCursor(field: CursorField, move: CursorMove): CursorField {
  switch (move) {
    case "left":
      return { ...field, cursor: Math.max(0, field.cursor - 1) };
    case "right":
      return {
        ...field,
        cursor: Math.min(field.value.length, field.cursor + 1),
      };
    case "home":
      return { ...field, cursor: 0 };
    case "end":
      return { ...field, cursor: field.value.length };
  }
}

export function insertAtCursor(field: CursorField, text: string): CursorField {
  if (!text) return field;
  const cursor = clampCursor(field.value, field.cursor);
  return {
    value: field.value.slice(0, cursor) + text + field.value.slice(cursor),
    cursor: cursor + text.length,
  };
}

export function deleteBeforeCursor(field: CursorField): CursorField {
  const cursor = clampCursor(field.value, field.cursor);
  if (cursor === 0) return field;
  return {
    value: field.value.slice(0, cursor - 1) + field.value.slice(cursor),
    cursor: cursor - 1,
  };
}

export function deleteAtCursor(field: CursorField): CursorField {
  const cursor = clampCursor(field.value, field.cursor);
  if (cursor >= field.value.length) return field;
  return {
    value: field.value.slice(0, cursor) + field.value.slice(cursor + 1),
    cursor,
  };
}

/** Split a value around the cursor so a field can render the cursor visibly. */
export function cursorSegments(
  value: string,
  cursor: number,
): { before: string; at: string; after: string } {
  const at = clampCursor(value, cursor);
  return {
    before: value.slice(0, at),
    at: value.slice(at, at + 1) || " ",
    after: value.slice(at + 1),
  };
}
