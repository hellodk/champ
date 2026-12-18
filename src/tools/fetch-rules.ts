/**
 * fetch_rules tool: retrieves `agent-requested` (or named) project/user rules
 * from the active RulesEngine or `.champ/rules/*.md`.
 */
import * as path from "path";
import { RulesEngine } from "../rules/rules-engine";
import type { Tool, ToolExecutionContext, ToolResult } from "./types";

async function resolveEngine(
  context: ToolExecutionContext,
): Promise<RulesEngine> {
  if (context.rulesEngine) return context.rulesEngine;
  const engine = new RulesEngine(context.workspaceRoot);
  try {
    await engine.loadRulesFromDirectory(
      path.join(context.workspaceRoot, ".champ", "rules"),
    );
  } catch {
    // Missing rules dir is expected when unconfigured.
  }
  return engine;
}

export const fetchRulesTool: Tool = {
  name: "fetch_rules",
  description:
    "Fetch project or team rules by name (especially `agent-requested` rules), or omit `name` to list all available rules.",
  parameters: {
    type: "object",
    properties: {
      name: {
        type: "string",
        description:
          "Optional rule name to retrieve. Omit to list available rule names and types.",
      },
    },
    required: [],
  },
  requiresApproval: false,

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const engine = await resolveEngine(context);
    const requested = typeof args.name === "string" ? args.name.trim() : "";
    if (!requested) {
      const all = engine.listRules();
      if (all.length === 0) {
        return {
          success: true,
          output: "No project or team rules are configured in this workspace.",
        };
      }
      const list = all
        .map(
          (r) =>
            `- ${r.name} (type=${r.type}, source=${r.source}${r.glob ? `, glob=${r.glob}` : ""})`,
        )
        .join("\n");
      return {
        success: true,
        output: `Available rules (${all.length}):\n${list}`,
      };
    }

    const rule = engine.getRule(requested);
    if (!rule) {
      const available = engine
        .listRules()
        .map((r) => r.name)
        .join(", ");
      return {
        success: false,
        output: available
          ? `Rule "${requested}" not found. Available rules: ${available}`
          : `Rule "${requested}" not found (no rules loaded).`,
      };
    }

    return {
      success: true,
      output: `# Rule: ${rule.name} (${rule.type})\n\n${rule.content}`,
    };
  },
};
