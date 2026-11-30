import { describe, expect, it } from "vitest";
import { summarizeSubagentResult } from "@/agent/subagent-summary";

describe("summarizeSubagentResult", () => {
  it("caps parent-visible summary length", () => {
    const long = "x".repeat(2500);
    const summary = summarizeSubagentResult("task", "file", {
      text: long,
      toolCalls: [
        {
          call: { id: "1", name: "edit_file", arguments: {} },
          result: {
            success: true,
            output: "ok",
            metadata: { filesModified: ["src/a.ts"] },
          },
        },
      ],
    });
    expect(summary.output.length).toBeLessThan(2300);
    expect(summary.output).toContain("src/a.ts");
    expect(summary.filesChanged).toEqual(["src/a.ts"]);
  });
});
