#!/usr/bin/env node

/**
 * Local CI parity runner matching `.github/workflows/ci.yml`.
 *
 * Modes:
 *   - Full: `pnpm run test:ci:local` (CHAMP_LOCAL_CI_FULL=1)
 *   - Path-scoped: CHAMP_LOCAL_CI_SCOPED=1 + CHAMP_LOCAL_CI_BASE (default github/develop)
 *
 * Pre-push is off by default; see `.husky/pre-push`.
 */

import { spawn } from "node:child_process";
import process from "node:process";
import { formatScope, resolveScopeFromGit } from "./ci-local-scope.mjs";

if (process.env.CHAMP_SKIP_PRE_PUSH === "1") {
  console.log("[local-ci] CHAMP_SKIP_PRE_PUSH=1 — skipping local CI checks.");
  process.exit(0);
}

const isWin = process.platform === "win32";
const fullMode = process.env.CHAMP_LOCAL_CI_FULL === "1";
const scopedMode =
  process.env.CHAMP_LOCAL_CI_SCOPED === "1" ||
  (!fullMode && process.env.CHAMP_LOCAL_CI_SCOPED !== "0");
const fastMode = process.env.CHAMP_LOCAL_CI_FAST === "1";
const runAudit = process.env.CHAMP_LOCAL_CI_AUDIT === "1";
const diffBase = process.env.CHAMP_LOCAL_CI_BASE?.trim() || "github/develop";
const skipRustClean = process.env.CHAMP_SKIP_RUST_CLEAN === "1" || fastMode;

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
    "test/e2e/cli-packaging.test.ts & browser-runtime-packaging.test.ts: skipped in CHAMP_LOCAL_CI_FAST=1 (use `pnpm run test:ci:local` for full E2E)",
  );
}

if (skipRustClean) {
  excludedReasons.push(
    "Rust artifact cleanup: skipped in fast mode (set CHAMP_SKIP_RUST_CLEAN=0 to force)",
  );
}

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
  const useScoped = scopedMode && !fullMode;
  const scope = resolveScopeFromGit({ diffBase, full: !useScoped });
  const totalStart = Date.now();
  const modeLabel = fullMode ? "full" : useScoped ? `scoped vs ${diffBase}` : "full";
  console.log(`[local-ci] Starting (${modeLabel}, ${fastMode ? "fast" : "full suites"})...`);
  if (useScoped) {
    console.log(`[local-ci] Scope: ${formatScope(scope)} (${scope.mode})`);
  }
  if (excludedReasons.length > 0) {
    console.log("[local-ci] Excluded checks:");
    for (const reason of excludedReasons) {
      console.log(`  - ${reason}`);
    }
  }

  if (
    !scope.tsLight &&
    !scope.rust &&
    !scope.runUnit &&
    !scope.runIntegration &&
    !scope.runE2e
  ) {
    console.log("[local-ci] No CI-relevant paths changed — nothing to run.");
    return;
  }

  const stage1 = [];
  if (scope.tsLight) {
    stage1.push(
      runCommand("Lint", "npx", ["eslint", "src/", "test/", "--ext", ".ts,.tsx"]),
      runCommand("Type Check", "npx", ["tsc", "--noEmit"]),
      runCommand("Build Webview", "npm", ["run", "build:webview"]),
    );
  }
  if (runAudit && scope.tsLight) {
    stage1.push(
      runCommand("Supply Chain", "pnpm", ["audit", "--audit-level=critical"]),
    );
  }
  if (stage1.length > 0) {
    await Promise.all(stage1);
  }

  if (scope.rust) {
    try {
      await runCommand("Rust CLI Tests", "cargo", [
        "test",
        "--manifest-path",
        "cli-rs/Cargo.toml",
        "--",
        "--test-threads=1",
      ]);
    } finally {
      if (!skipRustClean) {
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
  }

  if (scope.runUnit) {
    await runCommand("Unit Tests", "npx", vitestArgs("vitest.config.ts", extraExcludes));
    await runCommand("Webview Unit Tests", "npx", [
      "vitest",
      "run",
      "--config",
      "webview-ui/vitest.config.ts",
    ]);
  }
  if (scope.runIntegration) {
    await runCommand(
      "Integration Tests",
      "npx",
      vitestArgs("vitest.integration.config.ts", integrationExcludes),
    );
  }
  if (scope.runE2e) {
    await runCommand(
      "E2E Tests",
      "npx",
      vitestArgs("vitest.e2e.config.ts", e2eExcludes),
    );
  }

  const totalSec = ((Date.now() - totalStart) / 1000).toFixed(1);
  console.log(`[local-ci] All selected gates passed in ${totalSec}s.`);
}

main().catch((err) => {
  console.error(`[local-ci] ✗ ${err instanceof Error ? err.message : String(err)}`);
  process.exit(1);
});