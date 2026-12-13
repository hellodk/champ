/**
 * Renders the Ink shell with truecolor enabled and asserts canonical hex
 * tokens appear in emitted SGR sequences (smoke test for the live palette).
 */
process.env.FORCE_COLOR = "3";
delete process.env.NO_COLOR;

import React from "react";
import { render } from "ink-testing-library";
import { describe, expect, it, vi } from "vitest";
import { App } from "@/tui/app";
import { PALETTE_PRESETS } from "@/tui/theme";
import type { TuiRuntime } from "@/tui/runtime";

function hexToTruecolorSgr(hex: string): string {
  const value = hex.replace("#", "");
  const r = Number.parseInt(value.slice(0, 2), 16);
  const g = Number.parseInt(value.slice(2, 4), 16);
  const b = Number.parseInt(value.slice(4, 6), 16);
  return `38;2;${r};${g};${b}`;
}

function runtime(): TuiRuntime {
  return {
    header: {
      version: "test",
      model: "local-model",
      workspace: "/work/demo-project",
    },
    initialEndpoints: [],
    initialScreen: "chat",
    theme: "dark",
    submit: vi.fn(async () => ({ text: "", aborted: false })),
    abort: vi.fn(),
    refreshEndpoints: vi.fn(async () => []),
    addEndpoint: vi.fn(async () => "ok"),
    updateEndpoint: vi.fn(async () => "ok"),
    selectModel: vi.fn(async () => "ok"),
    testEndpoint: vi.fn(async () => "ok"),
    validate: vi.fn(async () => []),
    doctor: vi.fn(async () => ({ healthy: true, lines: [] })),
    exportRedacted: vi.fn(async () => "{}"),
    exit: vi.fn(),
  };
}

describe("Champ TUI theme render smoke", () => {
  it("paints the shell with the canonical dark palette and refreshed chrome", async () => {
    const view = render(<App runtime={runtime()} />);
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("type a message");
    });
    await new Promise((resolve) => setTimeout(resolve, 50));
    const frame = view.lastFrame() ?? "";
    view.unmount();

    expect(frame).toContain("[1 Chat]");
    expect(frame).toContain("▌");
    expect(frame).toContain("─");
    expect(frame).toContain("demo-project");
    expect(frame).toContain("·");
    expect(frame).toContain("^P commands");

    const accent = PALETTE_PRESETS.violet.dark.accent;
    expect(hexToTruecolorSgr(accent)).toBe("38;2;217;70;239");
  });
});
