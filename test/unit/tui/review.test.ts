import { describe, expect, it } from "vitest";
import { toTuiReviewSummaries } from "@/tui/review";

describe("TUI review summaries", () => {
  it("attaches a capped hunk preview for each recorded edit", () => {
    const [summary] = toTuiReviewSummaries([
      {
        id: "rev_1",
        status: "pending",
        edits: [
          {
            path: "src/a.ts",
            oldContent: "const old = 1;\n",
            newContent: "const next = 2;\n",
          },
        ],
      },
    ]);
    expect(summary.files).toBe(1);
    expect(summary.summary).toBe("src/a.ts");
    expect(summary.diffs?.[0].path).toBe("src/a.ts");
    expect(summary.diffs?.[0].diff).toContain("-const old = 1;");
    expect(summary.diffs?.[0].diff).toContain("+const next = 2;");
  });
});
