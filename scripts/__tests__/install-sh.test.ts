import { describe, it, expect, beforeAll, afterAll } from "vitest";
import { execFileSync, spawnSync } from "node:child_process";
import {
  mkdtempSync,
  mkdirSync,
  rmSync,
  writeFileSync,
  readFileSync,
  existsSync,
} from "node:fs";
import { generateKeyPairSync, createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const REPO = resolve(__dirname, "../..");
const ROOT_INSTALLER = join(REPO, "install.sh");
const SCRIPTS_INSTALLER = join(REPO, "scripts", "install.sh");
const VER = "9.9.9";
const TRIPLE = "x86_64-unknown-linux-gnu";
const ASSET = `champ-${VER}-${TRIPLE}.tar.gz`;

let sandbox: string;
let distDir: string;
let patchedInstaller: string;
let privKeyPath: string;
let validTarball: Buffer;
let validSha256Hex: string;

function bashPath(p: string): string {
  if (process.platform !== "win32") return p;
  const normalized = p.replace(/\\/g, "/");
  const drive = normalized.match(/^([A-Za-z]):/);
  return drive
    ? `/${drive[1].toLowerCase()}${normalized.slice(2)}`
    : normalized;
}

function signChecksum(checksumPath: string, sigPath: string) {
  execFileSync("openssl", [
    "dgst",
    "-sha256",
    "-sign",
    privKeyPath,
    "-out",
    sigPath,
    checksumPath,
  ]);
}

function makeTarball(versionOutput: string): Buffer {
  const stage = mkdtempSync(join(sandbox, "tar-"));
  const binPath = join(stage, "champ");
  writeFileSync(binPath, `#!/usr/bin/env sh\n${versionOutput}\n`, {
    mode: 0o755,
  });
  const tarPath = join(stage, "out.tar.gz");
  execFileSync("tar", ["-czf", tarPath, "-C", stage, "champ"]);
  const buf = readFileSync(tarPath);
  rmSync(stage, { recursive: true, force: true });
  return buf;
}

function runInstaller(
  scriptPath: string,
  options: {
    skipFiles?: string[];
    extraBashEnv?: string;
  } = {},
) {
  const runDir = mkdtempSync(join(sandbox, "run-"));
  const prefix = join(runDir, "prefix");
  mkdirSync(prefix, { recursive: true });
  const bashEnv = join(runDir, "bash-env.sh");
  const skipCsv = (options.skipFiles ?? []).join(",");
  writeFileSync(
    bashEnv,
    [
      `uname() { if [ "\${1:-}" = "-s" ]; then printf 'Linux\\n'; else printf 'x86_64\\n'; fi; }`,
      `gh() { return 1; }`,
      `curl() {`,
      `  local out="" url=""`,
      `  while [ "$#" -gt 0 ]; do`,
      `    case "$1" in`,
      `      -o) out="$2"; shift 2 ;;`,
      `      -o*) out="\${1#-o}"; shift ;;`,
      `      http*) url="$1"; shift ;;`,
      `      *) shift ;;`,
      `    esac`,
      `  done`,
      `  local base="\${url##*/}"`,
      `  if [ -n "${skipCsv}" ] && printf ',%s,' "${skipCsv}" | grep -q ",\${base},"; then`,
      `    return 22`,
      `  fi`,
      `  if [ -f '${bashPath(distDir)}/'"$base" ]; then`,
      `    cp '${bashPath(distDir)}/'"$base" "$out"`,
      `    return 0`,
      `  fi`,
      `  return 22`,
      `}`,
      options.extraBashEnv ?? "",
    ].join("\n") + "\n",
  );

  const res = spawnSync("bash", [scriptPath], {
    cwd: REPO,
    env: {
      ...process.env,
      PATH: process.env.PATH ?? "",
      HOME: runDir,
      CHAMP_PREFIX: prefix,
      CHAMP_VERSION: VER,
      CHAMP_INSTALL_TS: "0",
      CHAMP_INSTALL_RUST_BIN: "",
      CHAMP_INSTALL_TARBALL: "",
      CHAMP_INSTALL_REPO: "hellodk/champ",
      CHAMP_GITHUB_RELEASES: "https://example.invalid/releases",
      CHAMP_GITHUB_API: "https://example.invalid/api",
      BASH_ENV: bashPath(bashEnv),
    },
    encoding: "utf8",
    timeout: 30000,
  });

  return {
    status: res.status,
    stdout: res.stdout,
    stderr: res.stderr,
    installedBin: join(prefix, "bin", "champ"),
  };
}

function resetDistAssets() {
  const assetPath = join(distDir, ASSET);
  const shaPath = `${assetPath}.sha256`;
  const sigPath = `${shaPath}.sig`;
  writeFileSync(assetPath, validTarball);
  writeFileSync(shaPath, `${validSha256Hex}  ${ASSET}\n`);
  signChecksum(shaPath, sigPath);
}

beforeAll(() => {
  sandbox = mkdtempSync(join(tmpdir(), "champ-install-sh-test-"));
  distDir = join(sandbox, "dist");
  mkdirSync(distDir, { recursive: true });

  const { privateKey, publicKey } = generateKeyPairSync("rsa", {
    modulusLength: 2048,
  });
  privKeyPath = join(sandbox, "priv.pem");
  writeFileSync(
    privKeyPath,
    privateKey.export({ type: "pkcs8", format: "pem" }),
  );
  const pubPem = publicKey
    .export({ type: "spki", format: "pem" })
    .toString()
    .trim();

  const rawInstaller = readFileSync(ROOT_INSTALLER, "utf8");
  const patched = rawInstaller.replace(
    /-----BEGIN PUBLIC KEY-----[\s\S]+?-----END PUBLIC KEY-----/,
    pubPem,
  );
  if (patched === rawInstaller) {
    throw new Error("failed to patch public key in install.sh");
  }
  patchedInstaller = join(sandbox, "install-testkey.sh");
  writeFileSync(patchedInstaller, patched, { mode: 0o755 });

  validTarball = makeTarball(`echo "champ ${VER}"`);
  validSha256Hex = createHash("sha256").update(validTarball).digest("hex");
  resetDistAssets();
}, 30_000);

afterAll(() => {
  rmSync(sandbox, { recursive: true, force: true });
});

describe("install.sh / scripts/install.sh (#438)", { timeout: 30_000 }, () => {
  it("keeps install.sh and scripts/install.sh byte-for-byte identical", () => {
    const a = readFileSync(ROOT_INSTALLER);
    const b = readFileSync(SCRIPTS_INSTALLER);
    expect(Buffer.compare(a, b)).toBe(0);
  });

  it("installs a valid signed Rust tarball without requiring node", () => {
    resetDistAssets();
    const res = runInstaller(patchedInstaller, {
      extraBashEnv:
        "node() { echo 'NODE_SHOULD_NOT_BE_CALLED' >&2; return 127; }",
    });
    expect(res.status).toBe(0);
    expect(res.stdout.trim()).toBe(`champ ${VER}`);
    expect(existsSync(res.installedBin)).toBe(true);
  });

  it("fails closed when .sha256 is missing (404) without falling back to champ-ts", () => {
    resetDistAssets();
    const res = runInstaller(patchedInstaller, {
      skipFiles: [`${ASSET}.sha256`],
    });
    expect(res.status).not.toBe(0);
    expect(res.stderr).toContain(`failed to download checksum ${ASSET}.sha256`);
    expect(res.stderr).not.toContain("Rust release asset unavailable");
    expect(existsSync(res.installedBin)).toBe(false);
  });

  it("fails closed when .sha256.sig is missing (404) without falling back to champ-ts", () => {
    resetDistAssets();
    const res = runInstaller(patchedInstaller, {
      skipFiles: [`${ASSET}.sha256.sig`],
    });
    expect(res.status).not.toBe(0);
    expect(res.stderr).toContain(
      `failed to download signature ${ASSET}.sha256.sig`,
    );
    expect(res.stderr).not.toContain("Rust release asset unavailable");
    expect(existsSync(res.installedBin)).toBe(false);
  });

  it("fails closed when signature verification fails", () => {
    resetDistAssets();
    const res = runInstaller(SCRIPTS_INSTALLER);
    expect(res.status).not.toBe(0);
    expect(res.stderr).toContain("checksum signature is invalid");
    expect(existsSync(res.installedBin)).toBe(false);
  });

  it("fails closed when artifact digest does not match signed checksum", () => {
    resetDistAssets();
    writeFileSync(
      join(distDir, ASSET),
      Buffer.concat([validTarball, Buffer.from("tampered")]),
    );
    const res = runInstaller(patchedInstaller);
    expect(res.status).not.toBe(0);
    expect(res.stderr).toContain("artifact digest mismatch");
    expect(existsSync(res.installedBin)).toBe(false);
  });

  it("fails closed when signed .sha256 names a different file", () => {
    const shaPath = join(distDir, `${ASSET}.sha256`);
    const sigPath = `${shaPath}.sig`;
    writeFileSync(join(distDir, ASSET), validTarball);
    writeFileSync(
      shaPath,
      `${validSha256Hex}  champ-${VER}-aarch64-apple-darwin.tar.gz\n`,
    );
    signChecksum(shaPath, sigPath);

    const res = runInstaller(patchedInstaller);
    expect(res.status).not.toBe(0);
    expect(res.stderr).toContain("checksum filename mismatch");
    expect(existsSync(res.installedBin)).toBe(false);
  });

  it("fails closed when extracted Rust binary reports empty --version", () => {
    const badTar = makeTarball("true");
    const badHex = createHash("sha256").update(badTar).digest("hex");
    const assetPath = join(distDir, ASSET);
    const shaPath = `${assetPath}.sha256`;
    const sigPath = `${shaPath}.sig`;
    writeFileSync(assetPath, badTar);
    writeFileSync(shaPath, `${badHex}  ${ASSET}\n`);
    signChecksum(shaPath, sigPath);

    const res = runInstaller(patchedInstaller);
    expect(res.status).not.toBe(0);
    expect(res.stderr).toContain("rust CLI version mismatch");
  });
});
