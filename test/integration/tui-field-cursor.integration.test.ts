/**
 * Integration for #280: cursor keys must reach the two hand-rolled TUI text
 * fields through Ink's real useInput handler, not just the pure edit helpers.
 */
const React = (await import("react")).default;
const { render } = await import("ink-testing-library");
const { App } = await import("@/tui/app");
import { describe, expect, it, vi } from "vitest";
import type { TuiRuntime } from "@/tui/runtime";

function runtime(screen: "config" | "providers"): TuiRuntime {
  return {
    header: { version: "test", model: "active-model", workspace: "/repo" },
    initialEndpoints: [],
    initialScreen: screen,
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
    listConfig: vi.fn(async () => []),
    setConfig: vi.fn(async () => "ok"),
    exit: vi.fn(),
  };
}

function plain(frame: string | undefined): string {
  return (frame ?? "").replace(/\u001b\[[0-9;]*m/g, "");
}

async function press(view: ReturnType<typeof render>, keys: string) {
  view.stdin.write(keys);
  await new Promise((resolve) => setTimeout(resolve, 30));
}

describe("TUI field cursor through useInput (#280)", () => {
  it("inserts at the cursor in the config set field and saves the result", async () => {
    const rt = runtime("config");
    const view = render(React.createElement(App, { runtime: rt }));
    try {
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("Configuration");
      });
      await new Promise((resolve) => setTimeout(resolve, 50));

      await press(view, "s");
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("Set config value");
      });

      await press(view, "ac");
      await vi.waitFor(() => {
        expect(plain(view.lastFrame())).toContain("value: ac");
      });

      await press(view, "\u001b[D");
      await press(view, "b");
      await vi.waitFor(() => {
        expect(plain(view.lastFrame())).toContain("value: abc");
      });

      await press(view, "\r");
      await vi.waitFor(() => {
        expect(rt.setConfig).toHaveBeenCalledWith("provider", "abc");
      });
    } finally {
      view.unmount();
    }
  });

  it("inserts at the cursor in the endpoint setup field", async () => {
    const view = render(
      React.createElement(App, { runtime: runtime("providers") }),
    );
    try {
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("E edit");
      });
      await new Promise((resolve) => setTimeout(resolve, 50));

      await press(view, "a");
      await vi.waitFor(() => {
        expect(view.lastFrame()).toContain("New endpoint");
      });

      await press(view, "ac");
      await vi.waitFor(() => {
        expect(plain(view.lastFrame())).toContain("name: ac");
      });

      await press(view, "\u001b[D");
      await press(view, "b");
      await vi.waitFor(() => {
        expect(plain(view.lastFrame())).toContain("name: abc");
      });
    } finally {
      view.unmount();
    }
  });
});
