/**
 * Deterministic width budgets and interaction helpers for the Ink chrome.
 * Keeping these pure makes it possible to test 80-column rendering without a
 * real terminal.
 */

import type { PermissionOperationalProfile } from "../observability/operational-status";
import { stringCellWidth, truncateCells } from "./display-width";

export type TuiBreakpoint = "compact" | "standard" | "wide";

export function layoutBreakpoint(columns: number): TuiBreakpoint {
  if (columns < 80) return "compact";
  if (columns < 120) return "standard";
  return "wide";
}

export function truncateWithEllipsis(text: string, max: number): string {
  return truncateCells(text, max);
}

export function truncateSingleLine(text: string, width: number): string {
  const flat = text.replace(/\s+/g, " ").trim();
  return truncateWithEllipsis(flat, width);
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

export interface HeaderLineInput {
  columns: number;
  workspace: string;
  mode: string;
  busy: boolean;
  model: string;
}

export const HEADER_SEP = " · ";

export interface HeaderChrome {
  brand: string;
  workspace: string;
  mode: string;
  stateLabel: string;
  busy: boolean;
  model: string;
}

function workspaceBasename(workspace: string): string {
  const parts = workspace.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? workspace;
}

/** Structured header fields for coloured chrome rendering. */
export function formatHeaderChrome(input: HeaderLineInput): HeaderChrome {
  const bp = layoutBreakpoint(input.columns);
  const usable = Math.max(20, input.columns - 2);
  const stateLabel = input.busy ? "working" : "connected";
  if (bp === "compact") {
    const modelBudget = Math.max(8, usable - 24);
    return {
      brand: "champ",
      workspace: "",
      mode: input.mode,
      stateLabel,
      busy: input.busy,
      model: truncateWithEllipsis(input.model, modelBudget),
    };
  }
  const rightBudget = Math.max(
    12,
    Math.floor(usable * (bp === "wide" ? 0.35 : 0.38)),
  );
  const model = truncateWithEllipsis(input.model, rightBudget);
  const leftBudget = Math.max(16, usable - stringCellWidth(model) - 2);
  const wsBudget = Math.max(
    10,
    Math.min(
      bp === "wide" ? 48 : 30,
      leftBudget -
        stringCellWidth(input.mode) -
        stringCellWidth(stateLabel) -
        stringCellWidth("champ") -
        HEADER_SEP.length * 3 -
        4,
    ),
  );
  return {
    brand: "champ",
    workspace: truncateWithEllipsis(
      workspaceBasename(input.workspace),
      wsBudget,
    ),
    mode: input.mode,
    stateLabel,
    busy: input.busy,
    model,
  };
}

/** Responsive header cells respecting <80 / 80-119 / 120+ breakpoints. */
export function formatHeaderLine(input: HeaderLineInput): {
  left: string;
  right: string;
} {
  const chrome = formatHeaderChrome(input);
  const bp = layoutBreakpoint(input.columns);
  if (bp === "compact") {
    const right = input.columns >= 56 ? chrome.brand : "";
    const left = truncateWithEllipsis(
      `${chrome.model}${HEADER_SEP}${chrome.mode}${HEADER_SEP}● ${chrome.stateLabel}`,
      right
        ? Math.max(12, input.columns - 2 - stringCellWidth(right) - 2)
        : Math.max(12, input.columns - 2),
    );
    return { left, right };
  }
  const left = truncateWithEllipsis(
    [
      chrome.brand,
      chrome.workspace,
      chrome.mode,
      `● ${chrome.stateLabel}`,
    ].join(HEADER_SEP),
    Math.max(
      16,
      input.columns -
        2 -
        stringCellWidth(chrome.model) -
        (chrome.model ? 2 : 0),
    ),
  );
  return { left, right: chrome.model };
}

/** Full-width section divider between chrome regions. */
export function sectionRule(columns: number): string {
  const width = Math.max(0, columns - 2);
  return "─".repeat(width);
}

/** Active tab uses brackets; inactive tabs stay plain. */
export function formatTabLabel(
  index: number,
  label: string,
  active: boolean,
): string {
  const body = `${index + 1} ${label}`;
  return active ? `[${body}]` : ` ${body} `;
}

export interface ResponsiveFooterInput {
  columns: number;
  screen: string;
  model: string;
  provider: string;
  mode: string;
  verbosity: string;
  contextPercent: number;
  /** From package.json via TUI runtime header. */
  version?: string;
}

/** Display label for a package version string (`v2.12.0`), or empty when unknown. */
export function formatVersionLabel(version: string | undefined): string {
  if (!version || version === "unknown") return "";
  return version.startsWith("v") ? version : `v${version}`;
}

/** Responsive footer cells: hides secondary metadata below 80 columns. */
export function formatResponsiveFooter({
  columns,
  screen,
  model,
  provider,
  mode: _mode,
  verbosity,
  contextPercent,
  version,
}: ResponsiveFooterInput): { left: string; right: string } {
  const bp = layoutBreakpoint(columns);
  const usable = Math.max(20, columns - 2);
  const right =
    bp === "compact"
      ? screen === "chat"
        ? "^P cmds  ^E det  ?"
        : "Tab  ^P cmds  ?"
      : screen === "chat"
        ? "^P commands  ^E details  ? help"
        : "Tab  ^P commands  ? help";
  const leftBudget = Math.max(12, usable - stringCellWidth(right) - 2);

  if (bp === "compact") {
    const parts = (screen === "chat" ? [provider] : [model, provider]).filter(
      Boolean,
    );
    const versionLabel = formatVersionLabel(version);
    if (versionLabel) parts.push(versionLabel);
    return {
      left: truncateWithEllipsis(parts.join(" · "), leftBudget),
      right,
    };
  }

  const parts = (screen === "chat" ? [provider] : [model, provider]).filter(
    Boolean,
  );
  if (screen === "chat" && (bp === "wide" || verbosity !== "low")) {
    parts.push(`verbosity:${verbosity}`);
  }
  if (contextPercent > 0) {
    parts.push(`ctx ${contextPercent}%`);
  }
  const versionLabel = formatVersionLabel(version);
  if (versionLabel) {
    parts.push(versionLabel);
  }
  return {
    left: truncateWithEllipsis(parts.join(" · "), leftBudget),
    right,
  };
}

/** Approval is explicit: only y/yes or n/no resolve the gate. Read-only blocks approval. */
export function approvalDecision(
  input: string,
  _key: { return?: boolean; escape?: boolean } = {},
  policyProfile?: PermissionOperationalProfile,
): true | false | null {
  const answer = input.trim().toLowerCase();
  if (answer === "y" || answer === "yes") {
    return policyProfile === "read-only" ? null : true;
  }
  if (answer === "n" || answer === "no") return false;
  if (_key.escape) return false;
  return null;
}

export function isAlwaysAllowApprovalInput(
  input: string,
  policyProfile?: PermissionOperationalProfile,
): boolean {
  if (policyProfile === "read-only") return false;
  const answer = input.trim().toLowerCase();
  return answer === "a" || answer === "always";
}

export const APPROVAL_HINT =
  "[y] Approve · [n] Deny · default: Deny · [a] Always (session)";

export function approvalHintForPolicy(
  policyProfile?: PermissionOperationalProfile,
): string {
  if (policyProfile === "read-only") {
    return "[n] / [Esc] Deny · read-only policy blocks approval";
  }
  return APPROVAL_HINT;
}

export function approvalPolicySummary(
  policyProfile?: PermissionOperationalProfile,
): string {
  switch (policyProfile) {
    case "read-only":
      return "read-only policy denies state-changing actions";
    case "autonomous":
      return "autonomous policy — explicit approval requested";
    case "supervised":
    case "default":
    default:
      return "supervised policy requires confirmation";
  }
}

export type SetupField =
  | "name"
  | "provider"
  | "baseUrl"
  | "credentialId"
  | "apiKey"
  | "model";

/** Secret fields are masked in the wizard without mutating the draft. */
export function formatSetupValue(field: SetupField, value: string): string {
  if (field === "apiKey") return "•".repeat(Array.from(value).length);
  return value;
}
