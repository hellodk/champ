import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { runHooks } from "@/hooks/runner";

describe("runHooks", () => {
  let workspace: string;
  let homeHooks: string;

  beforeEach(() => {
    workspace = fs.mkdtempSync(path.join(os.tmpdir(), "champ-hooks-"));
    const champDir = path.join(workspace, ".champ");
    fs.mkdirSync(champDir, { recursive: true });
    homeHooks = path.join(champDir, "hooks.json");
  });

  afterEach(() => {
    fs.rmSync(workspace, { recursive: true, force: true });
  });

  it("blocks PreToolUse when hook exits 2", async () => {
    const denyScript = path.join(workspace, "deny.cjs");
    fs.writeFileSync(
      denyScript,
      'process.stderr.write("blocked by policy\\n"); process.exit(2);\n',
    );
    fs.writeFileSync(
      homeHooks,
      JSON.stringify({
        hooks: [
          {
            event: "PreToolUse",
            command: process.execPath,
            args: [denyScript],
          },
        ],
      }),
    );

    const envHome = process.env.HOME;
    const envUserProfile = process.env.USERPROFILE;
    process.env.HOME = workspace;
    process.env.USERPROFILE = workspace;
    try {
      const result = await runHooks(
        "PreToolUse",
        {
          tool: "run_terminal_cmd",
          args: { command: "echo hi" },
          workspaceRoot: workspace,
        },
        workspace,
      );
      expect(result.blocked).toContain("blocked");
    } finally {
      process.env.HOME = envHome;
      if (envUserProfile !== undefined) {
        process.env.USERPROFILE = envUserProfile;
      } else {
        delete process.env.USERPROFILE;
      }
    }
  });
});
