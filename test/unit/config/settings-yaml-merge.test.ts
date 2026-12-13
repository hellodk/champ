import { describe, expect, it } from "vitest";
import { readConfigValueFromYaml, upsertConfigValueInYaml } from "@/config/yaml-writer";

describe("registry settings YAML updates (#336)", () => {
  it("merges a nested value without deleting siblings or changing unrelated sections", () => {
    const before = "agent:\n  permissionProfile: supervised\n  maxIterations: 8\nproviders:\n  ollama:\n    model: qwen3:8b\n";
    const after = upsertConfigValueInYaml(before, "agent.permissionProfile", "read-only");
    expect(readConfigValueFromYaml(after, "agent.permissionProfile")).toBe("read-only");
    expect(readConfigValueFromYaml(after, "agent.maxIterations")).toBe(8);
    expect(readConfigValueFromYaml(after, "providers.ollama.model")).toBe("qwen3:8b");
  });
  it("rejects unsafe dotted paths, scalar parents and malformed YAML", () => {
    expect(() => upsertConfigValueInYaml("agent: value\n", "agent.permissionProfile", "read-only")).toThrow(/not an object/);
    expect(() => upsertConfigValueInYaml("", "__proto__.polluted", "yes")).toThrow(/Unsafe/);
    expect(() => upsertConfigValueInYaml("agent: [\n", "agent.mode", "ask")).toThrow(/Cannot parse/);
  });
  it("does not expose objects as editable values", () => {
    expect(readConfigValueFromYaml("provider:\n  apiKey: secret\n", "provider")).toBeUndefined();
    expect(readConfigValueFromYaml("agent:\n  yoloMode: true\n", "agent.yoloMode")).toBe(true);
  });
});
