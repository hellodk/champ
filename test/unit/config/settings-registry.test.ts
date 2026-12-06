import { describe, expect, it } from "vitest";
import { CONFIG_KEYS } from "@/cli/config-editor";
import {
  SETTINGS_CATEGORIES,
  SETTINGS_REGISTRY,
  formatSettingValue,
  getSettingDefinition,
  settingsForCategory,
  validateSettingInput,
} from "@/config/settings-registry";

describe("settings registry", () => {
  it("stays in 1:1 parity with CONFIG_KEYS and maps every key to an existing store", () => {
    expect(SETTINGS_REGISTRY.map((s) => s.key)).toEqual(
      CONFIG_KEYS.map((k) => k.key),
    );
    for (const def of SETTINGS_REGISTRY) {
      expect(["config.yaml", "providers.json"]).toContain(def.store);
      expect(SETTINGS_CATEGORIES).toContain(def.category);
      expect(def.label.length).toBeGreaterThan(0);
      expect(def.description.length).toBeGreaterThan(0);
    }
  });

  it("validates enum, boolean, and URL settings cleanly", () => {
    const profile = getSettingDefinition("agent.permissionProfile")!;
    expect(validateSettingInput(profile, "supervised")).toBeNull();
    expect(validateSettingInput(profile, "invalid")).toContain("expected");

    const yolo = getSettingDefinition("agent.yoloMode")!;
    expect(validateSettingInput(yolo, "true")).toBeNull();
    expect(validateSettingInput(yolo, "yes")).toContain("invalid boolean");

    const url = getSettingDefinition("provider.baseUrl")!;
    expect(validateSettingInput(url, "http://localhost:11434")).toBeNull();
    expect(validateSettingInput(url, "ftp://bad")).toContain(
      "http:// or https://",
    );
  });

  it("groups settings by intent category and formats defaults safely", () => {
    const perms = settingsForCategory("Permissions");
    expect(perms.map((s) => s.key)).toEqual([
      "agent.permissionProfile",
      "agent.yoloMode",
      "agent.promptGuard.enabled",
    ]);
    const def = getSettingDefinition("tui.transcript.verbosity");
    expect(formatSettingValue(def, "")).toBe("(default: medium)");
    expect(formatSettingValue(def, "high")).toBe("high");
    expect(
      formatSettingValue({ ...def!, sensitive: true }, "secret-value"),
    ).toBe("••••••••");
  });
});
