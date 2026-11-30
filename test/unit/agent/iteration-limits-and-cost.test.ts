import { describe, it, expect } from "vitest";
import { DEFAULT_MAX_ITERATIONS } from "@/agent/iteration-constants";
import { quoteCost } from "@/config/budget";
import { estimateTeamCost } from "@/extension";
import type { TeamDefinition } from "@/agent/team-definition";

describe("Iteration Limits and Cost Estimation (Issue #286)", () => {
  it("maintains a shared iteration limit constant of 25", () => {
    expect(DEFAULT_MAX_ITERATIONS).toBe(25);
  });

  describe("quoteCost and estimateTeamCost", () => {
    it("quotes cost for known models with separate input and output rates", () => {
      const quote = quoteCost(
        "anthropic",
        "claude-3-5-sonnet-20241022",
        1000,
        500,
      );
      expect(quote.known).toBe(true);
      expect(quote.usd).toBeGreaterThan(0);
      expect(typeof quote.usd).toBe("number");
    });

    it("quotes unknown cost for unknown models, never $0", () => {
      const quote = quoteCost(
        "anthropic",
        "non-existent-unknown-model",
        1000,
        500,
      );
      expect(quote.known).toBe(false);
      expect(quote.usd).toBeNull();
    });

    it("estimateTeamCost returns realistic estimate for team with known models", () => {
      const team: TeamDefinition = {
        name: "test-known-team",
        description: "test team",
        defaults: { model: "claude-3-5-sonnet-20241022" },
        agents: [
          {
            id: "agent-1",
            name: "Agent 1",
            role: "worker",
            prompt: "do something",
            model: "claude-3-5-sonnet-20241022",
          },
        ],
        execution: { mode: "sequential" },
      };

      const result = estimateTeamCost(team);
      expect(result.agentCount).toBe(1);
      expect(result.estimatedTokens).toBe(3000);
      expect(result.estimatedCostUsd).not.toBe("$0");
      expect(result.estimatedCostUsd).not.toBe("unknown");
    });

    it("estimateTeamCost returns 'unknown' when any agent model is unknown, never $0", () => {
      const team: TeamDefinition = {
        name: "test-unknown-team",
        description: "test team",
        defaults: {},
        agents: [
          {
            id: "agent-1",
            name: "Agent 1",
            role: "worker",
            prompt: "do something",
            model: "unknown-private-model-id",
          },
        ],
        execution: { mode: "sequential" },
      };

      const result = estimateTeamCost(team);
      expect(result.agentCount).toBe(1);
      expect(result.estimatedCostUsd).toBe("unknown");
    });
  });
});
