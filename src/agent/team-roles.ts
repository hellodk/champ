/**
 * Explicit role typing for team agents.
 *
 * `role` in a team definition is free-form prose (e.g. "release manager").
 * `agentRole` is the behavioural contract the runner can enforce. It is
 * optional so existing team files keep working unchanged.
 */

export const AGENT_ROLES = ["coordinator", "specialist"] as const;
export type AgentRole = (typeof AGENT_ROLES)[number];

export interface RoleBearingAgent {
  id: string;
  dependsOn: string[];
  agentRole?: AgentRole;
}

export function resolveAgentRole(agent: RoleBearingAgent): AgentRole {
  return agent.agentRole ?? "specialist";
}

/** Structural warnings for one agent, surfaced before its run starts. */
export function validateAgentRole(
  agent: RoleBearingAgent,
  agents: RoleBearingAgent[],
): string[] {
  const role = resolveAgentRole(agent);
  const hasDownstream = agents.some((other) =>
    other.dependsOn.includes(agent.id),
  );
  const warnings: string[] = [];
  if (role === "coordinator" && !hasDownstream) {
    warnings.push(
      `coordinator ${agent.id} has no downstream agents to delegate to`,
    );
  }
  if (role === "specialist" && hasDownstream) {
    warnings.push(
      `specialist ${agent.id} has downstream agents but is not marked coordinator`,
    );
  }
  return warnings;
}

/** Structural warnings surfaced to the user before a team run starts. */
export function validateTeamRoles(agents: RoleBearingAgent[]): string[] {
  return agents.flatMap((agent) => validateAgentRole(agent, agents));
}

export function roleInstruction(role: AgentRole): string {
  if (role === "coordinator") {
    return (
      "You are a coordinator: you delegate work to downstream agents through " +
      "shared memory; do not perform specialist implementation work yourself."
    );
  }
  return (
    "You are a specialist. Complete only your assigned task and record the " +
    "result in shared memory for the coordinator."
  );
}
