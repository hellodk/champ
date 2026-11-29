/**
 * Regression: the CLI entry and argument parser must share one --json usage
 * message, and the built bundle must report that message at runtime.
 * Packaging tests rebuild the bundle, so a second literal in the entry point
 * can ship stale text unnoticed (issue #252).
 */
import { describe, expect, it } from "vitest";
import { spawnSync } from "child_process";
import * as fs from "fs";
import * as path from "path";
import { buildCli } from "../../helpers/cli-harness";

const ROOT = process.cwd();
const STALE = "champ: --json only supports agent runs";
const CURRENT = "champ: --json only supports one-shot agent runs";

function collectSourceFiles(dir: string): string[] {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) return collectSourceFiles(full);
    return /\.(ts|tsx)$/.test(entry.name) ? [full] : [];
  });
}

describe("CLI bundle/source parity", () => {
  it("keeps a single canonical --json usage message in source", () => {
    const args = fs.readFileSync(path.join(ROOT, "src/cli/args.ts"), "utf8");
    const entry = fs.readFileSync(path.join(ROOT, "src/cli.ts"), "utf8");
    const staleSources = collectSourceFiles(path.join(ROOT, "src")).filter(
      (file) => fs.readFileSync(file, "utf8").includes(STALE),
    );

    expect(args).toContain(
      'export const JSON_MODE_ERROR = "--json only supports one-shot agent runs"',
    );
    expect(entry).toContain("champ: ${JSON_MODE_ERROR}");
    expect(staleSources).toEqual([]);
  });

  it("built bundle reports the current message", async () => {
    const cli = await buildCli();
    const result = spawnSync(process.execPath, [cli, "--json", "--sessions"], {
      cwd: ROOT,
      encoding: "utf8",
    });
    expect(result.status).toBe(2);
    expect(result.stderr).toContain(CURRENT);
    expect(result.stderr).not.toContain(STALE);
  });
});
