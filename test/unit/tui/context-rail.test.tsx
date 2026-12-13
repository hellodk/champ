import { describe, expect, it } from "vitest";
import { render } from "ink-testing-library";
import { ContextRail } from "@/tui/screens/context-rail";
import { paletteFor } from "@/tui/theme";

describe("responsive workspace context rail (#356)", () => {
  it("renders only supplied current-session context and changed-file summaries", () => {
    const view = render(<ContextRail palette={paletteFor("dark", {})} workspace="/work/champ" model="qwen3-coder" provider="ollama" route="local" permissionProfile="supervised" contextPercent={36} runningTasks={2} queuedTasks={1} healthyMcp={3} totalMcp={4} changedFiles={["src/a.ts", "src/b.ts"]} />);
    const frame = view.lastFrame() ?? "";
    for (const value of ["champ", "qwen3-coder", "ollama", "local", "supervised", "36%", "2 running", "3/4 healthy", "src/a.ts"]) expect(frame).toContain(value);
    expect(frame).not.toContain("apiKey");
    view.unmount();
  });
  it("handles empty optional values without errors", () => {
    const view = render(<ContextRail palette={paletteFor("dark", {})} workspace="" model="" provider="" route="" permissionProfile="" contextPercent={0} runningTasks={0} queuedTasks={0} healthyMcp={0} totalMcp={0} changedFiles={[]} />);
    expect(view.lastFrame() ?? "").toContain("None recorded");
    view.unmount();
  });
});
