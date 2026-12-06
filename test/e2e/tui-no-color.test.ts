/**
 * E2E (#258): NO_COLOR must suppress every SGR sequence, even when the test
 * runner otherwise forces colour output.
 */
process.env.FORCE_COLOR = "3";
process.env.NO_COLOR = "1";

const React = (await import("react")).default;
const { render } = await import("ink-testing-library");
const { App } = await import("@/tui/app");
import { describe, expect, it, vi } from "vitest";
import type { TuiRuntime } from "@/tui/runtime";

function runtime(): TuiRuntime {
  return {
    header: { version: "test", model: "active-model", workspace: "/repo" },
    initialEndpoints: [],
    initialScreen: "chat",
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

describe("TUI NO_COLOR end to end (#258)", () => {
  it("renders a frame without SGR sequences", async () => {
    const view = render(React.createElement(App, { runtime: runtime() }));
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame.toLowerCase()).toContain("champ");
    });
    const frame = view.lastFrame() ?? "";
    view.unmount();

    expect(frame).not.toMatch(/\u001b\[[0-9;]*m/);
  });
});
