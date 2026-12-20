/**
 * Clean-VSIX browser runtime test.
 *
 * Packages the real extension, unpacks it into a disposable extension host,
 * starts Chromium with a CDP endpoint and verifies that the packaged
 * `champ.browserCheck` / `champ.browserVerify` commands resolve their runtime
 * dependencies and drive a real browser navigation.
 */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { runTests } from "@vscode/test-electron";
import { chromium } from "playwright";
import { pnpmInvocation } from "../helpers/pnpm-invocation";

const ROOT = path.resolve(__dirname, "../..");
const TIMEOUT = 600_000;
const RUNNER = path.join(ROOT, "test/e2e/fixtures/vsix-browser-runner.cjs");
// Opt-in: requires VS Code Electron (with DISPLAY/Xvfb on Linux), Playwright Chromium,
// `unzip`, and live network access to CHAMP_BROWSER_VERIFY_URL.
const RUN_VSIX_BROWSER_E2E = process.env.CHAMP_E2E_VSIX_BROWSER === "1";
let tmp = "";
let browser: ChildProcess | null = null;

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => resolve(port));
    });
  });
}

async function waitForCdp(port: number): Promise<void> {
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/version`);
      if (response.ok) return;
    } catch {
      // Chromium is still starting.
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`Chromium CDP endpoint did not start on port ${port}`);
}

describe.skipIf(!RUN_VSIX_BROWSER_E2E)("clean VSIX browser runtime", () => {
  beforeAll(async () => {
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), "champ-vsix-browser-"));
    fs.mkdirSync(path.join(tmp, "workspace"), { recursive: true });
    fs.mkdirSync(path.join(tmp, "markers"), { recursive: true });
    const vsix = path.join(tmp, "champ.vsix");
    const unpacked = path.join(tmp, "unpacked");
    fs.mkdirSync(unpacked, { recursive: true });

    const pnpm = pnpmInvocation();
    // `vsce` invokes the prepublish script through a shell, so expose the
    // resolved pnpm invocation on PATH for that child process. This keeps the
    // test working in shells where pnpm is only available via Corepack.
    const binDir = path.join(tmp, "bin");
    fs.mkdirSync(binDir, { recursive: true });
    const [pnpmBin, ...pnpmPrefix] = pnpm;
    fs.writeFileSync(
      path.join(binDir, "pnpm"),
      `#!/bin/sh\nexec ${JSON.stringify(pnpmBin)} ${pnpmPrefix
        .map((arg) => JSON.stringify(arg))
        .join(" ")} "$@"\n`,
      { mode: 0o755 },
    );
    execFileSync(
      pnpmBin,
      [
        ...pnpmPrefix,
        "exec",
        "vsce",
        "package",
        "--no-dependencies",
        "--out",
        vsix,
      ],
      {
        cwd: ROOT,
        encoding: "utf8",
        timeout: TIMEOUT,
        env: {
          ...process.env,
          PATH: `${binDir}${path.delimiter}${process.env.PATH ?? ""}`,
        },
      },
    );
    expect(fs.existsSync(vsix)).toBe(true);
    expect(fs.statSync(vsix).size).toBeGreaterThan(0);

    execFileSync("unzip", ["-q", vsix, "-d", unpacked], {
      cwd: tmp,
      timeout: TIMEOUT,
    });
    expect(
      fs.existsSync(path.join(unpacked, "extension", "dist", "extension.js")),
    ).toBe(true);
    expect(
      fs.existsSync(path.join(unpacked, "extension", "package.json")),
    ).toBe(true);

    const port = await freePort();
    browser = spawn(
      chromium.executablePath(),
      [
        "--headless=new",
        "--no-sandbox",
        "--disable-gpu",
        "--remote-allow-origins=*",
        `--remote-debugging-port=${port}`,
        `--user-data-dir=${path.join(tmp, "chromium")}`,
        "about:blank",
      ],
      { stdio: "ignore" },
    );
    await waitForCdp(port);
    (globalThis as { __champCdpUrl?: string }).__champCdpUrl =
      `http://127.0.0.1:${port}`;
  }, TIMEOUT);

  afterAll(async () => {
    if (browser && !browser.killed) {
      browser.kill("SIGTERM");
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, 5_000);
        browser?.once("exit", () => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
    if (tmp) {
      try {
        fs.rmSync(tmp, { recursive: true, force: true });
      } catch {
        // Chromium may still be releasing its profile directory on Windows.
      }
    }
  });

  it(
    "runs browser commands from a packaged extension in a clean Extension Host",
    async () => {
      const cdpUrl = (globalThis as { __champCdpUrl?: string }).__champCdpUrl;
      expect(cdpUrl).toBeDefined();

      const exitCode = await runTests({
        extensionDevelopmentPath: path.join(tmp, "unpacked", "extension"),
        extensionTestsPath: RUNNER,
        launchArgs: [
          path.join(tmp, "workspace"),
          "--no-sandbox",
          "--disable-gpu",
          "--disable-workspace-trust",
          "--disable-telemetry",
          "--skip-welcome",
          "--skip-release-notes",
          `--user-data-dir=${path.join(tmp, "vscode-user")}`,
          `--extensions-dir=${path.join(tmp, "vscode-extensions")}`,
        ],
        extensionTestsEnv: {
          ...process.env,
          CHAMP_BROWSER_PROTOCOL: "cdp",
          CHAMP_CDP_URL: cdpUrl,
          CHAMP_BROWSER_VERIFY_URL: "https://example.com",
          CHAMP_E2E_MARKER_DIR: path.join(tmp, "markers"),
        },
      });

      expect(exitCode).toBe(0);
    },
    TIMEOUT,
  );
});
