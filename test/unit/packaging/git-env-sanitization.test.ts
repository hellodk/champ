import { afterEach, describe, expect, it, vi } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

// Variables that make git ignore the current directory and operate on another
// repository. A pre-push hook in a linked worktree exports GIT_DIR, which used
// to redirect temp-repo test suites into the developer's checkout (#367).
const REPOSITORY_SELECTING_VARIABLES = [
  "GIT_DIR",
  "GIT_WORK_TREE",
  "GIT_INDEX_FILE",
  "GIT_OBJECT_DIRECTORY",
  "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

describe("git environment sanitization (#367)", () => {
  afterEach(() => {
    for (const key of REPOSITORY_SELECTING_VARIABLES) {
      delete process.env[key];
    }
    vi.resetModules();
  });

  it("test/setup.ts strips repository-selecting git variables", async () => {
    vi.resetModules();
    for (const key of REPOSITORY_SELECTING_VARIABLES) {
      process.env[key] = "/tmp/not-the-repository";
    }

    await import("../../setup");

    for (const key of REPOSITORY_SELECTING_VARIABLES) {
      expect(process.env[key]).toBeUndefined();
    }
  });

  it("run-local-ci spawns every check with the same sanitized variables", () => {
    const source = readFileSync(
      resolve(process.cwd(), "scripts/run-local-ci.mjs"),
      "utf8",
    );

    for (const key of REPOSITORY_SELECTING_VARIABLES) {
      expect(source).toContain(`"${key}"`);
    }
    expect(source).toMatch(/env:\s*childEnv/);
  });
});
