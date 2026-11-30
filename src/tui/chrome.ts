/**
 * Deterministic width budgets and interaction helpers for the Ink chrome.
 * Keeping these pure makes it possible to test 80-column rendering without a
 * real terminal.
 */

export function truncateWithEllipsis(text: string, max: number): string {
  if (max <= 0) return "";
  if (text.length <= max) return text;
  if (max === 1) return "…";
  return `${text.slice(0, max - 1)}…`;
}

/** Trim tab labels so the numbered strip occupies exactly one row. */
export function layoutTabs(labels: string[], columns: number): string[] {
  const count = Math.max(1, labels.length);
  const padding = 2;
  const margins = 2 * (count - 1);
  const prefixChars = 2 * count; // "1 " + label
  const available = Math.max(0, columns - padding - margins - prefixChars);
  const perTab = Math.max(1, Math.floor(available / count));
  return labels.map((label) => truncateWithEllipsis(label, perTab));
}

export interface FooterSegmentsInput {
  columns: number;
  status: string;
  middle: string;
  hint: string;
}

/** Three footer cells whose widths always sum to the terminal width. */
export function footerSegments({
  columns,
  status,
  middle,
  hint,
}: FooterSegmentsInput): [string, string, string] {
  const usable = Math.max(0, columns - 2); // one space between cells
  // Status carries selection state, so it wins width; the session id is the
  // intentionally expendable field.
  const statusBudget = Math.min(50, Math.floor(usable * 0.64));
  const middleBudget = Math.min(18, Math.floor(usable * 0.23));
  const hintBudget = Math.max(0, usable - statusBudget - middleBudget);
  return [
    truncateWithEllipsis(status, statusBudget),
    truncateWithEllipsis(middle, middleBudget),
    truncateWithEllipsis(hint, hintBudget),
  ];
}

/** Approval is explicit: only y/yes or n/no resolve the gate. */
export function approvalDecision(
  input: string,
  _key: { return?: boolean; escape?: boolean } = {},
): true | false | null {
  const answer = input.trim().toLowerCase();
  if (answer === "y" || answer === "yes") return true;
  if (answer === "n" || answer === "no") return false;
  if (_key.escape) return false;
  return null;
}

export const APPROVAL_HINT = "[y] Approve · [n] Deny · default: Deny";

export type SetupField =
  | "name"
  | "provider"
  | "baseUrl"
  | "credentialId"
  | "apiKey"
  | "model";

/** Secret fields are masked in the wizard without mutating the draft. */
export function formatSetupValue(field: SetupField, value: string): string {
  if (field === "apiKey") return "•".repeat(value.length);
  return value;
}
