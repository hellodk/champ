/**
 * Screens must go through the NO_COLOR-aware Ink wrappers, not raw Ink Text.
 * Regression test for the merged-master E2E failure where the composer emitted
 * bold SGR sequences with FORCE_COLOR=3 and NO_COLOR=1.
 */
process.env.FORCE_COLOR = "3";
process.env.NO_COLOR = "1";

const React = (await import("react")).default;
const { render } = await import("ink-testing-library");
const { ChatComposer } = await import("@/tui/screens/chat");
const { ApprovalPanel } = await import("@/tui/screens/approval");
const { describe, expect, it } = await import("vitest");

const palette = {
  accent: "",
  success: "",
  warning: "",
  error: "",
  muted: "",
  highlight: "",
  surface: "",
  text: "",
  border: "",
  panelTitle: "",
};

describe("NO_COLOR screen rendering (#283)", () => {
  it("renders the chat composer without SGR sequences", () => {
    const view = render(
      React.createElement(ChatComposer, {
        palette,
        railColor: "",
        placeholder: "type a message",
        lines: [],
        badge: "Agent",
        model: "active-model",
        verbosity: "low",
        busy: false,
        queuedCount: 0,
        hint: "Enter send",
      }),
    );
    const frame = view.lastFrame() ?? "";
    view.unmount();
    expect(frame).not.toMatch(/\u001b\[[0-9;]*m/);
  });

  it("renders the approval panel without SGR sequences", () => {
    const view = render(
      React.createElement(ApprovalPanel, {
        description: "run tool?",
        hint: "y/n",
        palette,
      }),
    );
    const frame = view.lastFrame() ?? "";
    view.unmount();
    expect(frame).not.toMatch(/\u001b\[[0-9;]*m/);
  });
});
