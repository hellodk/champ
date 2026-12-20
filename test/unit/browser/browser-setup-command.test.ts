/**
 * TDD: browser setup must be available from the extension itself, without
 * relying on the headless CLI or a project-local package manager.
 */
import { describe, expect, it, vi } from "vitest";
import {
  browserSetupGuide,
  executeBrowserCheck,
  executeBrowserSetup,
  executeBrowserVerify,
  type BrowserCommandDeps,
} from "@/browser/browser-setup-command";
import type {
  BrowserRuntimeStatus,
  BrowserSettings,
} from "@/tools/browser-adapters";

const SETTINGS: BrowserSettings = {
  protocol: "webdriver",
  webdriverUrl: "http://127.0.0.1:4444",
  playwrightBrowser: "chromium",
  capabilities: {},
  timeoutMs: 30_000,
};

const READY: BrowserRuntimeStatus = {
  protocol: "webdriver",
  endpoint: SETTINGS.webdriverUrl,
  ok: true,
  message: "W3C WebDriver endpoint ready at http://127.0.0.1:4444",
};

const UNAVAILABLE: BrowserRuntimeStatus = {
  ...READY,
  ok: false,
  message:
    "W3C WebDriver endpoint unavailable at http://127.0.0.1:4444. Start an adapter endpoint or set CHAMP_WEBDRIVER_URL.",
};

function harness(overrides: Partial<BrowserCommandDeps> = {}) {
  const progress = { report: vi.fn() };
  const deps: BrowserCommandDeps = {
    env: {},
    readSettings: () => SETTINGS,
    describeRuntime: async () => READY,
    withProgress: async (_options, task) => {
      await task(progress);
    },
    showInformation: vi.fn(async () => undefined),
    showWarning: vi.fn(async () => undefined),
    showError: vi.fn(async () => undefined),
    showGuide: vi.fn(async () => undefined),
    ...overrides,
  };
  return { deps, progress };
}

describe("browser setup guide", () => {
  it("explains operator-provided adapters without CLI or package-manager assumptions", () => {
    const guide = browserSetupGuide(SETTINGS);
    expect(guide).toContain("CHAMP_WEBDRIVER_URL");
    expect(guide).toContain("WebDriver");
    expect(guide).toContain("does not download");
    expect(guide).not.toMatch(/pnpm/i);
    expect(guide).not.toMatch(/\bchamp browser (check|install)\b/i);
  });
});

describe("executeBrowserCheck", () => {
  it("reports a ready adapter as success with progress", async () => {
    const { deps, progress } = harness();

    const outcome = await executeBrowserCheck(deps);

    expect(outcome).toEqual({
      ok: true,
      message: READY.message,
    });
    expect(progress.report).toHaveBeenCalledWith({
      message: "Checking configured browser adapter…",
    });
    expect(deps.showInformation).toHaveBeenCalledWith(
      expect.stringContaining(READY.message),
    );
    expect(deps.showWarning).not.toHaveBeenCalled();
    expect(deps.showError).not.toHaveBeenCalled();
  });

  it("reports an unavailable endpoint distinctly from success", async () => {
    const { deps } = harness({ describeRuntime: async () => UNAVAILABLE });

    const outcome = await executeBrowserCheck(deps);

    expect(outcome.ok).toBe(false);
    expect(outcome.message).toContain("CHAMP_WEBDRIVER_URL");
    expect(deps.showWarning).toHaveBeenCalledWith(
      expect.stringContaining(UNAVAILABLE.message),
    );
    expect(deps.showInformation).not.toHaveBeenCalled();
    expect(deps.showError).not.toHaveBeenCalled();
  });

  it("surfaces configuration errors as failures", async () => {
    const { deps } = harness({
      readSettings: () => {
        throw new Error("CHAMP_CDP_URL is required for cdp");
      },
    });

    const outcome = await executeBrowserCheck(deps);

    expect(outcome.ok).toBe(false);
    expect(outcome.message).toContain("CHAMP_CDP_URL");
    expect(deps.showError).toHaveBeenCalledWith(
      expect.stringContaining("browser check failed"),
    );
    expect(deps.showInformation).not.toHaveBeenCalled();
  });
});

describe("executeBrowserSetup", () => {
  it("opens a self-contained guide and reports success", async () => {
    const { deps, progress } = harness();

    const outcome = await executeBrowserSetup(deps);

    expect(outcome.ok).toBe(true);
    expect(progress.report).toHaveBeenCalledWith({
      message: "Preparing browser setup guide…",
    });
    expect(deps.showGuide).toHaveBeenCalledWith(
      expect.stringContaining("CHAMP_WEBDRIVER_URL"),
    );
    expect(deps.showInformation).toHaveBeenCalledWith(
      expect.stringContaining("setup guide"),
    );
    expect(deps.showError).not.toHaveBeenCalled();
  });

  it("reports a failure when the guide cannot be opened", async () => {
    const { deps } = harness({
      showGuide: () => {
        throw new Error("editor unavailable");
      },
    });

    const outcome = await executeBrowserSetup(deps);

    expect(outcome.ok).toBe(false);
    expect(deps.showError).toHaveBeenCalledWith(
      expect.stringContaining("browser setup failed"),
    );
    expect(deps.showInformation).not.toHaveBeenCalled();
  });
});

describe("executeBrowserVerify", () => {
  it("exercises the browser tool and reports a real navigation", async () => {
    const verifyTool = {
      execute: vi.fn(async () => ({
        success: true,
        output: "Successfully navigated to https://example.com",
      })),
    };
    const { deps, progress } = harness({ verifyTool: verifyTool as never });

    const outcome = await executeBrowserVerify(deps);

    expect(outcome).toEqual({
      ok: true,
      message: "Successfully navigated to https://example.com",
    });
    expect(verifyTool.execute).toHaveBeenCalledWith(
      expect.objectContaining({ action: "goto", url: "https://example.com" }),
      expect.objectContaining({ reportProgress: expect.any(Function) }),
    );
    expect(progress.report).toHaveBeenCalledWith({
      message: "Verifying browser adapter…",
    });
    expect(deps.showInformation).toHaveBeenCalled();
    expect(deps.showError).not.toHaveBeenCalled();
  });

  it("reports tool failures without claiming success", async () => {
    const verifyTool = {
      execute: vi.fn(async () => ({
        success: false,
        output: "Failed to navigate: browser is unavailable: refused",
      })),
    };
    const { deps } = harness({ verifyTool: verifyTool as never });

    const outcome = await executeBrowserVerify(deps);

    expect(outcome.ok).toBe(false);
    expect(outcome.message).toContain("browser is unavailable");
    expect(deps.showInformation).not.toHaveBeenCalled();
    expect(deps.showWarning).toHaveBeenCalledWith(
      expect.stringContaining("browser verification failed"),
    );
  });
});
