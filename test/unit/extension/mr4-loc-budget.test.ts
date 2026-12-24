import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");

/**
 * MR-4 guardrails — raise only with an explicit waiver in a TS sunset / MR-4 PR.
 * Tracks the largest extension glue files while RpcAgentAdapter shrinks the TS agent loop.
 */
const CHAT_VIEW_PROVIDER_LINE_BUDGET = 1525;
const EXTENSION_TS_LINE_BUDGET = 5590;

function lineCount(relativePath: string): number {
  const lines = readFileSync(path.join(ROOT, relativePath), "utf8").split(
    /\r?\n/,
  );
  if (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
  return lines.length;
}

describe("MR-4 extension LOC budgets", () => {
  it("keeps chat-view-provider.ts within budget", () => {
    expect(lineCount("src/ui/chat-view-provider.ts")).toBeLessThanOrEqual(
      CHAT_VIEW_PROVIDER_LINE_BUDGET,
    );
  });

  it("keeps extension.ts within budget", () => {
    expect(lineCount("src/extension.ts")).toBeLessThanOrEqual(
      EXTENSION_TS_LINE_BUDGET,
    );
  });
});
