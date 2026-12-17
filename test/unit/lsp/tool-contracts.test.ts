import { describe, expect, it } from "vitest";
import {
  LSP_TOOL_CONTRACTS,
  LSP_TOOL_NAMES,
  LSP_VS_RETRIEVAL_GUIDANCE,
} from "@/lsp/tool-contracts";

describe("LSP tool contracts (A0)", () => {
  it("defines the LSP tools with unique snake_case names", () => {
    expect(LSP_TOOL_NAMES).toEqual([
      "lsp_diagnostics",
      "wait_for_diagnostics",
      "lsp_definition",
      "lsp_references",
      "lsp_document_symbols",
      "lsp_workspace_symbols",
    ]);
    expect(new Set(LSP_TOOL_NAMES).size).toBe(LSP_TOOL_NAMES.length);
  });

  it("marks all LSP tools read-only (no approval)", () => {
    for (const contract of LSP_TOOL_CONTRACTS) {
      expect(contract.requiresApproval).toBe(false);
      expect(contract.description.length).toBeGreaterThan(20);
      expect(contract.parameters.type).toBe("object");
    }
  });

  it("documents retrieval vs LSP guidance for agent prompts", () => {
    expect(LSP_VS_RETRIEVAL_GUIDANCE).toContain("codebase_search");
    expect(LSP_VS_RETRIEVAL_GUIDANCE).toContain("lsp_diagnostics");
  });
});
