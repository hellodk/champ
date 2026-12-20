/**
 * In-extension browser setup and diagnostics.
 *
 * Browser runtimes are operator-supplied: the extension never downloads a
 * browser and never assumes a CLI or package manager is available.
 */
import {
  describeBrowserRuntime,
  readBrowserSettings,
  type BrowserRuntimeStatus,
  type BrowserSettings,
} from "../tools/browser-adapters";
import { browserTool } from "../tools/browser";
import type { Tool } from "../tools/types";

export interface BrowserProgress {
  report(value: { message?: string }): void;
}

export interface BrowserCommandOutcome {
  ok: boolean;
  message: string;
}

export interface BrowserCommandDeps {
  env?: Record<string, string | undefined>;
  readSettings?: (env: Record<string, string | undefined>) => BrowserSettings;
  describeRuntime?: (
    settings: BrowserSettings,
  ) => Promise<BrowserRuntimeStatus>;
  withProgress: (
    options: { title: string },
    task: (progress: BrowserProgress) => Promise<void>,
  ) => Promise<void>;
  showInformation: (message: string) => Promise<void> | void;
  showWarning: (message: string) => Promise<void> | void;
  showError: (message: string) => Promise<void> | void;
  showGuide?: (markdown: string) => Promise<void> | void;
  verifyTool?: Tool;
  verifyUrl?: string;
}

export type BrowserSetupDeps = BrowserCommandDeps;

function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function settingsFor(deps: BrowserCommandDeps): BrowserSettings {
  const env = deps.env ?? process.env;
  return deps.readSettings ? deps.readSettings(env) : readBrowserSettings(env);
}

/** Self-contained Markdown guide shown inside VS Code. */
export function browserSetupGuide(settings: BrowserSettings): string {
  return [
    "# Champ browser setup",
    "",
    "Champ does not download or bundle browser binaries. Supply an adapter and endpoint yourself.",
    "",
    "## Default: W3C WebDriver",
    "",
    "1. Install and start ChromeDriver, geckodriver, or a Selenium WebDriver server outside VS Code.",
    `2. Set \`CHAMP_WEBDRIVER_URL\` to its HTTP base URL (currently \`${settings.webdriverUrl}\`).`,
    '3. Optionally set `CHAMP_BROWSER_CAPABILITIES_JSON` to a JSON object of W3C capabilities (for example `{"browserName":"chrome"}`).',
    "",
    "## Other adapters",
    "",
    "- `CHAMP_BROWSER_PROTOCOL=remote` with `CHAMP_REMOTE_BROWSER_URL` for a Selenium Grid.",
    "- `CHAMP_BROWSER_PROTOCOL=cdp` with `CHAMP_CDP_URL` for an existing debug-enabled browser.",
    "- `CHAMP_BROWSER_PROTOCOL=playwright` with `CHAMP_PLAYWRIGHT_BROWSER` only if you installed a Playwright package yourself.",
    "",
    "Run `Champ: Browser Check` from the Command Palette to test the endpoint, then `Champ: Browser Verify` to navigate to a public page.",
  ].join("\n");
}

/** Diagnose the configured adapter and report a distinct success/failure outcome. */
export async function executeBrowserCheck(
  deps: BrowserCommandDeps,
): Promise<BrowserCommandOutcome> {
  try {
    let outcome: BrowserCommandOutcome | undefined;
    await deps.withProgress(
      { title: "Champ: Checking browser adapter" },
      async (progress) => {
        progress.report({ message: "Checking configured browser adapter…" });
        const settings = settingsFor(deps);
        const describe = deps.describeRuntime ?? describeBrowserRuntime;
        const status = await describe(settings);
        outcome = { ok: status.ok, message: status.message };
        if (status.ok) {
          await deps.showInformation(`Champ: ${status.message}`);
        } else {
          await deps.showWarning(
            `Champ: browser adapter unavailable. ${status.message} Run "Champ: Browser Setup" for operator instructions.`,
          );
        }
      },
    );
    return outcome ?? { ok: false, message: "Browser check did not complete." };
  } catch (err) {
    const outcome = {
      ok: false,
      message: `Champ: browser check failed: ${messageOf(err)}`,
    };
    await deps.showError(outcome.message);
    return outcome;
  }
}

/** Open an actionable setup guide inside the extension. */
export async function executeBrowserSetup(
  deps: BrowserCommandDeps,
): Promise<BrowserCommandOutcome> {
  try {
    let outcome: BrowserCommandOutcome | undefined;
    await deps.withProgress(
      { title: "Champ: Browser Setup" },
      async (progress) => {
        progress.report({ message: "Preparing browser setup guide…" });
        const guide = browserSetupGuide(settingsFor(deps));
        if (deps.showGuide) {
          await deps.showGuide(guide);
        } else {
          await deps.showInformation(guide);
        }
        outcome = { ok: true, message: "Champ: browser setup guide opened." };
        await deps.showInformation(
          "Champ: browser setup guide opened. Configure an adapter, then run Champ: Browser Check.",
        );
      },
    );
    return outcome ?? { ok: false, message: "Browser setup did not complete." };
  } catch (err) {
    const outcome = {
      ok: false,
      message: `Champ: browser setup failed: ${messageOf(err)}`,
    };
    await deps.showError(outcome.message);
    return outcome;
  }
}

/** Drive the real browser tool once so runtime resolution is verified end to end. */
export async function executeBrowserVerify(
  deps: BrowserCommandDeps,
): Promise<BrowserCommandOutcome> {
  const url =
    deps.verifyUrl ??
    process.env.CHAMP_BROWSER_VERIFY_URL ??
    "https://example.com";
  try {
    let outcome: BrowserCommandOutcome | undefined;
    await deps.withProgress(
      { title: "Champ: Verifying browser adapter" },
      async (progress) => {
        progress.report({ message: "Verifying browser adapter…" });
        const tool = deps.verifyTool ?? browserTool;
        const result = await tool.execute(
          { action: "goto", url },
          {
            workspaceRoot: process.cwd(),
            abortSignal: new AbortController().signal,
            reportProgress: (message) => progress.report({ message }),
            requestApproval: async () => true,
          },
        );
        outcome = { ok: result.success, message: result.output };
        if (result.success) {
          await deps.showInformation(
            `Champ: browser verification succeeded — ${result.output}`,
          );
        } else {
          await deps.showWarning(
            `Champ: browser verification failed: ${result.output}. Run "Champ: Browser Setup" for operator instructions.`,
          );
        }
      },
    );
    return (
      outcome ?? {
        ok: false,
        message: "Browser verification did not complete.",
      }
    );
  } catch (err) {
    const outcome = {
      ok: false,
      message: `Champ: browser verification failed: ${messageOf(err)}`,
    };
    await deps.showError(outcome.message);
    return outcome;
  }
}
