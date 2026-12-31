#!/usr/bin/env node

/**
 * Local CI parity runner matching `.github/workflows/ci.yml`:
 *   1. Parallel static checks: eslint, tsc --noEmit, build:webview
 *   2. Unit tests (vitest.config.ts)
 *   3. Integration tests (vitest.integration.config.ts)
 *   4. E2E tests (vitest.e2e.config.ts)
 *
 * Speed & case-by-case exclusions:
 *   - CHAMP_LOCAL_CI_FAST=1 (default in .husky/pre-push): skips slow tarball
 *     packing/global-install E2E specs (`cli-packaging.test.ts`,
 *     `browser-runtime-packaging.test.ts`) so pushes stay fast.
 *   - CHAMP_LOCAL_CI_AUDIT=1: also runs `pnpm audit --audit-level=critical`
 *     (skipped by default locally because it requires live registry network).
 *   - CHAMP_LOCAL_CI_EXCLUDE="a.test.ts,b.test.ts": comma-separated extra
 *     Vitest `--exclude` patterns for case-by-case local exclusions.
 *   - CHAMP_SKIP_PRE_PUSH=1: bypasses the pre-push hook cleanly.
 */

import { spawn } from "node:child_process";
import process from "node:process";

if (process.env.CHAMP_SKIP_PRE_PUSH === "1") {
  console.log("[local-ci] CHAMP_SKIP_PRE_PUSH=1 — skipping local CI checks.");
  process.exit(0);
}

const isWin = process.platform === "win32";
const fastMode = process.env.CHAMP_LOCAL_CI_FAST === "1";
const runAudit = process.env.CHAMP_LOCAL_CI_AUDIT === "1";

const extraExcludes = (process.env.CHAMP_LOCAL_CI_EXCLUDE ?? "")
  .split(",")
  .map((s) => s.trim())
  .filter(Boolean);

const excludedReasons = [];

if (!runAudit) {
  excludedReasons.push(
    "Supply Chain (pnpm audit): requires live npm registry (set CHAMP_LOCAL_CI_AUDIT=1 to run)",
  );
}

const integrationExcludes = [...extraExcludes];
if (isWin) {
  integrationExcludes.push("test/integration/terminal-theme-probe.integration.test.ts");
  excludedReasons.push(
    "test/integration/terminal-theme-probe.integration.test.ts: requires POSIX `script` PTY utility on win32",
  );
}

const e2eExcludes = [...extraExcludes];
if (fastMode) {
  e2eExcludes.push(
    "test/e2e/cli-packaging.test.ts",
    "test/e2e/browser-runtime-packaging.test.ts",
  );
  excludedReasons.push(
    "test/e2e/cli-packaging.test.ts & browser-runtime-packaging.test.ts: slow tarball/global-install tests skipped in CHAMP_LOCAL_CI_FAST=1 (run `npm run test:ci:local` for full E2E)",
  );
}

// Pushing from a linked worktree makes the pre-push hook export GIT_DIR.
// Passing it to the test runners makes temp-repo suites operate on the
// developer's checkout, so spawn every check without those variables (#367).
const childEnv = { ...process.env };
for (const key of [
  "GIT_DIR",
  "GIT_WORK_TREE",
  "GIT_INDEX_FILE",
  "GIT_OBJECT_DIRECTORY",
  "GIT_ALTERNATE_OBJECT_DIRECTORIES",
]) {
  delete childEnv[key];
}

function runCommand(label, command, args) {
  const started = Date.now();
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, {
      stdio: "inherit",
      shell: isWin,
      env: childEnv,
    });
    child.on("error", reject);
    child.on("close", (code) => {
      const sec = ((Date.now() - started) / 1000).toFixed(1);
      if (code === 0) {
        console.log(`[local-ci] ✓ ${label} (${sec}s)`);
        resolve();
      } else {
        reject(new Error(`${label} failed with exit code ${code} (${sec}s)`));
      }
    });
  });
}

function vitestArgs(configFile, excludes) {
  const args = ["vitest", "run", "--config", configFile];
  for (const pattern of excludes) {
    args.push("--exclude", pattern);
  }
  return args;
}

async function main() {
  const totalStart = Date.now();
  console.log(
    `[local-ci] Starting local CI parity (${fastMode ? "fast pre-push" : "full"} mode)...`,
  );
  if (excludedReasons.length > 0) {
    console.log("[local-ci] Excluded checks:");
    for (const reason of excludedReasons) {
      console.log(`  - ${reason}`);
    }
  }

  // Stage 1: Run static checks and webview build in parallel
  const stage1 = [
    runCommand("Lint", "npx", ["eslint", "src/", "test/", "--ext", ".ts,.tsx"]),
    runCommand("Type Check", "npx", ["tsc", "--noEmit"]),
    runCommand("Build Webview", "npm", ["run", "build:webview"]),
  ];
  if (runAudit) {
    stage1.push(
      runCommand("Supply Chain", "pnpm", ["audit", "--audit-level=critical"]),
    );
  }
  await Promise.all(stage1);

  try {
    await runCommand("Rust CLI Tests", "cargo", [
      "test",
      "--manifest-path",
      "cli-rs/Cargo.toml",
      "--",
      "--test-threads=1",
    ]);
  } finally {
    if (process.env.CHAMP_SKIP_RUST_CLEAN !== "1") {
      try {
        await runCommand("Clean Rust Artifacts", "bash", [
          "scripts/clean-rust-artifacts.sh",
        ]);
      } catch (err) {
        console.warn(
          `[local-ci] warning: Rust artifact cleanup failed: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  // Stage 2: Run Unit, Integration, and E2E suites
  await runCommand("Unit Tests", "npx", vitestArgs("vitest.config.ts", extraExcludes));
  await runCommand("Webview Unit Tests", "npx", [
    "vitest",
    "run",
    "--config",
    "webview-ui/vitest.config.ts",
  ]);
  await runCommand(
    "Integration Tests",
    "npx",
    vitestArgs("vitest.integration.config.ts", integrationExcludes),
  );
  await runCommand(
    "E2E Tests",
    "npx",
    vitestArgs("vitest.e2e.config.ts", e2eExcludes),
  );

  const totalSec = ((Date.now() - totalStart) / 1000).toFixed(1);
  console.log(`[local-ci] All local CI gates passed in ${totalSec}s.`);
}

main().catch((err) => {
  console.error(`[local-ci] ✗ ${err instanceof Error ? err.message : String(err)}`);
  process.exit(1);
});
