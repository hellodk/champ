import { describe, expect, it } from "vitest";
import {
  SETTINGS_REGISTRY,
  serializeSettingsRegistry,
} from "../../../src/config/settings-registry";
import { collectCurrentSettingValues } from "../../../src/ui/webview-settings-bridge";
import { createDefaultOperationalStatus } from "../../../src/observability/operational-status";
import {
  createProviderStatus,
  createSettingsRegistry,
} from "../../../src/ui/messages";

describe("W-WV W.3 — secrets must not cross extension→webview postMessage", () => {
  it("omits sensitive registry keys from collectCurrentSettingValues", () => {
    const values = collectCurrentSettingValues(
      createDefaultOperationalStatus(),
    );
    const sensitiveKeys = SETTINGS_REGISTRY.filter((d) => d.sensitive).map(
      (d) => d.key,
    );
    for (const key of sensitiveKeys) {
      expect(values).not.toHaveProperty(key);
    }
    expect(JSON.stringify(values)).not.toMatch(/sk-[a-zA-Z0-9]{8,}/);
  });

  it("serializeSettingsRegistry ships metadata only (no credential values)", () => {
    const serialized = serializeSettingsRegistry();
    expect(serialized.length).toBeGreaterThan(0);
    for (const entry of serialized) {
      expect(entry).not.toHaveProperty("apiKey");
      expect(entry).not.toHaveProperty("value");
      expect(typeof entry.key).toBe("string");
      expect(typeof entry.sensitive).toBe("boolean");
    }
  });

  it("extension→webview status payloads never include apiKey fields", () => {
    const provider = createProviderStatus({
      state: "ready",
      providerName: "openai",
      modelName: "gpt-4o",
      available: [],
    });
    const registry = createSettingsRegistry({ "indexing.enabled": true });
    for (const payload of [provider, registry]) {
      expect(JSON.stringify(payload)).not.toContain("apiKey");
      expect(JSON.stringify(payload)).not.toMatch(/sk-[a-zA-Z0-9]{8,}/);
    }
  });
});
