/** TDD (#258): deterministic chrome budgets and explicit interaction helpers. */
import { describe, expect, it } from "vitest";
import {
  APPROVAL_HINT,
  approvalDecision,
  footerSegments,
  formatSetupValue,
  layoutTabs,
} from "@/tui/chrome";
import { NO_COLOR_PALETTE, paletteFor, PALETTES } from "@/tui/theme";

const screens = [
  "Chat",
  "Providers",
  "Config",
  "Help",
  "Sessions",
  "Review",
  "Tasks",
  "Plan",
  "Context",
  "Usage",
  "MCP",
];

describe("TUI responsive chrome (#258)", () => {
  it("fits all tabs on one row at 80 columns", () => {
    const labels = layoutTabs(screens, 80);
    const row = labels.map((label, i) => `${i + 1} ${label}`).join("  ");
    const rendered = labels.map((label, i) => `${i + 1} ${label}`);
    expect(row).toHaveLength(
      rendered.reduce((n, label) => n + label.length, 0) +
        (rendered.length - 1) * 2,
    );
    expect(row.length).toBeLessThanOrEqual(80);
    expect(labels.every((label) => label.length > 0)).toBe(true);
  });

  it("truncates the footer session id instead of wrapping", () => {
    const segments = footerSegments({
      columns: 80,
      status: "Ready",
      middle: `auto · ${"session-1234567890".repeat(4)}`,
      hint: "? help · ^P palette · ^E activity · ^T verbosity · Tab",
    });
    expect(segments.join(" ").length).toBeLessThanOrEqual(80);
    expect(segments[1]).toContain("…");
    expect(segments[1].length).toBeLessThan(20);
  });

  it("requires explicit y/n approval and shows the default", () => {
    expect(APPROVAL_HINT).toMatch(/default.*deny/i);
    expect(approvalDecision("y", {})).toBe(true);
    expect(approvalDecision("n", {})).toBe(false);
    expect(approvalDecision("", { return: true })).toBeNull();
    expect(approvalDecision("", { escape: true })).toBe(false);
    expect(approvalDecision("", {})).toBeNull();
  });

  it("masks setup secrets while keeping drafts", () => {
    expect(formatSetupValue("apiKey", "sk-very-secret")).toBe("••••••••••••••");
    expect(formatSetupValue("name", "Local")).toBe("Local");
  });
});

describe("TUI NO_COLOR (#258)", () => {
  it("uses a palette without SGR colour codes", () => {
    expect(paletteFor("light", { NO_COLOR: "1" })).toEqual(NO_COLOR_PALETTE);
    expect(Object.values(NO_COLOR_PALETTE).every((color) => color === "")).toBe(
      true,
    );
    expect(paletteFor("light", {})).toEqual(PALETTES.light);
  });
});
