import { describe, expect, it } from "vitest";
import {
  SETTINGS_REGISTRY,
  serializeSettingsRegistry,
} from "../../../src/config/settings-registry";
import { collectCurrentSettingValues } from "../../../src/ui/webview-settings-bridge";
import { createDefaultOperationalStatus } from "../../../src/observability/operational-status";
import {
  createOperationalStatus,
  createProviderStatus,
  createSettingsRegistry,
} from "../../../src/ui/messages";
import { EditReviewTracker } from "@/agent/edit-review-tracker";
import { ThinkingTagRouter } from "@/providers/thinking-tag-router";
import { forwardStreamDeltaToWebview } from "@/ui/webview-tool-stream";
import type { ExtensionToWebviewMessage } from "@/ui/messages";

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

  it("operationalStatus and tool stream payloads never include credential fields", () => {
    const operational = createOperationalStatus(
      createDefaultOperationalStatus(),
    );
    const posted: ExtensionToWebviewMessage[] = [];
    forwardStreamDeltaToWebview(
      {
        thinkingTagRouter: new ThinkingTagRouter(),
        editTracker: new EditReviewTracker(),
        diffOverlayController: null,
        postMessage: (msg) => posted.push(msg),
        emitEditSummary: () => {},
      },
      { type: "text", text: "hello" },
    );
    for (const payload of [operational, ...posted]) {
      const json = JSON.stringify(payload);
      expect(json).not.toContain("apiKey");
      expect(json).not.toMatch(/sk-[a-zA-Z0-9]{8,}/);
    }
  });

  it("settings registry postMessage omits sensitive value keys even when present on disk", () => {
    const values = collectCurrentSettingValues(
      createDefaultOperationalStatus(),
    );
    const registry = createSettingsRegistry(values);
    expect(JSON.stringify(registry)).not.toMatch(/sk-[a-zA-Z0-9]{8,}/);
    for (const key of SETTINGS_REGISTRY.filter((d) => d.sensitive).map(
      (d) => d.key,
    )) {
      expect(registry.values ?? {}).not.toHaveProperty(key);
    }
  });
});
