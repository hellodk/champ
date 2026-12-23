import { describe, expect, it } from "vitest";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");
const SCRIPT = path.join(ROOT, "scripts/ci-resolve-ts-ci-scope.mjs");

function resolveScope(
  env: Record<string, string>,
  cwd: string,
): { ts_light: string; ts_matrix: string } {
  const out = execFileSync("node", [SCRIPT], {
    cwd,
    env: {
      PATH: process.env.PATH,
      HOME: process.env.HOME,
      ...env,
    },
    encoding: "utf8",
  });
  const result: Record<string, string> = {};
  for (const line of out.trim().split("\n")) {
    const [key, value] = line.split("=");
    result[key] = value;
  }
  return result as { ts_light: string; ts_matrix: string };
}

describe("ci-resolve-ts-ci-scope.mjs", () => {
  it("package.json on ci.yml filter list triggers substantive change path", () => {
    const ci = fs.readFileSync(
      path.join(ROOT, ".github/workflows/ci.yml"),
      "utf8",
    );
    expect(ci).toContain("ts_code:");
    expect(ci).toContain("ts_lock:");
    expect(ci).toContain("ts_pkg:");
    expect(ci).toContain("ci-resolve-ts-ci-scope.mjs");
    expect(ci).toMatch(/if: needs\.changes\.outputs\.ts_matrix == 'true'/);
    expect(ci).toMatch(/if: needs\.changes\.outputs\.ts_light == 'true'/);
  });

  it("detects version-only package.json bump", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-ci-scope-"));
    try {
      const pkg = {
        name: "champ",
        version: "2.22.1",
        scripts: { build: "tsc" },
      };
      execFileSync("git", ["init"], { cwd: dir });
      execFileSync("git", ["config", "user.email", "ci@test"], { cwd: dir });
      execFileSync("git", ["config", "user.name", "ci"], { cwd: dir });
      fs.writeFileSync(
        path.join(dir, "package.json"),
        `${JSON.stringify({ ...pkg, version: "2.22.0" }, null, 2)}\n`,
      );
      execFileSync("git", ["add", "package.json"], { cwd: dir });
      execFileSync("git", ["commit", "-m", "base"], { cwd: dir });
      const baseSha = execFileSync("git", ["rev-parse", "HEAD"], {
        cwd: dir,
        encoding: "utf8",
      }).trim();
      fs.writeFileSync(
        path.join(dir, "package.json"),
        `${JSON.stringify(pkg, null, 2)}\n`,
      );
      execFileSync("git", ["add", "package.json"], { cwd: dir });
      execFileSync("git", ["commit", "-m", "bump"], { cwd: dir });

      const scope = resolveScope(
        {
          TS_CODE: "false",
          TS_LOCK: "false",
          TS_PKG: "true",
          BASE_SHA: baseSha,
        },
        dir,
      );
      expect(scope).toEqual({ ts_light: "true", ts_matrix: "false" });
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("treats non-version package.json edits as full matrix", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-ci-scope-"));
    try {
      const basePkg = {
        name: "champ",
        version: "2.22.0",
        scripts: { build: "tsc" },
      };
      fs.writeFileSync(
        path.join(dir, "package.json"),
        `${JSON.stringify(basePkg, null, 2)}\n`,
      );
      execFileSync("git", ["init"], { cwd: dir });
      execFileSync("git", ["config", "user.email", "ci@test"], { cwd: dir });
      execFileSync("git", ["config", "user.name", "ci"], { cwd: dir });
      execFileSync("git", ["add", "package.json"], { cwd: dir });
      execFileSync("git", ["commit", "-m", "base"], { cwd: dir });
      const baseSha = execFileSync("git", ["rev-parse", "HEAD"], {
        cwd: dir,
        encoding: "utf8",
      }).trim();
      fs.writeFileSync(
        path.join(dir, "package.json"),
        `${JSON.stringify({ ...basePkg, scripts: { build: "tsc", test: "vitest" } }, null, 2)}\n`,
      );
      execFileSync("git", ["add", "package.json"], { cwd: dir });
      execFileSync("git", ["commit", "-m", "scripts"], { cwd: dir });

      const scope = resolveScope(
        {
          TS_CODE: "false",
          TS_LOCK: "false",
          TS_PKG: "true",
          BASE_SHA: baseSha,
        },
        dir,
      );
      expect(scope).toEqual({ ts_light: "true", ts_matrix: "true" });
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
