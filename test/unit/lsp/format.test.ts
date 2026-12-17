import { describe, expect, it } from "vitest";
import {
  formatDiagnostics,
  formatLocationHits,
  formatSymbols,
} from "@/lsp/format";

describe("LSP format helpers", () => {
  it("formats empty location results", () => {
    expect(formatLocationHits("Definitions", [])).toBe(
      "Definitions: (no results)",
    );
  });

  it("formats diagnostics and symbols", () => {
    const diag = formatDiagnostics([
      {
        path: "src/a.ts",
        line: 2,
        character: 0,
        severity: "error",
        message: "Expected }",
        source: "ts",
      },
    ]);
    expect(diag).toContain("error src/a.ts:2:0 [ts]");

    const sym = formatSymbols([
      {
        name: "foo",
        kind: "Function",
        path: "src/a.ts",
        line: 10,
      },
    ]);
    expect(sym).toContain("Function foo @ src/a.ts:10");
  });
});
