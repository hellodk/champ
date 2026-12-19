import type { Tool } from "../tools/types";
import type { LspToolContract } from "./tool-contracts";

export function toolFromLspContract(
  contract: LspToolContract,
  execute: Tool["execute"],
): Tool {
  return {
    name: contract.name,
    description: contract.description,
    parameters: contract.parameters,
    requiresApproval: contract.requiresApproval,
    execute,
  };
}
