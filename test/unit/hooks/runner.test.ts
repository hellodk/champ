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
    const denyScript = path.join(workspace, "deny.sh");
    fs.writeFileSync(
      denyScript,
      '#!/bin/sh\ncat >/dev/null\nprintf "blocked by policy\\n" >&2\nexit 2\n',
      { mode: 0o755 },
    );
    fs.writeFileSync(
      homeHooks,
      JSON.stringify({
        hooks: [{ event: "PreToolUse", command: denyScript }],
      }),
    );

    const envHome = process.env.HOME;
    process.env.HOME = workspace;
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
    }
  });
});
