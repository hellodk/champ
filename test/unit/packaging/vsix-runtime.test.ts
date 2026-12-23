/**
 * TDD: Champ ships a protocol-neutral browser tool. Browser runtimes and
 * optional adapters stay outside the published artifacts.
 */
import { describe, expect, it } from "vitest";
import * as fs from "fs";

describe("vendor-neutral browser packaging", () => {
  it("does not declare Playwright as a mandatory runtime dependency", () => {
    const pkg = JSON.parse(fs.readFileSync("package.json", "utf8")) as {
      dependencies?: Record<string, string>;
      peerDependencies?: Record<string, string>;
      peerDependenciesMeta?: Record<string, { optional?: boolean }>;
    };

    expect(pkg.dependencies?.playwright).toBeUndefined();
    expect(pkg.peerDependencies?.playwright).toBeDefined();
    expect(pkg.peerDependenciesMeta?.playwright?.optional).toBe(true);
  });

  it("externalises optional browser adapters in the extension bundle", () => {
    const build = fs.readFileSync("esbuild.mjs", "utf8");
    const extensionOptions = build.slice(
      build.indexOf("const extensionOptions"),
      build.indexOf("// Headless entry"),
    );

    expect(extensionOptions).toContain("playwright");
    expect(extensionOptions).toContain("playwright-core");
    expect(extensionOptions).toContain("chromium-bidi");
  });

  it("documents that the VSIX carries no browser runtime", () => {
    const ignore = fs.readFileSync(".vscodeignore", "utf8");
    expect(ignore).toContain("no browser runtime");
  });

  it("runs E2E tests on routine CI platforms without provisioning Chromium", () => {
    const ci = fs.readFileSync(".github/workflows/ci.yml", "utf8");
    const e2e = ci.slice(ci.indexOf("e2e-tests:"), ci.indexOf("e2e-status:"));
    expect(e2e).toContain("runs-on: ubuntu-latest");
    expect(e2e).toContain("runs-on: windows-latest");
    expect(ci).toContain('matrix_os=["ubuntu-latest","windows-latest"]');
    expect(e2e).not.toContain("playwright install");
    expect(ci).toContain("name: E2E tests (macOS)");
    const nightly = fs.readFileSync(
      ".github/workflows/full-platform.yml",
      "utf8",
    );
    expect(nightly).toContain("macos-latest");
  });

  it("keeps the required E2E check name and skips devices queued over 3 minutes", () => {
    const ci = fs
      .readFileSync(".github/workflows/ci.yml", "utf8")
      .replace(/\r\n/g, "\n");
    expect(ci).toContain("name: E2E Tests\n");
    expect(ci).toMatch(
      /e2e-status:\s*\n\s*name: E2E Tests\s*\n\s*needs: \[changes, e2e-tests\]/,
    );
    expect(ci).toContain("scripts/ci-wait-or-skip-job.mjs");
    expect(ci).toContain("--max-queue-secs 180");
  });
});
