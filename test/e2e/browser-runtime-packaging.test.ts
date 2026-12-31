/**
 * End-to-end vendor-neutral packaging check: a production-only install must
 * run the default WebDriver path without a Playwright package or Chromium
 * binary being present.
 */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { execFileSync, spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { buildCli, CLI_PATH } from "../helpers/cli-harness";
import { pnpmInvocation } from "../helpers/pnpm-invocation";

const ROOT = path.resolve(__dirname, "../..");
const TIMEOUT = 300_000;
let tmp = "";
let tarball = "";

beforeAll(async () => {
  await buildCli();
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "champ-browser-pack-"));
  const packDir = path.join(tmp, "packed");
  fs.mkdirSync(packDir, { recursive: true });
  const pnpm = pnpmInvocation();
  const packOutput = execFileSync(
    pnpm[0],
    [...pnpm.slice(1), "pack", "--json", "--pack-destination", packDir],
    {
      cwd: ROOT,
      encoding: "utf8",
      shell: process.platform === "win32",
      env: {
        ...process.env,
        CHAMP_CLI_OUTFILE: path.join(tmp, "cli-pack.js"),
      },
    },
  );
  // pnpm prints lifecycle logs before the JSON report.
  const report = JSON.parse(packOutput.slice(packOutput.indexOf("{"))) as {
    filename: string;
  };
  tarball = report.filename;
}, TIMEOUT);

afterAll(() => {
  if (tmp) fs.rmSync(tmp, { recursive: true, force: true });
});

describe("clean production browser packaging", () => {
  it(
    "does not bundle browser runtime modules into the extension artifact",
    () => {
      // Keep this rebuild away from dist/cli.js: cli.test.ts reads that shared
      // artifact in another Vitest worker and must never see a partial write.
      execFileSync(process.execPath, ["esbuild.mjs"], {
        cwd: ROOT,
        encoding: "utf8",
        timeout: TIMEOUT,
        env: {
          ...process.env,
          CHAMP_CLI_OUTFILE: path.join(tmp, "cli-check.js"),
        },
      });
      const bundle = fs.readFileSync(
        path.join(ROOT, "dist/extension.js"),
        "utf8",
      );
      expect(bundle).not.toContain('require("playwright-core")');
      expect(bundle).not.toContain('require("playwright")');
    },
    TIMEOUT,
  );

  it(
    "runs default browser diagnostics without a browser binary",
    () => {
      const installDir = path.join(tmp, "install");
      fs.mkdirSync(installDir, { recursive: true });
      execFileSync("tar", ["-xzf", tarball, "-C", installDir], {
        cwd: installDir,
        encoding: "utf8",
        timeout: TIMEOUT,
      });

      const packageDir = path.join(installDir, "package");
      expect(fs.existsSync(path.join(packageDir, "node_modules"))).toBe(false);
      // v3 npm is metadata-only (#525); browser CLI behavior is exercised via local dist/cli.js.
      expect(fs.existsSync(path.join(packageDir, "dist", "cli.js"))).toBe(
        false,
      );
      const result = spawnSync(
        process.execPath,
        [CLI_PATH, "browser", "check"],
        {
          cwd: installDir,
          encoding: "utf8",
          timeout: 30_000,
          env: {
            ...process.env,
            CHAMP_WEBDRIVER_URL: "http://127.0.0.1:1",
          },
        },
      );
      const output = `${result.stdout ?? ""}${result.stderr ?? ""}`;
      expect(output).toContain("W3C WebDriver");
      expect(output).not.toContain("Cannot find module 'playwright'");
      expect(result.status).toBe(1);
    },
    TIMEOUT,
  );
});
