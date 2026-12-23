#!/usr/bin/env node
/**
 * Maps paths-filter outputs to ts_light / ts_matrix for ci.yml.
 * Version-only package.json bumps run lint, typecheck, VSIX packaging, and supply-chain — not the full OS matrix.
 */
import { execSync } from "node:child_process";
import fs from "node:fs";

const tsCode = process.env.TS_CODE === "true";
const tsLock = process.env.TS_LOCK === "true";
const tsPkg = process.env.TS_PKG === "true";
const baseSha = process.env.BASE_SHA;

function emit(key, value) {
  const line = `${key}=${value}\n`;
  const ghOutput = process.env.GITHUB_OUTPUT;
  if (process.env.CI_SCOPE_USE_GITHUB_OUTPUT === "true" && ghOutput) {
    fs.appendFileSync(ghOutput, line);
    return;
  }
  process.stdout.write(line);
}

function isVersionOnlyPackageJsonBump(sha) {
  if (!sha) {
    return false;
  }
  let baseRaw;
  try {
    baseRaw = execSync(`git show ${sha}:package.json`, {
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
  return (
    JSON.stringify(base) === JSON.stringify(head) &&
    baseVersion !== headVersion
  );
}

let tsLight = false;
let tsMatrix = false;

if (tsCode || tsLock) {
  tsLight = true;
  tsMatrix = true;
} else if (tsPkg) {
  if (isVersionOnlyPackageJsonBump(baseSha)) {
    tsLight = true;
    tsMatrix = false;
  } else {
    tsLight = true;
    tsMatrix = true;
  }
}

emit("ts_light", tsLight ? "true" : "false");
emit("ts_matrix", tsMatrix ? "true" : "false");