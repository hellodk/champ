/**
 * Explicit coordinator/specialist typing for teams. Roles are optional for
 * backward compatibility, but when declared they must be validated and must
 * change the agent's instruction set.
 */
import { describe, it, expect, vi } from "vitest";
import {
  resolveAgentRole,
  validateTeamRoles,
  roleInstruction,
  AGENT_ROLES,
} from "@/agent/team-roles";
import { TeamAgent } from "@/agent/team-agent";
import { SharedMemory } from "@/agent/shared-memory";
import type { LLMMessage } from "@/providers/types";
import { TeamLoader } from "@/agent/team-loader";

describe("team roles", () => {
  it("defaults specialists and recognises declared coordinators", () => {
    expect(AGENT_ROLES).toEqual(["coordinator", "specialist"]);
    expect(resolveAgentRole({ id: "a", dependsOn: [] })).toBe("specialist");
    expect(
      resolveAgentRole({ id: "a", dependsOn: [], agentRole: "coordinator" }),
    ).toBe("coordinator");
  });

  it("warns when a coordinator has no downstream agents", () => {
    const warnings = validateTeamRoles([
      { id: "lead", dependsOn: [], agentRole: "coordinator" },
      { id: "worker", dependsOn: ["lead"], agentRole: "specialist" },
    ]);
    expect(warnings).toEqual([]);

    const orphan = validateTeamRoles([
      { id: "lead", dependsOn: [], agentRole: "coordinator" },
    ]);
    expect(orphan).toEqual([
      "coordinator lead has no downstream agents to delegate to",
    ]);
  });

  it("warns when a specialist has downstream agents", () => {
    const warnings = validateTeamRoles([
      { id: "a", dependsOn: [] },
      { id: "b", dependsOn: ["a"] },
    ]);
    expect(warnings).toEqual([
      "specialist a has downstream agents but is not marked coordinator",
    ]);
  });

  it("gives coordinators and specialists different instructions", () => {
    expect(roleInstruction("coordinator")).toContain("delegate");
    expect(roleInstruction("specialist")).toContain("assigned task");
    expect(roleInstruction("coordinator")).not.toBe(
      roleInstruction("specialist"),
    );
  });

  it("parses and validates agentRole from team YAML", () => {
    const source = (role: string) => `name: Role Team
description: test
agents:
  - id: lead
    name: Lead
    role: Coordinator
    agentRole: ${role}
    systemPrompt: Plan the release
  - id: worker
    name: Worker
    role: Builder
    dependsOn: [lead]
    systemPrompt: Build the release
`;
    const loader = new TeamLoader();
    const team = loader.parseYaml(source("coordinator"), "/tmp/roles.yaml");
    expect(team.agents[0].agentRole).toBe("coordinator");
    expect(team.agents[1].agentRole).toBe("specialist");
    expect(() =>
      loader.parseYaml(source("captain"), "/tmp/roles.yaml"),
    ).toThrow(/agentRole/);
  });

  it("injects the declared role into the agent's system prompt", async () => {
    let messages: LLMMessage[] = [];
    const provider = {
      name: "role-provider",
      config: { provider: "role-provider" as const, model: "role-provider" },
      chat: async function* (msgs: LLMMessage[]) {
        messages = msgs;
        yield { type: "text" as const, text: "<output>ok</output>" };
        yield {
          type: "done" as const,
          usage: { inputTokens: 1, outputTokens: 1 },
        };
      },
      modelInfo: () => ({
        contextWindow: 100_000,
        maxOutputTokens: 1000,
        supportsToolUse: false,
        supportsImages: false,
        supportsStreaming: true,
        name: "role-provider",
        provider: "role-provider" as const,
      }),
      countTokens: (text: string) => Math.ceil(text.length / 4),
    };
    const agent = new TeamAgent(
      {
        id: "lead",
        name: "Lead",
        role: "Coordinator",
        agentRole: "coordinator",
        systemPrompt: "Plan the release.",
        dependsOn: [],
        condition: "",
        tools: [],
        model: "",
        maxTokens: 100,
        outputKey: "lead",
        outputFormat: "text",
        selfCritique: false,
        selfCritiqueMinContextWindow: 32768,
        subscribes: [],
      },
      provider as any,
      undefined,
      undefined,
      undefined,
      vi.fn(async () => true),
    );
    await agent.execute(
      { userRequest: "ship", context: [] },
      new SharedMemory(),
    );
    expect(messages[0]).toMatchObject({ role: "system" });
    expect(messages[0].content).toContain("delegate");
  });
});
