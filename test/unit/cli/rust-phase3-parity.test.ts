import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const root = resolve(process.cwd());

describe("Rust CLI Phase 3 (TS deprecation)", () => {
  it("v3.0 removes champ-ts npm bin (#525)", () => {
    const plan = readFileSync(
      resolve(root, "docs/DEPRECATE_TS_CLI.md"),
      "utf8",
    );
    expect(plan).toMatch(/Phase 3 — Deprecate[\s\S]*v3\.0\.0/);
    expect(plan).toMatch(/CHAMP_INSTALL_TS=1.*removed/i);
    const pkg = JSON.parse(
      readFileSync(resolve(root, "package.json"), "utf8"),
    ) as { bin?: Record<string, string>; version: string };
    expect(pkg.version.startsWith("3.")).toBe(true);
    expect(pkg.bin?.["champ-ts"]).toBeUndefined();
    expect(pkg.bin?.champ).toBeUndefined();
  });

  it("install.sh defaults to Rust release binary without Node", () => {
    const installer = readFileSync(resolve(root, "scripts/install.sh"), "utf8");
    expect(installer).toMatch(/install_rust_from_github_release/);
    expect(installer).toMatch(/removed in v3/);
    expect(installer).toMatch(/CHAMP_INSTALL_TS/);
    expect(installer).toMatch(/no Node required/i);
  });

  it("release workflow publishes per-target Rust archives", () => {
    const wf = readFileSync(
      resolve(root, ".github/workflows/release.yml"),
      "utf8",
    );
    expect(wf).toMatch(/rust-binaries/);
    expect(wf).toMatch(/package-rust-release\.sh/);
    expect(wf).toMatch(/x86_64-unknown-linux-gnu/);
    expect(wf).toMatch(/x86_64-pc-windows-msvc/);
    expect(wf).toMatch(/x86_64-apple-darwin/);
  });

  it("ships G.5 release-install-smoke script", () => {
    const smoke = readFileSync(
      resolve(root, "scripts/release-install-smoke.sh"),
      "utf8",
    );
    expect(smoke).toMatch(/doctor/);
    expect(smoke).toMatch(/index --status/);
    expect(smoke).not.toMatch(/champ-ts/);
  });

  it("install.sh detects Windows MSVC triple for Git Bash / MSYS", () => {
    const installer = readFileSync(resolve(root, "scripts/install.sh"), "utf8");
    expect(installer).toMatch(/x86_64-pc-windows-msvc/);
    expect(installer).toMatch(/MINGW\* \| MSYS\* \| CYGWIN\*/);
    expect(installer).toMatch(/champ\.exe/);
  });
});
