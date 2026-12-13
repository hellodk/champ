/**
 * Headless / CLI stubs until A2 LSP pool ships.
 */
import type { Tool, ToolExecutionContext, ToolResult } from "../tools/types";
import { toolFromLspContract } from "./register-from-contract";
import { LSP_TOOL_CONTRACTS } from "./tool-contracts";

const UNAVAILABLE =
  "LSP tools require a language server. In VS Code, Champ registers live LSP tools. " +
  "Headless support is planned via `.champ/lsp.yaml` (see docs/plans/CODING_INTELLIGENCE_PLATFORM_PLAN.md).";

async function stubExecute(
  _args: Record<string, unknown>,
  _context: ToolExecutionContext,
): Promise<ToolResult> {
  return { success: false, output: UNAVAILABLE };
}

/** Same tool names/schemas as the IDE; execute returns a clear unavailable message. */
export function createHeadlessLspStubTools(): Tool[] {
  return LSP_TOOL_CONTRACTS.map((contract) =>
    toolFromLspContract(contract, stubExecute),
  );
}
