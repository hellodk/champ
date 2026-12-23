import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";
import { categorizeTool } from "@/tui/activity";

const LABELS = path.join(
  process.cwd(),
  "test/fixtures/tui/tool-family-labels-v1.json",
);

const INK_TO_RATATUI: Record<string, string> = {
  read: "FILE",
  edit: "FILE",
  search: "SEARCH",
  command: "SHELL",
  test: "TEST",
  git: "GIT",
  delegate: "DELEGATE",
  mcp: "MCP",
  web: "WEB",
  other: "TOOL",
};

type ToolFamilyEntry = {
  name: string;
  inkCategory: string;
  ratatuiFamily: string;
};

type LabelsFixture = {
  tools: ToolFamilyEntry[];
};

function loadLabels(): LabelsFixture {
  return JSON.parse(readFileSync(LABELS, "utf8")) as LabelsFixture;
}

describe("tool-family-labels-v1 (T.4 Ink ↔ Ratatui)", () => {
  const fx = loadLabels();

  it.each(fx.tools.map((t) => [t.name, t] as const))(
    "%s Ink category maps to documented Ratatui family label",
    (name, row) => {
      const ink = categorizeTool(name);
      expect(ink).toBe(row.inkCategory);
      const mapped = INK_TO_RATATUI[ink] ?? "TOOL";
      if (row.name.startsWith("lsp_")) {
        expect(row.ratatuiFamily).toBe("LSP");
        return;
      }
      if (row.name.startsWith("mcp_")) {
        expect(row.ratatuiFamily).toBe("MCP");
        return;
      }
      expect(row.ratatuiFamily).toBe(mapped);
    },
  );
});
