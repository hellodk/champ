import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import {
  render,
  screen,
  fireEvent,
  act,
  cleanup,
} from "@testing-library/preact";
import { h } from "preact";
import {
  AgentGraphPanel,
  teamStateSignal,
} from "../components/AgentGraphPanel";
import {
  DiffOverlayPanel,
  editsSignal,
  conflictsSignal,
} from "../components/DiffOverlayPanel";
import type { TeamRunState } from "../types";

const mockPostMessage = vi.fn();

beforeEach(() => {
  teamStateSignal.value = null;
  (window as unknown as Record<string, unknown>).vscode = {
    postMessage: mockPostMessage,
  };
  mockPostMessage.mockClear();
});

afterEach(() => {
  teamStateSignal.value = null;
  cleanup();
  delete (window as unknown as Record<string, unknown>).vscode;
  editsSignal.value = [];
  conflictsSignal.value = new Map();
});

describe("Webview UX improvements (Parts C & D)", () => {
  it("AgentGraphPanel surfaces budget exhaustion, skip reason, model/provider, tool, retries, and cost", () => {
    const runState = {
      runId: "run-1",
      teamName: "ship",
      userRequest: "deploy",
      status: "budget_exhausted",
      startTime: 1000,
      totalTokens: 1200,
      totalCostUsd: 0.042,
      filesChanged: [],
      mode: "auto",
      sharedMemorySnapshot: {},
      agents: [
        {
          id: "plan",
          name: "Planner",
          status: "failed",
          model: "claude-sonnet-4",
          provider: "claude",
          currentTool: "read_file",
          retryCount: 2,
          output: "",
          validationWarnings: [],
          error: "timeout",
          tokenCount: 900,
          costUsd: 0.032,
          startedAt: 1000,
          finishedAt: 3500,
          dependsOn: [],
        },
        {
          id: "apply",
          name: "Implementer",
          status: "budget_exhausted",
          model: "gpt-4o",
          provider: "openai",
          output: "",
          validationWarnings: [],
          retryCount: 0,
          tokenCount: 300,
          costUsd: 0.01,
          skipReason: "token budget exhausted (1,200/1,200)",
          dependsOn: ["plan"],
        },
      ],
    } as TeamRunState;

    const { container } = render(h(AgentGraphPanel, {}));
    act(() => {
      window.dispatchEvent(
        new CustomEvent("champ:teamUpdate", {
          detail: { type: "teamRunSnapshot", state: runState },
        }),
      );
    });

    expect(container.textContent).toContain("claude/claude-sonnet-4");
    expect(container.textContent).toContain("openai/gpt-4o");
    expect(container.textContent).toContain("tool: read_file");
    expect(container.textContent).toContain("r2");
    expect(container.textContent).toContain("$0.010");
    expect(container.textContent).toContain("Planner (failed)");
    expect(container.textContent).toContain("token budget exhausted");
  });

  it("DiffOverlayPanel displays conflict recovery buttons and dispatches recovery messages", () => {
    act(() => {
      window.dispatchEvent(
        new CustomEvent("champ:editSummary", {
          detail: {
            batchId: "batch-1",
            edits: [
              {
                path: "/repo/src/index.ts",
                oldContent: "const x = 1;\n",
                newContent: "const x = 2;\n",
              },
            ],
          },
        }),
      );

      window.dispatchEvent(
        new CustomEvent("champ:diffConflict", {
          detail: {
            filePath: "/repo/src/index.ts",
            reason: "File changed on disk by user",
            detectedAt: "2026-12-02T00:00:00Z",
          },
        }),
      );
    });

    render(h(DiffOverlayPanel, {}));

    expect(screen.getAllByText(/conflicting/i).length).toBeGreaterThan(0);
    expect(screen.getByText(/File changed on disk by user/)).toBeTruthy();

    fireEvent.click(screen.getByText("Open Diff"));
    expect(mockPostMessage).toHaveBeenCalledWith({
      type: "openDiffEditorRequest",
      filePath: "/repo/src/index.ts",
    });

    fireEvent.click(screen.getByText("Force Apply"));
    expect(mockPostMessage).toHaveBeenCalledWith({
      type: "forceApplyDiff",
      filePath: "/repo/src/index.ts",
    });
  });
});
