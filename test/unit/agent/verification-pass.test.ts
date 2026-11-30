import { describe, expect, it } from "vitest";
import { shouldRunVerification } from "@/agent/verification-pass";

const base = {
  mutated: true,
  testsAlreadyRan: false,
  hasRunner: true,
  attemptsUsed: 0,
  iteration: 0,
  maxIterations: 25,
};

describe("shouldRunVerification", () => {
  it("runs once after a mutation when a runner exists", () => {
    expect(shouldRunVerification(base)).toBe(true);
  });

  it("skips when the model already ran tests", () => {
    expect(shouldRunVerification({ ...base, testsAlreadyRan: true })).toBe(
      false,
    );
  });

  it("skips when no files changed or no runner is detected", () => {
    expect(shouldRunVerification({ ...base, mutated: false })).toBe(false);
    expect(shouldRunVerification({ ...base, hasRunner: false })).toBe(false);
  });

  it("skips when the iteration budget cannot absorb a repair turn", () => {
    expect(
      shouldRunVerification({ ...base, iteration: 24, maxIterations: 25 }),
    ).toBe(false);
    expect(shouldRunVerification({ ...base, attemptsUsed: 1 })).toBe(false);
  });
});
