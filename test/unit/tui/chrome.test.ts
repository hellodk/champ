/** TDD (#258): deterministic chrome budgets and explicit interaction helpers. */
import { describe, expect, it } from "vitest";
import {
  APPROVAL_HINT,
  approvalDecision,
  approvalHintForPolicy,
  approvalPolicySummary,
  footerSegments,
  formatHeaderLine,
  formatResponsiveFooter,
  formatSetupValue,
  layoutBreakpoint,
  layoutTabs,
} from "@/tui/chrome";
import {
  NO_COLOR_PALETTE,
  PALETTE_PRESETS,
  paletteFor,
  resolvePalettePreset,
} from "@/tui/theme";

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

  it("adapts header and footer across <80, 80-119, and 120+ breakpoints without exposing session IDs", () => {
    expect(layoutBreakpoint(64)).toBe("compact");
    expect(layoutBreakpoint(80)).toBe("standard");
    expect(layoutBreakpoint(119)).toBe("standard");
    expect(layoutBreakpoint(120)).toBe("wide");

    const compactHeader = formatHeaderLine({
      columns: 64,
      workspace: "/home/user/projects/vs-code-plugin",
      mode: "agent",
      busy: false,
      model: "qwen3-coder",
    });
    expect(compactHeader.left).not.toContain("/home/user");
    expect(
      compactHeader.left.length + compactHeader.right.length,
    ).toBeLessThanOrEqual(62);

    const wideHeader = formatHeaderLine({
      columns: 140,
      workspace: "/home/user/projects/vs-code-plugin",
      mode: "agent",
      busy: false,
      model: "qwen3-coder",
    });
    expect(wideHeader.left).toContain("vs-code-plugin");
    expect(wideHeader.right).toBe("qwen3-coder");
    expect(wideHeader.right).not.toContain("sess_");

    const compactFooter = formatResponsiveFooter({
      columns: 64,
      screen: "chat",
      model: "qwen3-coder",
      provider: "ollama",
      mode: "agent",
      verbosity: "medium",
      contextPercent: 36,
    });
    expect(compactFooter.left).not.toContain("ctx 36%");
    expect(compactFooter.left).not.toContain("verbosity:");
    expect(
      compactFooter.left.length + compactFooter.right.length,
    ).toBeLessThanOrEqual(62);

    const standardFooter = formatResponsiveFooter({
      columns: 100,
      screen: "chat",
      model: "qwen3-coder",
      provider: "ollama",
      mode: "agent",
      verbosity: "medium",
      contextPercent: 36,
    });
    expect(standardFooter.left).toContain("ctx 36%");
    expect(standardFooter.right).toContain("^E details");
    expect(standardFooter.right).not.toContain("^T details");

    const wideFooter = formatResponsiveFooter({
      columns: 132,
      screen: "chat",
      model: "qwen3-coder",
      provider: "ollama",
      mode: "agent",
      verbosity: "high",
      contextPercent: 36,
    });
    expect(wideFooter.left).toContain("verbosity:high");
  });

  it("enforces read-only policy in approvalDecision and surfaces policy hints", () => {
    expect(approvalDecision("y", {}, "supervised")).toBe(true);
    expect(approvalDecision("y", {}, "read-only")).toBeNull();
    expect(approvalDecision("n", {}, "read-only")).toBe(false);
    expect(approvalDecision("", { escape: true }, "read-only")).toBe(false);
    expect(approvalHintForPolicy("read-only")).toContain("read-only policy");
    expect(approvalPolicySummary("supervised")).toContain("supervised policy");
  });
});

describe("TUI NO_COLOR (#258)", () => {
  it("uses a palette without SGR colour codes", () => {
    expect(paletteFor("light", { NO_COLOR: "1" })).toEqual(NO_COLOR_PALETTE);
    expect(Object.values(NO_COLOR_PALETTE).every((color) => color === "")).toBe(
      true,
    );
    expect(paletteFor("light", {})).toEqual(
      PALETTE_PRESETS[resolvePalettePreset({})].light,
    );
  });
});
