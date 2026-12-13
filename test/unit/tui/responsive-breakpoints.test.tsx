import React from "react";
import { render } from "ink-testing-library";
import { describe, expect, it } from "vitest";
import {
  formatHeaderLine,
  formatResponsiveFooter,
  layoutBreakpoint,
  layoutTabs,
} from "@/tui/chrome";
import { displayWidth } from "@/tui/display-width";
import { AgentsScreen } from "@/tui/screens/agents";
import { ChatComposer, chatHint } from "@/tui/screens/chat";
import { McpScreen, SessionsScreen } from "@/tui/screens/secondary";
import { initialTuiState, tuiReducer } from "@/tui/state";
import { paletteFor } from "@/tui/theme";

const WIDTHS = [60, 80, 100, 120, 140] as const;
const HEIGHTS = [20, 28, 40] as const;

describe("TUI responsive breakpoints & information hierarchy (#340, #357)", () => {
  it("fits header, tabs, footer, and composer within 60/80/100/120/140 columns including CJK/emoji", () => {
    for (const columns of WIDTHS) {
      const header = formatHeaderLine({
        columns,
        workspace: "日本語-workspace-🚀-project",
        mode: "agent",
        busy: false,
        model: "qwen2.5-coder-32b-instruct",
      });
      const headerTotal =
        displayWidth(header.left) +
        (header.right ? displayWidth(header.right) + 2 : 0);
      expect(headerTotal).toBeLessThanOrEqual(columns);

      const tabs = layoutTabs(
        ["Chat", "Models", "Sessions", "Config", "Help"],
        columns,
      );
      expect(tabs).toHaveLength(5);

      const footer = formatResponsiveFooter({
        columns,
        screen: "chat",
        model: "qwen2.5-coder-32b-instruct",
        provider: "local-🚀",
        mode: "agent",
        verbosity: "low",
        contextPercent: 42,
      });
      const footerTotal =
        displayWidth(footer.left) + displayWidth(footer.right) + 2;
      expect(footerTotal).toBeLessThanOrEqual(columns);

      const bp = layoutBreakpoint(columns);
      expect(bp).toBe(
        columns < 80 ? "compact" : columns < 120 ? "standard" : "wide",
      );

      const composer = render(
        <ChatComposer
          palette={paletteFor("dark", {})}
          railColor="cyan"
          placeholder="type a message"
          lines={[]}
          badge="Agent"
          busy={false}
          queuedCount={0}
          hint={chatHint(false, columns)}
          columns={columns}
        />,
      );
      expect(composer.lastFrame() ?? "").toContain("Agent");
      composer.unmount();
    }
  });

  it("windows secondary lists cleanly across 20, 28, and 40 row budgets", () => {
    const sessions = Array.from({ length: 30 }, (_, i) => ({
      id: `sess-${i}`,
      label: `Session ${i + 1} 日本語`,
      updatedAt: "2026-12-07",
      preview: "preview text 🚀",
    }));

    for (const rows of HEIGHTS) {
      const view = render(
        <SessionsScreen
          palette={paletteFor("dark", {})}
          sessions={sessions}
          visibleSessions={sessions}
          sessionTabs={[]}
          activeSessionTab={0}
          sessionFilter=""
          sessionCursor={15}
          columns={80}
          rows={rows}
        />,
      );
      const frame = view.lastFrame() ?? "";
      view.unmount();
      expect(frame).toContain("▸ Session 16 日本語");
      expect(frame).toContain("more below");
      if (rows <= 20) {
        expect(frame).toMatch(/more above|Session 1 /);
      }
    }
  });

  it("renders empty, error, and running states under NO_COLOR", () => {
    const noColor = paletteFor("dark", { NO_COLOR: "1" });
    const emptySessions = render(
      <SessionsScreen
        palette={noColor}
        sessions={[]}
        visibleSessions={[]}
        sessionTabs={[]}
        activeSessionTab={0}
        sessionFilter="missing"
        sessionCursor={0}
        columns={60}
        rows={20}
      />,
    );
    expect(emptySessions.lastFrame() ?? "").toContain(
      "No sessions match this filter.",
    );
    expect(emptySessions.lastFrame() ?? "").not.toMatch(/\u001b\[[0-9;]*m/);
    emptySessions.unmount();

    const agents = render(
      <AgentsScreen
        palette={noColor}
        tasks={[
          {
            id: "t1",
            sessionId: "s1",
            label: "Build",
            status: "running",
            createdAt: "2026-12-07T00:00:00Z",
          },
          {
            id: "t2",
            sessionId: "s1",
            label: "Lint",
            status: "failed",
            createdAt: "2026-12-07T00:00:00Z",
          },
        ]}
        taskCursor={1}
        taskDetailOpen={false}
        sessionExecutions={{}}
        teamRuns={[]}
        columns={80}
        rows={20}
      />,
    );
    const agentsFrame = agents.lastFrame() ?? "";
    agents.unmount();
    expect(agentsFrame).toContain("Build [running]");
    expect(agentsFrame).toContain("▸ ✗ Lint [failed]");
    expect(agentsFrame).not.toMatch(/\u001b\[[0-9;]*m/);

    const mcp = render(
      <McpScreen
        palette={noColor}
        mcpServers={[]}
        mcpCursor={0}
        mcpInspected={null}
        columns={60}
        rows={20}
      />,
    );
    expect(mcp.lastFrame() ?? "").toContain("No MCP servers configured.");
    mcp.unmount();
  });

  it("clamps sessionCursor against filtered sessions in state reducer", () => {
    let state = initialTuiState({ workspace: "/tmp", model: "test" });
    state = tuiReducer(state, {
      type: "sessions/set",
      sessions: [
        { id: "1", label: "alpha", updatedAt: "today" },
        { id: "2", label: "beta", updatedAt: "today" },
        { id: "3", label: "gamma", updatedAt: "today" },
      ],
    });
    state = tuiReducer(state, { type: "sessions/filter", value: "beta" });
    expect(state.sessionCursor).toBe(0);
    state = tuiReducer(state, { type: "sessions/cursor", delta: 1 });
    expect(state.sessionCursor).toBe(0);
  });
});
