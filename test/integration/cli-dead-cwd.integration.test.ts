/**
 * Integration test for CLI startup from a deleted working directory — issue
 * #240. Runs the real dist/cli.js artifact, not mocked modules.
 */
import { execFileSync } from "child_process";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { buildCli, CLI_PATH, ROOT } from "../helpers/cli-harness";

const TIMEOUT = 30_000;
let createdDirs: string[] = [];

/** Run the CLI from a directory that is removed before node starts. */
function runFromDeletedCwd(args: string[]): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-dead-cwd-"));
  createdDirs.push(dir);
  return execFileSync(
    "bash",
    [
      "-c",
      'cd "$1" && rmdir "$1" && exec node "$2" "${@:3}"',
      "bash",
      dir,
      CLI_PATH,
      ...args,
    ],
    {
      cwd: ROOT,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    },
  );
}

beforeAll(async () => {
  await buildCli();
}, TIMEOUT);

afterAll(() => {
  for (const dir of createdDirs) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
  createdDirs = [];
});

describe("CLI startup from a deleted cwd", () => {
  it("--version exits without uv_cwd", () => {
    const out = runFromDeletedCwd(["--version"]);
    expect(out).toContain("champ ");
    expect(out).not.toContain("uv_cwd");
  });

  it("--help exits without uv_cwd", () => {
    const out = runFromDeletedCwd(["--help"]);
    expect(out).toContain("champ update");
    expect(out).not.toContain("uv_cwd");
  });
});
