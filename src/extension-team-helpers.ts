import * as vscode from "vscode";
import { quoteCost } from "./config/budget";
import type { PolicyEngine } from "./policy/engine";
import type { AuditLog } from "./observability/audit-log";
import type { TeamRunOptions } from "./agent/team-runner";
import type { PermissionProfile } from "./policy/profiles";
import type { TeamDefinition } from "./agent/team-definition";

export function createTeamRunOptionsBuilder(
  policy: PolicyEngine,
  audit: AuditLog,
  onBeforeMutation?: (paths: string[]) => Promise<void>,
) {
  return function buildTeamRunOptions(
    base: Partial<TeamRunOptions>,
  ): TeamRunOptions {
    const cfg = vscode.workspace.getConfiguration("champ");
    const permissionProfile = cfg.get<PermissionProfile>("permissionProfile");

    const defaultApproval = async (
      description: string,
      agentId: string,
      preview?: { type: "diff" | "command"; content: string; label?: string },
    ): Promise<boolean> => {
      const yolo = cfg.get<boolean>("yoloMode", false);
      if (yolo) return true;
      const choice = await vscode.window.showInformationMessage(
        `[Team agent "${agentId}"] Approval required: ${description}`,
        preview?.content
          ? { modal: true, detail: preview.content.slice(0, 1500) }
          : { modal: true },
        "Approve",
        "Deny",
      );
      return choice === "Approve";
    };

    return {
      ...base,
      permissionProfile: base.permissionProfile ?? permissionProfile,
      requestApproval: base.requestApproval ?? defaultApproval,
      auditLog: base.auditLog ?? audit,
      executionContext: {
        policy,
        auditLog: base.auditLog ?? audit,
        onBeforeMutation,
        ...base.executionContext,
      },
    };
  };
}

export function estimateTeamCost(team: TeamDefinition): {
  agentCount: number;
  estimatedTokens: number;
  estimatedCostUsd: string;
} {
  const AVG_INPUT_PER_AGENT = 2500;
  const AVG_OUTPUT_PER_AGENT = 500;
  const agentCount = team.agents.length;
  const estimatedTokens =
    agentCount * (AVG_INPUT_PER_AGENT + AVG_OUTPUT_PER_AGENT);

  let totalCost = 0;
  let hasUnknown = false;
  for (const agent of team.agents) {
    const rawModel = agent.model || team.defaults.model || "";
    const provider = rawModel.includes("/")
      ? rawModel.split("/")[0]
      : "anthropic";
    const model = rawModel.includes("/")
      ? rawModel.split("/").slice(1).join("/")
      : rawModel;
    const quote = quoteCost(
      provider,
      model,
      AVG_INPUT_PER_AGENT,
      AVG_OUTPUT_PER_AGENT,
    );
    if (quote.usd !== null && quote.known) {
      totalCost += quote.usd;
    } else {
      hasUnknown = true;
    }
  }
  const estimatedCostUsd = hasUnknown
    ? "unknown"
    : totalCost < 0.01
      ? "< $0.01"
      : `~$${totalCost.toFixed(2)}`;
  return { agentCount, estimatedTokens, estimatedCostUsd };
}
