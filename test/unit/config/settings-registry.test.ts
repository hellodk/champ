import { describe, expect, it } from "vitest";
import { CONFIG_KEYS } from "@/cli/config-editor";
import {
  SETTINGS_CATEGORIES,
  SETTINGS_REGISTRY,
  filterSettings,
  formatSettingValue,
  getSettingControl,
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

  it("derives inline control types and filters settings by label, description, category, and advanced flag", () => {
    expect(getSettingControl(getSettingDefinition("agent.yoloMode")!)).toBe(
      "toggle",
    );
    expect(
      getSettingControl(getSettingDefinition("agent.permissionProfile")!),
    ).toBe("select");
    expect(getSettingControl(getSettingDefinition("provider.baseUrl")!)).toBe(
      "text",
    );
    expect(
      getSettingControl({
        ...getSettingDefinition("provider")!,
        sensitive: true,
        control: undefined,
      }),
    ).toBe("secret");
    expect(
      getSettingControl({
        ...getSettingDefinition("provider")!,
        type: "number",
        control: undefined,
      }),
    ).toBe("number");

    const byLabel = filterSettings("injection");
    expect(byLabel.map((s) => s.key)).toContain("agent.promptGuard.enabled");

    const byCategory = filterSettings("Permissions");
    expect(byCategory.map((s) => s.key)).toEqual([
      "agent.permissionProfile",
      "agent.yoloMode",
      "agent.promptGuard.enabled",
    ]);

    // Raw keys only match when includeAdvanced is true
    expect(filterSettings("tui.transcript.showCost")).toEqual([]);
    expect(
      filterSettings("tui.transcript.showCost", { includeAdvanced: true }).map(
        (s) => s.key,
      ),
    ).toEqual(["tui.transcript.showCost"]);
  });
});
