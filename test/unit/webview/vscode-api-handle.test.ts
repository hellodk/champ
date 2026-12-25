import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { readFileSync, existsSync } from "node:fs";
import path from "node:path";

/**
 * Regression tests for the blank-webview crash.
 *
 * VS Code allows acquireVsCodeApi() to be called EXACTLY ONCE per webview.
 * Inline HTML sets window.vscode; components.js (incl. chat-shell-bootstrap) must
 * read that handle and never acquire a second instance at module-evaluation time.
 */

const ROOT = path.resolve(__dirname, "../../..");
const COMPONENTS_JS = path.join(ROOT, "webview-ui/dist/components.js");
const BOOTSTRAP_SRC = path.join(ROOT, "webview-ui/src/chat-shell-bootstrap.ts");

interface VsCodeApi {
  postMessage: (msg: unknown) => void;
  getState: () => unknown;
  setState: (s: unknown) => void;
}

function installSingleUseApiStub(): {
  acquisitions: () => number;
  api: VsCodeApi;
} {
  let acquisitions = 0;
  const api: VsCodeApi = {
    postMessage: () => {},
    getState: () => ({}),
    setState: () => {},
  };
  (
    globalThis as unknown as { acquireVsCodeApi: () => VsCodeApi }
  ).acquireVsCodeApi = () => {
    acquisitions += 1;
    if (acquisitions > 1) {
      throw new Error(
        "An instance of the VS Code API has already been acquired",
      );
    }
    return api;
  };
  return { acquisitions: () => acquisitions, api };
}

function evaluateInGlobalScope(src: string): Error | null {
  try {
    new Function(src)();
    return null;
  } catch (err) {
    return err as Error;
  }
}

describe("webview VS Code API handle", () => {
  beforeEach(() => {
    delete (globalThis as unknown as Record<string, unknown>).vscode;
    delete (globalThis as unknown as Record<string, unknown>).acquireVsCodeApi;
  });

  afterEach(() => {
    delete (globalThis as unknown as Record<string, unknown>).vscode;
    delete (globalThis as unknown as Record<string, unknown>).acquireVsCodeApi;
  });

  it("chat shell bootstrap receives vscode from window, not acquireVsCodeApi", () => {
    const bootstrap = readFileSync(BOOTSTRAP_SRC, "utf8");
    expect(bootstrap).toContain("bootstrapChatShell(vscode");
    expect(bootstrap).not.toContain("acquireVsCodeApi");
  });

  it("components.js evaluates without acquiring the API when window.vscode is preset", () => {
    expect(
      existsSync(COMPONENTS_JS),
      "components.js missing — run `pnpm run build:webview`",
    ).toBe(true);

    const stub = installSingleUseApiStub();
    (window as unknown as { vscode: VsCodeApi }).vscode = stub.api;

    const componentsError = evaluateInGlobalScope(
      readFileSync(COMPONENTS_JS, "utf8"),
    );

    expect(componentsError).toBeNull();
    expect(stub.acquisitions()).toBe(0);
  });

  it("every panel component reads window.vscode before acquiring", () => {
    const panels = [
      "DiffOverlayPanel",
      "AgentGraphPanel",
      "McpMarketplacePanel",
      "TeamBuilderPanel",
      "RulesEditorPanel",
      "MemoryPanel",
      "OnboardingPanel",
      "SettingsPanel",
      "McpPanel",
      "AddModelDialogue",
      "ApprovalDialog",
    ];

    for (const panel of panels) {
      const src = readFileSync(
        path.join(ROOT, "webview-ui/src/components", `${panel}.tsx`),
        "utf8",
      );
      expect(
        /function getVsCode\(/.test(src),
        `${panel}.tsx must use a lazy getVsCode() function, not a module-level const`,
      ).toBe(true);
    }
  });
});
