import React from "react";
import { render } from "ink-testing-library";
import { Box } from "@/tui/ink-style";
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
import { ModelsScreen } from "@/tui/screens/models";
import { initialOnboardingState } from "@/tui/screens/onboarding";
import {
  HelpScreen,
  McpScreen,
  PlanScreen,
  ReviewScreen,
  SessionsScreen,
  UsageScreen,
} from "@/tui/screens/secondary";
import { SettingsScreen } from "@/tui/screens/settings";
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
          badge="Auto"
          busy={false}
          queuedCount={0}
          hint={chatHint(false, columns)}
          columns={columns}
        />,
      );
      expect(composer.lastFrame() ?? "").toContain("Auto");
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
        panelRows={[
          {
            kind: "turn",
            task: {
              id: "t1",
              sessionId: "s1",
              label: "Build",
              status: "running",
              createdAt: "2026-12-07T00:00:00Z",
            },
          },
          {
            kind: "turn",
            task: {
              id: "t2",
              sessionId: "s1",
              label: "Lint",
              status: "failed",
              createdAt: "2026-12-07T00:00:00Z",
            },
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
    expect(agentsFrame).toContain("[turn] Build [running]");
    expect(agentsFrame).toContain("▸ ✗ [turn] Lint [failed]");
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

  it("clamps ChatComposer, SettingsScreen, PlanScreen, ReviewScreen, UsageScreen, and HelpScreen across widths and heights", () => {
    const palette = paletteFor("dark", { NO_COLOR: "1" });
    for (const columns of WIDTHS) {
      const composer = render(
        <Box width={columns}>
          <ChatComposer
            palette={palette}
            railColor="cyan"
            placeholder="working… type to queue next message with a very long prompt 日本語 🚀"
            lines={[
              "first line 日本語 🚀 " + "x".repeat(120),
              "second line " + "y".repeat(120),
            ]}
            badge="Auto"
            busy
            queuedCount={2}
            hint={chatHint(true, columns)}
            columns={columns}
          />
        </Box>,
      );
      const compLines = (composer.lastFrame() ?? "").split("\n");
      composer.unmount();
      for (const line of compLines) {
        expect(displayWidth(line)).toBeLessThanOrEqual(columns);
      }
    }

    for (const rows of HEIGHTS) {
      const settingsView = render(
        <SettingsScreen
          category="General"
          entries={[]}
          mcpServers={[]}
          workspace="/tmp/日本語-repo"
          routingMode="smart"
          model="qwen2.5-coder"
          policyProfile="supervised"
          columns={60}
          rows={rows}
          palette={palette}
          selectedIndex={0}
          searchQuery="a"
          searchActive={false}
          advanced
          inlineEdit={null}
          inlineEditSegments={{ before: "", at: " ", after: "" }}
        />,
      );
      const sFrame = settingsView.lastFrame() ?? "";
      settingsView.unmount();
      expect(sFrame).toContain("Search: a");

      const plan = Array.from({ length: 20 }, (_, i) => ({
        id: `p-${i}`,
        text: `Step ${i + 1} 日本語 🚀`,
        status: (i === 0 ? "done" : "pending") as "done" | "pending",
      }));
      const planView = render(
        <PlanScreen
          palette={palette}
          plan={plan}
          taskCursor={15}
          columns={60}
          rows={rows}
        />,
      );
      const pFrame = planView.lastFrame() ?? "";
      planView.unmount();
      expect(pFrame).toContain("▸ 16. [pending] Step 16");

      const reviewView = render(
        <ReviewScreen
          palette={palette}
          reviews={[
            {
              id: "rev-1",
              status: "conflicting",
              files: 1,
              summary: "Long summary " + "x".repeat(100),
              conflictReasons: { "src/very/long/path.ts": "modified locally" },
            },
          ]}
          reviewCursor={0}
          columns={60}
          rows={rows}
        />,
      );
      expect(reviewView.lastFrame() ?? "").toContain("conflicting");
      reviewView.unmount();

      const usageView = render(
        <UsageScreen
          palette={palette}
          usage={Array.from({ length: 20 }, (_, i) => ({
            at: "2026-12-07T00:00:00Z",
            model: "qwen2.5-coder",
            provider: "ollama",
            inputTokens: 100 + i,
            outputTokens: 50,
            cacheReadTokens: 0,
            cacheWriteTokens: 0,
            costUsd: 0,
            costSource: "local" as const,
            latencyMs: 200,
          }))}
          taskCursor={12}
          columns={60}
          rows={rows}
        />,
      );
      expect(usageView.lastFrame() ?? "").toContain("20 turns");
      usageView.unmount();
    }

    const helpView = render(
      <HelpScreen palette={palette} advancedHelp columns={60} />,
    );
    const helpLines = (helpView.lastFrame() ?? "").split("\n");
    helpView.unmount();
    for (const line of helpLines) {
      expect(displayWidth(line)).toBeLessThanOrEqual(60);
    }
  });

  it("hides raw IDs in default ModelsScreen and AgentsScreen and exposes details on drill-down (#340)", () => {
    const palette = paletteFor("dark", { NO_COLOR: "1" });
    const endpoints = [
      {
        id: "ep_secret_internal_1",
        name: "Local Ollama",
        provider: "ollama",
        baseUrl: "http://localhost:11434",
        hasCredential: false,
        models: ["qwen2.5-coder:32b"],
        modelDetails: {
          "qwen2.5-coder:32b": {
            pinned: true,
            context: 32768,
            evidence: "probe",
            status: "ready",
          },
        },
      },
    ];

    for (const columns of [60, 80, 100, 140]) {
      const modelsDefault = render(
        <ModelsScreen
          palette={palette}
          onboarding={initialOnboardingState()}
          endpoints={endpoints}
          selectedEndpointId="ep_secret_internal_1"
          selectedModel="qwen2.5-coder:32b"
          routing={{ mode: "auto", reason: "local-first" }}
          providerStatus={{ state: "connected", name: "Local Ollama" }}
          cursor={0}
          endpoint={endpoints[0]}
          modelPicker={{ open: false, filter: "", cursor: 0 }}
          filteredModels={endpoints[0].models}
          modelDetailsInspect={false}
          setup={{
            name: "",
            provider: "ollama",
            baseUrl: "",
            credentialId: "",
            apiKey: "",
            model: "",
            open: false,
          }}
          editingEndpointId={null}
          setupField="name"
          setupCursor={0}
          columns={columns}
          rows={28}
        />,
      );
      const mFrame = modelsDefault.lastFrame() ?? "";
      modelsDefault.unmount();
      expect(mFrame).toContain("Local Ollama (ollama)");
      expect(mFrame).toContain("Health: connected");
      expect(mFrame).not.toContain("ep_secret_internal_1");

      const agentsDefault = render(
        <AgentsScreen
          palette={palette}
          panelRows={[
            {
              kind: "turn",
              task: {
                id: "task_raw_id_99",
                sessionId: "sess_raw_id_88",
                label: "Audit workspace",
                status: "done",
                createdAt: "2026-12-07T00:00:00Z",
              },
            },
          ]}
          taskCursor={0}
          taskDetailOpen={false}
          sessionExecutions={{}}
          teamRuns={[]}
          columns={columns}
          rows={28}
        />,
      );
      const aDefault = agentsDefault.lastFrame() ?? "";
      agentsDefault.unmount();
      expect(aDefault).toContain("Audit workspace [done]");
      expect(aDefault).not.toContain("task_raw_id_99");
      expect(aDefault).not.toContain("sess_raw_id_88");

      const agentsDetail = render(
        <AgentsScreen
          palette={palette}
          panelRows={[
            {
              kind: "turn",
              task: {
                id: "task_raw_id_99",
                sessionId: "sess_raw_id_88",
                label: "Audit workspace",
                status: "done",
                createdAt: "2026-12-07T00:00:00Z",
              },
            },
          ]}
          taskCursor={0}
          taskDetailOpen
          sessionExecutions={{}}
          teamRuns={[]}
          columns={columns}
          rows={28}
        />,
      );
      const aDetail = agentsDetail.lastFrame() ?? "";
      agentsDetail.unmount();
      expect(aDetail).toContain("task_raw_id_99");
      expect(aDetail).toContain("sess_raw_id_88");
    }

    const emptyModels = render(
      <ModelsScreen
        palette={palette}
        onboarding={initialOnboardingState()}
        endpoints={[]}
        routing={{ mode: "manual" }}
        providerStatus={{ state: "unavailable", detail: "connection refused" }}
        cursor={0}
        modelPicker={{ open: false, filter: "", cursor: 0 }}
        filteredModels={[]}
        modelDetailsInspect={false}
        setup={{
          name: "",
          provider: "ollama",
          baseUrl: "",
          credentialId: "",
          apiKey: "",
          model: "",
          open: false,
        }}
        editingEndpointId={null}
        setupField="name"
        setupCursor={0}
        columns={60}
        rows={20}
      />,
    );
    const eFrame = emptyModels.lastFrame() ?? "";
    emptyModels.unmount();
    expect(eFrame).toContain("No providers configured.");
    expect(eFrame).toContain("unavailable");
  });
});
