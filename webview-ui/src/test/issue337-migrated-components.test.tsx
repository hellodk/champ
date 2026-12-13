import { describe, expect, it, vi } from "vitest";
import { act } from "@testing-library/preact";
import { h, render } from "preact";
import { ChatComposer } from "../components/ChatComposer";
import { ToolActivityCard } from "../components/ToolActivityCard";
import { MessageEditor } from "../components/MessageEditor";
import { SkillDropdown } from "../components/SkillDropdown";
import { EmptyState } from "../components/EmptyState";

describe("incrementally migrated chat components (#337)", () => {
  it("renders an accessible composer input and attachment controls", () => {
    const host = document.createElement("div");
    render(h(ChatComposer, {}), host);
    expect(host.querySelector("textarea[data-champ-composer]")).not.toBeNull();
    expect(host.querySelector(".attach-chips")).not.toBeNull();
    render(null, host);
  });
  it("renders tool activity details only when expanded", () => {
    const host = document.createElement("div");
    render(
      h(ToolActivityCard, {
        toolName: "read_file",
        args: { path: "src/a.ts" },
      }),
      host,
    );
    const header = host.querySelector(".tool-card-header") as HTMLButtonElement;
    expect(host.querySelector(".tool-card-body")).toBeNull();
    act(() => header.click());
    expect(host.querySelector(".tool-card-body")).not.toBeNull();
    render(null, host);
  });
  it("redacts credentials recursively and bounds expanded tool output", () => {
    const host = document.createElement("div");
    render(
      h(ToolActivityCard, {
        toolName: "run_terminal_cmd",
        args: { command: "echo safe", env: { API_KEY: "never-display-this" } },
        result: "x".repeat(14000),
        success: false,
      }),
      host,
    );
    const header = host.querySelector(".tool-card-header") as HTMLButtonElement;
    act(() => header.click());
    expect(host.textContent).not.toContain("never-display-this");
    expect(host.textContent).toContain("characters omitted");
    render(null, host);
  });
  it("redacts JSON-serialized secret properties in tool output", () => {
    const host = document.createElement("div");
    render(
      h(ToolActivityCard, {
        toolName: "run_terminal_cmd",
        args: { command: "echo safe" },
        result:
          '{"apiKey":"never-display-this-json","credentials":{"nested":{"value":"never-display-nested-json"}}}',
        success: true,
      }),
      host,
    );
    const header = host.querySelector(".tool-card-header") as HTMLButtonElement;
    act(() => header.click());
    expect(host.textContent).not.toContain("never-display-this-json");
    expect(host.textContent).not.toContain("never-display-nested-json");
    render(null, host);
  });
  it("keeps message editor update and cancel callbacks explicit", () => {
    const host = document.createElement("div");
    const onConfirm = vi.fn();
    const onCancel = vi.fn();
    render(h(MessageEditor, { value: "original", onConfirm, onCancel }), host);
    const input = host.querySelector("textarea") as HTMLTextAreaElement;
    input.value = "updated";
    (host.querySelector(".msg-edit-confirm") as HTMLButtonElement).click();
    expect(onConfirm).toHaveBeenCalledWith("updated");
    render(null, host);
    render(h(MessageEditor, { value: "original", onConfirm, onCancel }), host);
    (host.querySelector(".msg-edit-cancel") as HTMLButtonElement).click();
    expect(onCancel).toHaveBeenCalledTimes(1);
    render(null, host);
  });

  it("renders slash skill suggestions, updates highlight events, and selects prompts", () => {
    const host = document.createElement("div");
    const onSelect = vi.fn();
    act(() => {
      render(
        h(SkillDropdown, {
          suggestions: [
            { name: "review", description: "Review diff", example: "git diff" },
            { name: "test", description: "Run tests" },
          ],
          highlightedIndex: 0,
          onSelect,
        }),
        host,
      );
    });
    const rows = host.querySelectorAll(".skill-row");
    expect(rows).toHaveLength(2);
    expect(rows[0].classList.contains("highlighted")).toBe(true);
    expect(rows[0].querySelector(".skill-example")?.textContent).toBe(
      "git diff",
    );
    expect(rows[1].querySelector(".skill-example")).toBeNull();

    act(() => {
      window.dispatchEvent(
        new CustomEvent("champ:skillHighlight", { detail: { index: 1 } }),
      );
    });
    expect(rows[1].classList.contains("highlighted")).toBe(true);
    act(() => {
      rows[1].dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    });
    expect(onSelect).toHaveBeenCalledWith(1);
    render(null, host);
  });

  it("renders mode-aware EmptyState prompts and dispatches prompt selection", () => {
    const host = document.createElement("div");
    const onSelectPrompt = vi.fn();
    render(h(EmptyState, { mode: "plan", onSelectPrompt }), host);
    expect(host.querySelector(".empty-state-title")?.textContent).toBe(
      "What should we plan?",
    );
    const buttons = host.querySelectorAll(".empty-state-prompt");
    expect(buttons.length).toBeGreaterThanOrEqual(4);
    (buttons[0] as HTMLButtonElement).click();
    expect(onSelectPrompt).toHaveBeenCalledWith(
      expect.stringContaining("implementation plan"),
    );
    render(null, host);
  });
});
