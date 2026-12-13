import { describe, expect, it } from "vitest";
import { render } from "ink-testing-library";
import {
  chatTranscriptWidth,
  ContextRail,
  shouldShowContextRail,
} from "@/tui/screens/context-rail";
import { paletteFor } from "@/tui/theme";

describe("responsive workspace context rail (#356)", () => {
  it("shows only on wide breakpoints and respects short terminal heights", () => {
    for (const columns of [60, 80, 100])
      expect(shouldShowContextRail(columns)).toBe(false);
    expect(shouldShowContextRail(120)).toBe(true);
    expect(shouldShowContextRail(140)).toBe(true);
    expect(shouldShowContextRail(120, 20)).toBe(false);
    expect(shouldShowContextRail(120, 28)).toBe(true);
    expect(chatTranscriptWidth(100)).toBe(96);
    expect(chatTranscriptWidth(120)).toBeGreaterThanOrEqual(80);
    expect(chatTranscriptWidth(120, 20)).toBe(116);
    expect(chatTranscriptWidth(120, 28)).toBe(82);
  });
  it("renders only supplied current-session context and changed-file summaries", () => {
    const view = render(
      <ContextRail
        palette={paletteFor("dark", { NO_COLOR: "1" })}
        workspace="/work/champ"
        model="qwen3-coder"
        provider="ollama"
        route="local"
        routingReason="healthy"
        permissionProfile="supervised"
        yoloMode
        contextPercent={36}
        runningTasks={2}
        queuedTasks={1}
        healthyMcp={3}
        totalMcp={4}
        changedFiles={["src/a.ts", "src/b.ts"]}
      />,
    );
    const frame = view.lastFrame() ?? "";
    for (const value of [
      "champ",
      "qwen3-coder",
      "ollama",
      "local (healthy)",
      "supervised · yolo",
      "36%",
      "2 running",
      "3/4 healthy",
      "src/a.ts",
    ])
      expect(frame).toContain(value);
    expect(frame).not.toContain("apiKey");
    expect(frame).not.toMatch(/\u001b\[[0-9;]*m/);
    view.unmount();
  });
  it("handles empty optional values without errors", () => {
    const view = render(
      <ContextRail
        palette={paletteFor("dark", {})}
        workspace=""
        model=""
        provider=""
        route=""
        permissionProfile=""
        contextPercent={0}
        runningTasks={0}
        queuedTasks={0}
        healthyMcp={0}
        totalMcp={0}
        changedFiles={[]}
      />,
    );
    expect(view.lastFrame() ?? "").toContain("None recorded");
    view.unmount();
  });
});
