/**
 * Pure TUI keyboard routing helpers extracted from `src/tui/app.tsx` (#341).
 *
 * Keeps terminal key-sequence normalization and per-screen key-to-intent
 * translation free of React/Ink state so they are directly unit-testable.
 */
import type { PaletteAction } from "./palette";
import type { McpServerStatus } from "./mcp";
import type { PlanStep } from "./plan";

export interface TuiKeyEvent {
  ctrl?: boolean;
  meta?: boolean;
  shift?: boolean;
  return?: boolean;
  escape?: boolean;
  backspace?: boolean;
  delete?: boolean;
  tab?: boolean;
  upArrow?: boolean;
  downArrow?: boolean;
  leftArrow?: boolean;
  rightArrow?: boolean;
  pageUp?: boolean;
  pageDown?: boolean;
}

/**
 * Ink 3 strips the ESC from cursor keys, so Home/End arrive as "[H"/"[F"
 * (or their application-mode forms) with `key.meta` set.
 */
export function isHomeKey(input: string): boolean {
  return input === "[H" || input === "OH";
}

export function isEndKey(input: string): boolean {
  return input === "[F" || input === "OF";
}

export function sanitizePaste(text: string): string {
  return text.replace(/[\x00-\x08\x0B-\x1F\x7F]/g, "").replace(/\r?\n/g, " ");
}

export type PaletteIntent =
  | { type: "close" }
  | { type: "cursor"; delta: number; max: number }
  | { type: "select"; action: PaletteAction }
  | { type: "query"; value: string };

export function routePaletteKey(
  input: string,
  key: TuiKeyEvent,
  currentQuery: string,
  cursor: number,
  visibleActions: readonly PaletteAction[],
  pageSize: number,
): PaletteIntent | null {
  const max = Math.max(0, visibleActions.length - 1);
  const clamped = Math.min(Math.max(0, cursor), max);
  const selected = visibleActions[clamped];

  if (key.escape) return { type: "close" };
  if (key.pageUp) return { type: "cursor", delta: -pageSize, max };
  if (key.pageDown) return { type: "cursor", delta: pageSize, max };
  if (key.upArrow) return { type: "cursor", delta: -1, max };
  if (key.downArrow) return { type: "cursor", delta: 1, max };
  if (key.return && selected) return { type: "select", action: selected };
  if (key.backspace || key.delete) {
    return { type: "query", value: currentQuery.slice(0, -1) };
  }
  if (input.length > 0 && !key.ctrl && !key.meta && !input.startsWith("\x1b")) {
    const clean = sanitizePaste(input);
    if (clean.length > 0) {
      return { type: "query", value: currentQuery + clean };
    }
  }
  return null;
}

export type PlanIntent =
  | { type: "cursor"; delta: number }
  | { type: "advance" }
  | { type: "block"; id: string };

export function routePlanKey(
  input: string,
  key: TuiKeyEvent,
  plan: readonly PlanStep[],
  pageSize: number,
): PlanIntent | null {
  if (key.pageUp) return { type: "cursor", delta: -pageSize };
  if (key.pageDown) return { type: "cursor", delta: pageSize };
  if (key.upArrow) return { type: "cursor", delta: -1 };
  if (key.downArrow) return { type: "cursor", delta: 1 };
  if (key.return) return { type: "advance" };
  if (/^[1-9]$/.test(input)) {
    const step = plan[Number(input) - 1];
    if (step) return { type: "block", id: step.id };
  }
  return null;
}

export type McpIntent =
  | { type: "cursor"; delta: number }
  | {
      type: "action";
      action: "inspect" | "restart" | "disconnect";
      name: string;
    };

export function routeMcpKey(
  input: string,
  key: TuiKeyEvent,
  servers: readonly McpServerStatus[],
  cursor: number,
  pageSize: number,
): McpIntent | null {
  if (key.pageUp) return { type: "cursor", delta: -pageSize };
  if (key.pageDown) return { type: "cursor", delta: pageSize };
  if (key.upArrow) return { type: "cursor", delta: -1 };
  if (key.downArrow) return { type: "cursor", delta: 1 };
  const server =
    servers[Math.min(Math.max(0, cursor), Math.max(0, servers.length - 1))];
  if (!server) return null;
  if (key.return)
    return { type: "action", action: "inspect", name: server.name };
  const lower = input.toLowerCase();
  if (lower === "r")
    return { type: "action", action: "restart", name: server.name };
  if (lower === "x") {
    return { type: "action", action: "disconnect", name: server.name };
  }
  return null;
}

export type ReviewIntent =
  | { type: "cursor"; delta: number }
  | {
      type: "action";
      action: "accept" | "reject" | "force-accept" | "dismiss";
      id: string;
    };

export function routeReviewKey(
  input: string,
  key: TuiKeyEvent,
  selectedId: string | undefined,
  pageSize: number,
): ReviewIntent | null {
  if (key.pageUp) return { type: "cursor", delta: -pageSize };
  if (key.pageDown) return { type: "cursor", delta: pageSize };
  if (key.upArrow) return { type: "cursor", delta: -1 };
  if (key.downArrow) return { type: "cursor", delta: 1 };
  if (!selectedId) return null;
  const lower = input.toLowerCase();
  if (lower === "a")
    return { type: "action", action: "accept", id: selectedId };
  if (lower === "r")
    return { type: "action", action: "reject", id: selectedId };
  if (lower === "f") {
    return { type: "action", action: "force-accept", id: selectedId };
  }
  if (lower === "d")
    return { type: "action", action: "dismiss", id: selectedId };
  return null;
}
