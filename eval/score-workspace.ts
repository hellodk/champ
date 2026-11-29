import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";

export interface WorkspaceExpectation {
  files?: Record<string, string | RegExp>;
  testCommand?: string[];
}

export interface WorkspaceScore {
  ok: boolean;
  errors: string[];
}

export function scoreWorkspace(
  workspaceRoot: string,
  expect: WorkspaceExpectation,
): WorkspaceScore {
  const errors: string[] = [];

  if (expect.files) {
    for (const [rel, wanted] of Object.entries(expect.files)) {
      const filePath = path.join(workspaceRoot, rel);
      if (!fs.existsSync(filePath)) {
        errors.push(`missing file ${rel}`);
        continue;
      }
      const text = fs.readFileSync(filePath, "utf8");
      if (typeof wanted === "string") {
        if (!text.includes(wanted))
          errors.push(`${rel} does not contain "${wanted}"`);
      } else if (!wanted.test(text)) {
        errors.push(`${rel} does not match ${wanted}`);
      }
    }
  }

  if (expect.testCommand?.length) {
    try {
      execFileSync(expect.testCommand[0], expect.testCommand.slice(1), {
        cwd: workspaceRoot,
        stdio: "pipe",
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      errors.push(`test command failed: ${message}`);
    }
  }

  return { ok: errors.length === 0, errors };
}
