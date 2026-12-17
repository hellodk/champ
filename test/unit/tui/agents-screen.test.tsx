import React from "react";
import { render } from "ink-testing-library";
import { describe, expect, it } from "vitest";
import { AgentsScreen } from "@/tui/screens/agents";
import { paletteFor } from "@/tui/theme";
import type { TuiTeamRunSummary } from "@/tui/runtime";

describe("AgentsScreen information hierarchy", () => {
  it("summarizes session activity without exposing generated session or run IDs", () => {
    const teamRuns: TuiTeamRunSummary[] = [
      {
        runId: "team-run-internal-71a9",
        teamName: "release team",
        status: "running",
        totalTokens: 1280,
        agents: [
          {
            id: "agent-internal-8821",
            name: "Builder",
            status: "running",
            tokenCount: 1280,
            model: "local-model",
          },
        ],
      },
    ];
    const view = render(
      <AgentsScreen
        palette={paletteFor("dark", {})}
        panelRows={[]}
        taskCursor={0}
        taskDetailOpen={false}
        sessionExecutions={{
          "session-internal-a": "running",
          "session-internal-b": "queued",
          "session-internal-c": "idle",
        }}
        teamRuns={teamRuns}
        columns={100}
      />,
    );
    const frame = view.lastFrame() ?? "";
    expect(frame).toContain("Session activity · 1 running · 1 queued");
    expect(frame).toContain("release team · running · 1280 tok");
    expect(frame).toContain("Builder [running]");
    expect(frame).not.toContain("session-internal-");
    expect(frame).not.toContain("team-run-internal-");
    expect(frame).not.toContain("agent-internal-");
    view.unmount();
  });
});
