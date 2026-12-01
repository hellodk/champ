import { describe, expect, it } from "vitest";
import { normalizeConfiguredMaxIterations } from "@/agent/max-iterations";

describe("normalizeConfiguredMaxIterations", () => {
  it("uses 50 when the setting is missing or invalid", () => {
    expect(normalizeConfiguredMaxIterations(undefined)).toBe(50);
    expect(normalizeConfiguredMaxIterations(0)).toBe(50);
    expect(normalizeConfiguredMaxIterations(1.5)).toBe(50);
    expect(normalizeConfiguredMaxIterations("50")).toBe(50);
  });

  it("keeps an in-range integer and clamps the setting maximum", () => {
    expect(normalizeConfiguredMaxIterations(1)).toBe(1);
    expect(normalizeConfiguredMaxIterations(40)).toBe(40);
    expect(normalizeConfiguredMaxIterations(100)).toBe(100);
    expect(normalizeConfiguredMaxIterations(250)).toBe(100);
  });
});
