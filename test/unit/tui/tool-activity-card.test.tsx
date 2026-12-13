import { describe, expect, it } from "vitest";
import { render } from "ink-testing-library";
import { ToolActivityCard } from "@/tui/screens/tool-activity-card";
import { paletteFor } from "@/tui/theme";
import type { ToolRecord } from "@/tui/tool-events";

describe("expandable TUI tool activity card (#358)", () => {
  const record: ToolRecord = {
    start: {
      id: "x",
      name: "read_file",
      args: JSON.stringify({ path: "src/a.ts" }),
    },
    result: {
      id: "x",
      name: "read_file",
      output: "contents",
      success: true,
      durationMs: 20,
      exitCode: 0,
    },
  };
  it("keeps the default card compact and exposes the expansion hint", () => {
    const view = render(
      <ToolActivityCard record={record} palette={paletteFor("dark", {})} />,
    );
    expect(view.lastFrame() ?? "").toContain("Ctrl-E expand details");
    expect(view.lastFrame() ?? "").not.toContain("arguments");
    view.unmount();
  });
  it("renders structured details only when explicitly expanded", () => {
    const view = render(
      <ToolActivityCard
        record={record}
        palette={paletteFor("dark", {})}
        expanded
      />,
    );
    expect(view.lastFrame() ?? "").toContain("target");
    expect(view.lastFrame() ?? "").toContain("exit code");
    view.unmount();
  });
});
