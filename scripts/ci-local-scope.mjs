#!/usr/bin/env node
/**
 * Path scope for local CI — mirrors `.github/workflows/ci.yml` paths-filter + ts_matrix rules.
 */
import { execSync } from "node:child_process";
import fs from "node:fs";

const TS_CODE_PREFIXES = [
  "src/",
  "webview-ui/",
  "test/",
  "scripts/",
  "shims/",
  "media/",
];

function fileMatchesTsCode(file) {
  if (TS_CODE_PREFIXES.some((p) => file.startsWith(p))) {
    return true;
  }
  if (
    [
      "tsconfig.json",
      "eslint.config.mjs",
      ".nvmrc",
      ".vscodeignore",
      ".npmignore",
      "install.sh",
    ].includes(file)
  ) {
    return true;
  }
  if (file.startsWith(".github/actions/") || file === ".github/workflows/ci.yml") {
    return true;
  }
  if (/^esbuild.*\.mjs$/.test(file) || /^vitest.*\.config\.ts$/.test(file)) {
    return true;
  }
  return false;
}

function fileMatchesRust(file) {
  return (
    file.startsWith("cli-rs/") ||
    file === "scripts/package-rust-release.sh" ||
    file === ".github/workflows/ci.yml"
  );
}

function fileMatchesTsDocs(file) {
  return file.startsWith("docs/") || file === "README.md";
}

function isVersionOnlyPackageJsonBump(baseSha) {
  if (!baseSha) {
    return false;
  }
  let baseRaw;
  try {
    baseRaw = execSync(`git show ${baseSha}:package.json`, {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch {
    return false;
  }
  const headRaw = fs.readFileSync("package.json", "utf8");
  const base = JSON.parse(baseRaw);
  const head = JSON.parse(headRaw);
  const baseVersion = base.version;
  const headVersion = head.version;
  delete base.version;
  delete head.version;
  return JSON.stringify(base) === JSON.stringify(head) && baseVersion !== headVersion;
}

/**
 * @param {string} diffBase e.g. `github/develop` or SHA for `git diff base...HEAD`
 */
export function listChangedFiles(diffBase) {
  try {
    const out = execSync(`git diff --name-only ${diffBase}...HEAD`, {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    return out.trim().split("\n").filter(Boolean);
  } catch {
    return null;
  }
}

/**
 * @param {{ files: string[] | null, baseSha?: string, full?: boolean }} opts
 */
export function resolveLocalCiScope({ files, baseSha, full = false }) {
  if (full) {
    return {
      tsLight: true,
      tsMatrix: true,
      rust: true,
      runUnit: true,
      runIntegration: true,
      runE2e: true,
      mode: "full",
    };
  }

  if (files === null) {
    return {
      tsLight: true,
      tsMatrix: true,
      rust: true,
      runUnit: true,
      runIntegration: true,
      runE2e: true,
      mode: "fallback-full",
    };
  }

  if (files.length === 0) {
    return {
      tsLight: false,
      tsMatrix: false,
      rust: false,
      runUnit: false,
      runIntegration: false,
      runE2e: false,
      mode: "empty-diff",
    };
  }

  const tsCode = files.some(fileMatchesTsCode);
  const tsLock = files.includes("pnpm-lock.yaml");
  const tsPkg = files.includes("package.json");
  const rust = files.some(fileMatchesRust);
  const tsDocs = files.some(fileMatchesTsDocs);

  let tsLight = false;
  let tsMatrix = false;

  if (tsCode || tsLock) {
    tsLight = true;
    tsMatrix = true;
  } else if (tsPkg) {
    tsLight = true;
    if (isVersionOnlyPackageJsonBump(baseSha)) {
      tsMatrix = false;
    } else {
      tsMatrix = true;
    }
  }

  const runUnit = tsMatrix || rust || tsDocs;
  const runIntegration = tsMatrix;
  const runE2e = tsMatrix;

  return {
    tsLight,
    tsMatrix,
    rust,
    tsDocs,
    runUnit,
    runIntegration,
    runE2e,
    mode: "scoped",
  };
}

export function formatScope(scope) {
  const parts = [];
  if (scope.tsLight) {
    parts.push("ts_light");
  }
  if (scope.tsMatrix) {
    parts.push("ts_matrix");
  }
  if (scope.rust) {
    parts.push("rust");
  }
  if (scope.tsDocs) {
    parts.push("ts_docs");
  }
  return parts.length > 0 ? parts.join(", ") : "none";
}

export function resolveScopeFromGit({ diffBase, full }) {
  if (full) {
    return resolveLocalCiScope({ files: null, full: true });
  }
  const files = listChangedFiles(diffBase);
  let baseSha;
  if (files !== null) {
    try {
      baseSha = execSync(`git rev-parse ${diffBase}`, { encoding: "utf8" }).trim();
    } catch {
      baseSha = undefined;
    }
  }
  return resolveLocalCiScope({ files, baseSha, full: false });
}