// Global test setup for vitest
import { vi } from "vitest";

// Make vi globally available
globalThis.vi = vi;

// Hooks run by git (notably pre-push from a linked worktree) export GIT_DIR.
// Suites that build throwaway repositories in mkdtemp() would otherwise run
// `git init`/`add`/`commit` against the developer's checkout and rewrite its
// refs. Strip the repository-selecting variables before any suite starts.
for (const key of [
  "GIT_DIR",
  "GIT_WORK_TREE",
  "GIT_INDEX_FILE",
  "GIT_OBJECT_DIRECTORY",
  "GIT_ALTERNATE_OBJECT_DIRECTORIES",
]) {
  delete process.env[key];
}
