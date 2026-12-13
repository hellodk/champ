/**
 * Self-update command for the standalone `champ` CLI (`champ update`).
 *
 * Clones the upstream repository into a temporary directory, builds the
 * production CLI bundle, packs a tarball, and installs it globally via npm —
 * matching the documented one-line installer without touching local config.
 * Side effects are injected through `UpdateDeps` so unit tests can cover all
 * branches without hitting the network.
 */
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { verifySignedChecksum } from "./update-signing";

declare const __CHAMP_BUILD_COMMIT__: string | undefined;

export const DEFAULT_UPDATE_REPO = "https://github.com/hellodk/champ.git";

export interface UpdateCommandOptions {
  check: boolean;
  force: boolean;
  ref?: string;
  repo?: string;
  prefix?: string;
}

export interface ExecOptions {
  cwd: string;
  env?: Record<string, string | undefined>;
}

export type ExecFn = (
  file: string,
  args: string[],
  opts: ExecOptions,
) => string;

export interface UpdateFetchResponse {
  ok: boolean;
  status?: number;
  json(): Promise<unknown>;
  arrayBuffer(): Promise<ArrayBuffer>;
}

export type UpdateFetchFn = (url: string) => Promise<UpdateFetchResponse>;

export interface UpdateDeps {
  packageRoot?: string;
  currentVersion?: string;
  currentCommit?: string;
  nodeExecPath?: string;
  env?: NodeJS.ProcessEnv;
  stdout?: (text: string) => void;
  stderr?: (text: string) => void;
  exec?: ExecFn;
  existsSync?: (target: string) => boolean;
  readFileSync?: (target: string, encoding: BufferEncoding) => string;
  readdirSync?: (target: string) => string[];
  writeFileSync?: (target: string, data: Uint8Array) => void;
  fetchFn?: UpdateFetchFn;
  mkdtempSync?: (prefix: string) => string;
  rmSync?: (
    target: string,
    opts: { recursive: boolean; force: boolean },
  ) => void;
  tmpdir?: () => string;
  homedir?: () => string;
  renameSync?: (from: string, to: string) => void;
  publicKeyPem?: string;
}

interface PackageManifest {
  version?: unknown;
  repository?: unknown;
}

/** Normalize a repository URL from package.json, env, or CLI flags. */
export function normalizeRepoUrl(raw?: string): string {
  const trimmed = (raw ?? "").trim();
  if (!trimmed) return DEFAULT_UPDATE_REPO;
  const withoutGitPlus = trimmed.startsWith("git+")
    ? trimmed.slice(4)
    : trimmed;
  return withoutGitPlus.replace(/\/+$/, "");
}

/** Validate an update flag value to block empty strings and git flag injection. */
export function validateRepoOrRef(
  value: string,
  label: "repo" | "ref",
): string | null {
  const trimmed = value.trim();
  if (!trimmed) return `${label} cannot be empty`;
  if (trimmed.startsWith("-")) {
    return `invalid ${label} "${trimmed}" — cannot start with "-"`;
  }
  if (label === "ref" && /\s/.test(trimmed)) {
    return `invalid ref "${trimmed}" — cannot contain whitespace`;
  }
  return null;
}

/** Extract owner/repo from a GitHub URL, or null for other hosts. */
export function parseGithubRepo(raw?: string): {
  owner: string;
  repo: string;
} | null {
  const url = normalizeRepoUrl(raw);
  const match =
    /^(?:https?:\/\/|git@)github\.com[:/]([^/]+)\/([^/]+?)(?:\.git)?$/i.exec(
      url,
    );
  if (!match) return null;
  return { owner: match[1], repo: match[2] };
}

interface ReleaseTarget {
  tag: string;
  version: string;
  assetName: string;
  assetUrl: string;
  checksumUrl: string;
  signatureUrl: string;
}

interface ReleaseLookup {
  target: ReleaseTarget | null;
  /** GitHub returned releases, but none carried a signed checksum. */
  unsigned: boolean;
}

async function fetchReleaseTarget(
  repo: { owner: string; repo: string },
  fetchFn: UpdateFetchFn,
): Promise<ReleaseLookup> {
  // `/releases/latest` follows GitHub's "latest" marker, which is not semver
  // ordered. Select the highest stable release that actually carries a CLI
  // tarball so a stale marker cannot hide a newer published artifact.
  const response = await fetchFn(
    `https://api.github.com/repos/${repo.owner}/${repo.repo}/releases?per_page=100`,
  );
  if (!response.ok) return { target: null, unsigned: false };

  const payload = await response.json();
  if (!Array.isArray(payload)) return { target: null, unsigned: false };

  const candidates: Array<ReleaseTarget & { publishedAt: number }> = [];
  for (const item of payload) {
    const release = item as {
      tag_name?: unknown;
      draft?: unknown;
      prerelease?: unknown;
      published_at?: unknown;
      assets?: unknown;
    };
    if (release.draft === true || release.prerelease === true) continue;

    const tag = typeof release.tag_name === "string" ? release.tag_name : "";
    const version = tag.replace(/^v/, "");
    if (!/^\d+\.\d+\.\d+/.test(version)) continue;

    const assets: Array<{ name: string; browser_download_url: string }> =
      Array.isArray(release.assets)
        ? release.assets.filter(
            (asset): asset is { name: string; browser_download_url: string } =>
              Boolean(
                asset &&
                typeof asset === "object" &&
                typeof (asset as { name?: unknown }).name === "string" &&
                typeof (asset as { browser_download_url?: unknown })
                  .browser_download_url === "string",
              ),
          )
        : [];
    const candidate = assets
      .filter((asset) => /\.(tgz|tar\.gz)$/.test(asset.name))
      .sort((a, b) =>
        a.name.startsWith("champ-cli-") === b.name.startsWith("champ-cli-")
          ? 0
          : a.name.startsWith("champ-cli-")
            ? -1
            : 1,
      )[0];
    if (!candidate) continue;

    const checksum = assets.find(
      (asset) => asset.name === `${candidate.name}.sha256`,
    );
    const signature = assets.find(
      (asset) => asset.name === `${candidate.name}.sha256.sig`,
    );
    if (!checksum || !signature) continue;

    const parsed = Date.parse(
      typeof release.published_at === "string" ? release.published_at : "",
    );
    candidates.push({
      tag,
      version,
      assetName: candidate.name,
      assetUrl: candidate.browser_download_url,
      checksumUrl: checksum.browser_download_url,
      signatureUrl: signature.browser_download_url,
      publishedAt: Number.isFinite(parsed) ? parsed : 0,
    });
  }

  candidates.sort(
    (a, b) =>
      compareSemver(b.version, a.version) || b.publishedAt - a.publishedAt,
  );
  const best = candidates[0];
  if (!best) {
    return {
      target: null,
      unsigned: payload.some(
        (item) =>
          item &&
          typeof item === "object" &&
          (item as { draft?: unknown }).draft !== true &&
          (item as { prerelease?: unknown }).prerelease !== true,
      ),
    };
  }
  return {
    target: {
      tag: best.tag,
      version: best.version,
      assetName: best.assetName,
      assetUrl: best.assetUrl,
      checksumUrl: best.checksumUrl,
      signatureUrl: best.signatureUrl,
    },
    unsigned: false,
  };
}

/** Compare two semver strings (`major.minor.patch[-pre]`). Returns -1, 0, or 1. */
export function compareSemver(a: string, b: string): number {
  const parse = (
    v: string,
  ): { nums: [number, number, number]; pre: string } => {
    const clean = v.trim().replace(/^v/, "");
    const [core, ...rest] = clean.split("-");
    const parts = core.split(".").map((n) => Number.parseInt(n, 10));
    return {
      nums: [
        Number.isFinite(parts[0]) ? parts[0] : 0,
        Number.isFinite(parts[1]) ? parts[1] : 0,
        Number.isFinite(parts[2]) ? parts[2] : 0,
      ],
      pre: rest.join("-"),
    };
  };

  const pa = parse(a);
  const pb = parse(b);
  for (let i = 0; i < 3; i++) {
    if (pa.nums[i] > pb.nums[i]) return 1;
    if (pa.nums[i] < pb.nums[i]) return -1;
  }
  if (!pa.pre && pb.pre) return 1;
  if (pa.pre && !pb.pre) return -1;
  if (pa.pre === pb.pre) return 0;
  return pa.pre > pb.pre ? 1 : -1;
}

/** True when a short or full SHA matches another commit SHA prefix. */
export function sameCommitPrefix(a: string, b: string): boolean {
  const ca = a.trim().toLowerCase();
  const cb = b.trim().toLowerCase();
  if (!ca || !cb || ca === "unknown" || cb === "unknown") return false;
  return ca.startsWith(cb) || cb.startsWith(ca);
}

function readManifest(
  dir: string,
  readFile: (p: string, enc: BufferEncoding) => string,
  exists: (p: string) => boolean,
): { version: string; repoUrl?: string } {
  const manifestPath = path.join(dir, "package.json");
  if (!exists(manifestPath)) return { version: "unknown" };
  try {
    const raw = JSON.parse(readFile(manifestPath, "utf8")) as PackageManifest;
    const version = typeof raw.version === "string" ? raw.version : "unknown";
    let repoUrl: string | undefined;
    if (typeof raw.repository === "string") {
      repoUrl = raw.repository;
    } else if (
      raw.repository &&
      typeof raw.repository === "object" &&
      "url" in raw.repository &&
      typeof (raw.repository as { url?: unknown }).url === "string"
    ) {
      repoUrl = (raw.repository as { url: string }).url;
    }
    return { version, repoUrl };
  } catch {
    return { version: "unknown" };
  }
}

function formatExecError(err: unknown): string {
  if (err && typeof err === "object") {
    const rec = err as {
      stderr?: unknown;
      stdout?: unknown;
      message?: unknown;
      code?: unknown;
    };
    const stderrText =
      typeof rec.stderr === "string"
        ? rec.stderr.trim()
        : Buffer.isBuffer(rec.stderr)
          ? rec.stderr.toString("utf8").trim()
          : "";
    if (stderrText) return stderrText;
    if (typeof rec.message === "string" && rec.message.trim()) {
      return rec.message.trim();
    }
  }
  return String(err);
}

function defaultExec(file: string, args: string[], opts: ExecOptions): string {
  return execFileSync(file, args, {
    cwd: opts.cwd,
    env: opts.env ?? process.env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
}

function validInferredPrefix(prefix: string | undefined): string | undefined {
  // Reject empty matches (e.g. "/pnpm-global/...") and bare Windows drive
  // letters (e.g. "C:") which lack a directory separator and are drive-relative.
  if (!prefix || /^[a-zA-Z]:$/.test(prefix)) return undefined;
  return prefix;
}

/**
 * Infer the installation prefix from the running CLI's `packageRoot`.
 * Supports both pnpm isolated globals (`<prefix>/pnpm-global/.../node_modules/champ`)
 * and legacy npm globals (`<prefix>/lib/node_modules/champ`).
 */
export function inferInstallPrefix(packageRoot: string): string | undefined {
  const normalized = /^[a-zA-Z]:[/\\]|^[/\\]/.test(packageRoot)
    ? packageRoot
    : path.resolve(packageRoot);
  const pnpmMatch =
    /^(.*)[/\\]pnpm-global[/\\](?:.+[/\\])?node_modules[/\\]champ[/\\]?$/.exec(
      normalized,
    );
  const pnpmPrefix = validInferredPrefix(pnpmMatch?.[1]);
  if (pnpmPrefix) return pnpmPrefix;

  const npmMatch = /^(.*)[/\\]lib[/\\]node_modules[/\\]champ[/\\]?$/.exec(
    normalized,
  );
  return validInferredPrefix(npmMatch?.[1]);
}

function sameDirectory(a: string, b: string): boolean {
  const compare = (left: string, right: string): boolean =>
    process.platform === "win32"
      ? left.toLowerCase() === right.toLowerCase()
      : left === right;
  if (compare(a, b)) return true;
  try {
    return compare(fs.realpathSync(a), fs.realpathSync(b));
  } catch {
    return false;
  }
}

/**
 * Return the path of an existing `champ` executable that appears earlier on
 * `PATH` than `installedBinary`, or `undefined` when `installedBinary` wins.
 */
export function findShadowingBinary(
  installedBinary: string,
  env: NodeJS.ProcessEnv,
  exists: (target: string) => boolean = fs.existsSync,
): string | undefined {
  const rawPath = env.PATH ?? env.Path;
  if (!rawPath) return undefined;

  const targetResolved = path.resolve(installedBinary);
  const targetDir = path.dirname(targetResolved);
  const binName = path.basename(targetResolved);
  const candidates =
    process.platform === "win32" && !path.extname(binName)
      ? [`${binName}.cmd`, `${binName}.exe`, binName]
      : [binName];

  for (const entry of rawPath.split(path.delimiter)) {
    const dir = entry.trim();
    if (!dir) continue;
    const resolvedDir = path.resolve(dir);
    if (sameDirectory(resolvedDir, targetDir)) return undefined;
    for (const name of candidates) {
      const candidate = path.join(resolvedDir, name);
      if (exists(candidate)) return candidate;
    }
  }
  return undefined;
}

function resolveInstallPrefix(
  options: UpdateCommandOptions,
  packageRoot: string,
  env: NodeJS.ProcessEnv,
  homedir: () => string,
): string {
  return (
    options.prefix ??
    inferInstallPrefix(packageRoot) ??
    env.CHAMP_PREFIX ??
    path.join(homedir(), ".local")
  );
}

function extractNormalizedVersion(raw: string): string | null {
  const match = /\bv?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\b/.exec(raw.trim());
  return match ? match[1] : null;
}

function versionsMatchExactly(
  reportedOutput: string,
  targetVersion: string,
): boolean {
  const reported = extractNormalizedVersion(reportedOutput);
  const target = extractNormalizedVersion(targetVersion);
  if (!reported || !target) return false;
  return compareSemver(reported, target) === 0 && reported === target;
}

function execOptions(
  command: string,
  base: { cwd: string; env?: Record<string, string | undefined> },
  platform: NodeJS.Platform = process.platform,
): { cwd: string; env?: Record<string, string | undefined>; shell?: boolean } {
  if (platform === "win32" && /\.(?:cmd|bat)$/i.test(command)) {
    return { ...base, shell: true };
  }
  return base;
}

function resolvePnpmCommand(
  exec: ExecFn,
  cwd: string,
  platform: NodeJS.Platform = process.platform,
): string[] {
  const candidates = platform === "win32" ? ["pnpm", "pnpm.cmd"] : ["pnpm"];
  for (const bin of candidates) {
    try {
      exec(bin, ["--version"], execOptions(bin, { cwd }, platform));
      return [bin];
    } catch {
      // try next candidate
    }
  }
  return [platform === "win32" ? "corepack.cmd" : "corepack", "pnpm"];
}

interface GlobalInstallInput {
  exec: ExecFn;
  exists: (target: string) => boolean;
  readFile: (target: string, encoding: BufferEncoding) => string;
  readdir: (target: string) => string[];
  rename: (from: string, to: string) => void;
  rm: (target: string, opts: { recursive: boolean; force: boolean }) => void;
  env: NodeJS.ProcessEnv;
  packageRoot: string;
  prefix: string;
  tarballPath: string;
  targetVersion: string;
  stdout: (text: string) => void;
  stderr: (text: string) => void;
}

function shellQuoteArg(value: string): string {
  if (/^[A-Za-z0-9_./:=+-]+$/.test(value)) return value;
  return `'${value.replace(/'/g, "'\\''")}'`;
}

function psQuoteArg(value: string): string {
  return `'${value.replace(/'/g, "''")}'`;
}

export function formatCleanupCommand(paths: string[]): string {
  if (process.platform === "win32") {
    return `Remove-Item -Recurse -Force ${paths.map(psQuoteArg).join(", ")}`;
  }
  return `rm -rf ${paths.map(shellQuoteArg).join(" ")}`;
}

function safeRealpath(target: string): string {
  try {
    return fs.realpathSync(target);
  } catch {
    return path.resolve(target);
  }
}

function readPackageName(
  moduleDir: string,
  exists: (target: string) => boolean,
  readFile: (target: string, encoding: BufferEncoding) => string,
): string | null {
  const pkgPath = path.join(moduleDir, "package.json");
  if (!exists(pkgPath)) return null;
  try {
    const parsed = JSON.parse(readFile(pkgPath, "utf8")) as { name?: unknown };
    return typeof parsed.name === "string" ? parsed.name : null;
  } catch {
    return null;
  }
}

function isSafeChampModuleDir(
  moduleDir: string,
  exists: (target: string) => boolean,
  readFile: (target: string, encoding: BufferEncoding) => string,
): boolean {
  if (!exists(moduleDir)) return false;
  if (exists(path.join(moduleDir, ".git"))) return false;
  return readPackageName(moduleDir, exists, readFile) === "champ";
}

function collectPnpmModuleDirs(
  basePrefix: string,
  exists: (target: string) => boolean,
  readFile: (target: string, encoding: BufferEncoding) => string,
  readdir: (target: string) => string[],
): string[] {
  const dirs: string[] = [];
  const globalV5 = path.join(basePrefix, "pnpm-global", "5");
  const topModule = path.join(globalV5, "node_modules", "champ");
  if (isSafeChampModuleDir(topModule, exists, readFile)) {
    dirs.push(topModule);
  }
  const storeDir = path.join(globalV5, ".pnpm");
  if (exists(storeDir)) {
    try {
      for (const entry of readdir(storeDir)) {
        if (entry.startsWith("champ@")) {
          dirs.push(path.join(storeDir, entry));
        }
      }
    } catch {
      // Ignore unreadable store directory
    }
  }
  return dirs;
}

function isChampBinaryArtifact(
  binPath: string,
  installedBinary: string,
  hasAssociatedModule: boolean,
  exists: (target: string) => boolean,
  readFile: (target: string, encoding: BufferEncoding) => string,
): boolean {
  if (!exists(binPath)) return false;
  if (sameDirectory(path.dirname(binPath), path.dirname(installedBinary))) {
    return false;
  }
  const resolvedBin = safeRealpath(binPath);
  const resolvedInstalled = safeRealpath(installedBinary);
  const isDistinctTarget =
    process.platform === "win32"
      ? resolvedBin.toLowerCase() !== resolvedInstalled.toLowerCase()
      : resolvedBin !== resolvedInstalled;
  if (!isDistinctTarget) return false;

  if (hasAssociatedModule) return true;

  try {
    const stat = fs.lstatSync(binPath);
    if (stat.isSymbolicLink()) {
      const linkTarget = fs.readlinkSync(binPath);
      return (
        /(?:node_modules[/\\]champ|pnpm-global|dist[/\\]cli\.js|[/\\]bin[/\\]champ(?:\.cmd|\.exe)?)/i.test(
          linkTarget,
        ) || /node_modules[/\\]champ/i.test(resolvedBin)
      );
    }
    if (stat.isFile() && stat.size > 0 && stat.size <= 8192) {
      const content = readFile(binPath, "utf8");
      return /(?:node_modules[/\\]+champ|pnpm-global|dist[/\\]+cli\.js|\bexec\s+[^\r\n]*[/\\]champ\b)/i.test(
        content,
      );
    }
  } catch {
    return false;
  }
  return false;
}

export interface PreviousInstallCleanupResult {
  removed: string[];
  manual: string[];
  shadowing?: string;
}

/**
 * Clean safe, verified previous `champ` installations (shadowing shims on
 * PATH and stale npm/pnpm `champ` module directories), or emit exact manual
 * commands if any item cannot be safely removed automatically.
 */
export function cleanupPreviousInstallations(input: {
  installedBinary: string;
  prefix: string;
  env: NodeJS.ProcessEnv;
  exists: (target: string) => boolean;
  readFile: (target: string, encoding: BufferEncoding) => string;
  readdir: (target: string) => string[];
  rm: (target: string, opts: { recursive: boolean; force: boolean }) => void;
  stderr: (text: string) => void;
}): PreviousInstallCleanupResult {
  const {
    installedBinary,
    prefix,
    env,
    exists,
    readFile,
    readdir,
    rm,
    stderr,
  } = input;
  const targetDir = path.dirname(path.resolve(installedBinary));
  const autoRemovable: string[] = [];
  const manualOnly: string[] = [];
  const seenPaths = new Set<string>();
  const seenDirs = new Set<string>();

  const addUnique = (list: string[], target: string): void => {
    const resolved = path.resolve(target);
    const key =
      process.platform === "win32" ? resolved.toLowerCase() : resolved;
    if (seenPaths.has(key)) return;
    seenPaths.add(key);
    list.push(resolved);
  };

  for (const modDir of [
    path.join(prefix, "lib", "node_modules", "champ"),
    path.join(prefix, "node_modules", "champ"),
  ]) {
    if (isSafeChampModuleDir(modDir, exists, readFile)) {
      addUnique(autoRemovable, modDir);
    }
  }

  const rawPath = env.PATH ?? env.Path ?? "";
  const binNames =
    process.platform === "win32"
      ? ["champ.cmd", "champ.exe", "champ.ps1", "champ"]
      : ["champ"];

  for (const entry of rawPath.split(path.delimiter)) {
    const dir = entry.trim();
    if (!dir) continue;
    const resolvedDir = path.resolve(dir);
    const dirKey =
      process.platform === "win32" ? resolvedDir.toLowerCase() : resolvedDir;
    if (seenDirs.has(dirKey) || sameDirectory(resolvedDir, targetDir)) {
      continue;
    }
    seenDirs.add(dirKey);

    const entryBins = binNames
      .map((name) => path.join(resolvedDir, name))
      .filter((candidate) => exists(candidate));

    const entryPrefix =
      path.basename(resolvedDir).toLowerCase() === "bin"
        ? path.dirname(resolvedDir)
        : resolvedDir;

    const moduleDirs: string[] = [];
    if (!sameDirectory(entryPrefix, prefix)) {
      for (const candidateMod of [
        path.join(entryPrefix, "lib", "node_modules", "champ"),
        path.join(entryPrefix, "node_modules", "champ"),
        ...collectPnpmModuleDirs(entryPrefix, exists, readFile, readdir),
      ]) {
        if (
          exists(candidateMod) &&
          !exists(path.join(candidateMod, ".git")) &&
          (candidateMod.includes(`${path.sep}.pnpm${path.sep}`) ||
            readPackageName(candidateMod, exists, readFile) === "champ")
        ) {
          moduleDirs.push(candidateMod);
        }
      }
    }

    const hasAssociatedModule = moduleDirs.length > 0;
    for (const binPath of entryBins) {
      if (
        isChampBinaryArtifact(
          binPath,
          installedBinary,
          hasAssociatedModule,
          exists,
          readFile,
        )
      ) {
        addUnique(autoRemovable, binPath);
      } else {
        addUnique(manualOnly, binPath);
      }
    }
    for (const modDir of moduleDirs) {
      addUnique(autoRemovable, modDir);
    }
  }

  const removed: string[] = [];
  const failed: string[] = [];
  for (const item of autoRemovable) {
    try {
      rm(item, { recursive: true, force: true });
      removed.push(item);
    } catch {
      failed.push(item);
    }
  }

  if (removed.length > 0) {
    stderr(
      `[champ] removed previous installation item(s):\n${removed.map((p) => `  - ${p}\n`).join("")}`,
    );
  }

  const remainingShadow = findShadowingBinary(installedBinary, env, exists);
  const manualTargets = [...new Set([...manualOnly, ...failed])];
  if (
    remainingShadow &&
    !manualTargets.includes(path.resolve(remainingShadow))
  ) {
    manualTargets.unshift(path.resolve(remainingShadow));
  }

  if (remainingShadow) {
    stderr(
      `champ: warning: updated ${installedBinary}, but ${remainingShadow} appears earlier on PATH.\n`,
    );
  }
  if (manualTargets.length > 0) {
    stderr(
      `champ: remove the previous installation item(s) manually:\n  ${formatCleanupCommand(manualTargets)}\n`,
    );
  }
  if (remainingShadow) {
    const pathCmd =
      process.platform === "win32"
        ? `$env:Path = "${targetDir};$env:Path"`
        : `export PATH="${targetDir}:$PATH"`;
    stderr(
      `champ: or put ${targetDir} ahead of ${remainingShadow} on PATH:\n  ${pathCmd}\n`,
    );
  }

  return { removed, manual: manualTargets, shadowing: remainingShadow };
}

/**
 * Install into an isolated pnpm global dir. The previous global dir is held as
 * a sibling and restored if the new binary cannot report the target version.
 */
function installWithRollback(input: GlobalInstallInput): void {
  const {
    exec,
    exists,
    readFile,
    readdir,
    rename,
    rm,
    env,
    packageRoot,
    prefix,
    tarballPath,
    targetVersion,
    stderr,
  } = input;
  const globalDir = path.join(prefix, "pnpm-global");
  const binDir = path.join(prefix, "bin");
  const backupDir = `${globalDir}.rollback`;
  const failedDir = `${globalDir}.failed`;
  const hadInstall = exists(globalDir);
  const childEnv: Record<string, string | undefined> = {
    ...env,
    PATH: `${binDir}${path.delimiter}${env.PATH ?? ""}`,
  };
  const opts = { cwd: packageRoot, env: childEnv };
  const pnpm = resolvePnpmCommand(exec, packageRoot);

  if (exists(backupDir)) rm(backupDir, { recursive: true, force: true });
  if (hadInstall) rename(globalDir, backupDir);

  try {
    exec(
      pnpm[0],
      [
        ...pnpm.slice(1),
        "add",
        "-g",
        "--global-dir",
        globalDir,
        "--global-bin-dir",
        binDir,
        "--ignore-scripts",
        tarballPath,
      ],
      execOptions(pnpm[0], opts),
    );
    const posixBinary = path.join(binDir, "champ");
    const winBinary = path.join(binDir, "champ.cmd");
    const binary =
      process.platform === "win32" && exists(winBinary)
        ? winBinary
        : posixBinary;
    if (!exists(binary)) {
      throw new Error(`installed binary missing at ${binary}`);
    }
    const version = exec(binary, ["--version"], execOptions(binary, opts));
    if (!versionsMatchExactly(version, targetVersion)) {
      throw new Error(
        `installed version mismatch: expected ${targetVersion}, got ${version.trim() || "(no output)"}`,
      );
    }
    if (hadInstall) rm(backupDir, { recursive: true, force: true });
    cleanupPreviousInstallations({
      installedBinary: binary,
      prefix,
      env,
      exists,
      readFile,
      readdir,
      rm,
      stderr,
    });
  } catch (err) {
    if (hadInstall) {
      if (exists(failedDir)) rm(failedDir, { recursive: true, force: true });
      if (exists(globalDir)) rename(globalDir, failedDir);
      rename(backupDir, globalDir);
      rm(failedDir, { recursive: true, force: true });
    }
    stderr(
      `champ: global install failed${hadInstall ? "; rolled back to previous version" : ""}: ${formatExecError(err)}\n`,
    );
    throw err;
  }
}

/** Check prerequisites and update (or report status for) the global CLI install. */
export async function runUpdateCommand(
  options: UpdateCommandOptions,
  deps: UpdateDeps = {},
): Promise<number> {
  const stdout = deps.stdout ?? ((text: string) => process.stdout.write(text));
  const stderr = deps.stderr ?? ((text: string) => process.stderr.write(text));
  const exec = deps.exec ?? defaultExec;
  const exists = deps.existsSync ?? fs.existsSync;
  const readFile = deps.readFileSync ?? fs.readFileSync;
  const readdir = deps.readdirSync ?? fs.readdirSync;
  const writeFile = deps.writeFileSync ?? fs.writeFileSync;
  const mkdtemp = deps.mkdtempSync ?? fs.mkdtempSync;
  const rm = deps.rmSync ?? fs.rmSync;
  const tmpdir = deps.tmpdir ?? os.tmpdir;
  const homedir = deps.homedir ?? os.homedir;
  const rename = deps.renameSync ?? fs.renameSync;
  const env = deps.env ?? process.env;
  const nodeExecPath = deps.nodeExecPath ?? process.execPath;
  const packageRoot = deps.packageRoot ?? path.resolve(__dirname, "..");

  const manifest = readManifest(packageRoot, readFile, exists);
  const currentVersion = deps.currentVersion ?? manifest.version;
  const embeddedCommit =
    typeof __CHAMP_BUILD_COMMIT__ !== "undefined"
      ? __CHAMP_BUILD_COMMIT__
      : undefined;
  const currentCommit = deps.currentCommit ?? embeddedCommit ?? "unknown";

  const rawRepo = options.repo ?? env.CHAMP_UPDATE_REPO ?? manifest.repoUrl;
  const repoErr =
    rawRepo !== undefined ? validateRepoOrRef(rawRepo, "repo") : null;
  if (repoErr) {
    stderr(`champ: ${repoErr}\n`);
    return 2;
  }
  if (options.ref !== undefined) {
    const refErr = validateRepoOrRef(options.ref, "ref");
    if (refErr) {
      stderr(`champ: ${refErr}\n`);
      return 2;
    }
  }
  const repoUrl = normalizeRepoUrl(rawRepo);

  // Protect developer `npm link` checkouts from accidental global overwrite.
  if (
    exists(path.join(packageRoot, ".git")) &&
    !options.check &&
    !options.force
  ) {
    stderr(
      `champ: running from a local git checkout (${packageRoot}).\n` +
        `champ: pull and rebuild directly (` +
        "`git pull && node esbuild.mjs --production`" +
        `), or pass --force to install globally from ${repoUrl}.\n`,
    );
    return 1;
  }

  // Stable updates install the exact artifact built and published by CI.
  // An explicit --ref is the edge channel: build the requested git ref locally.
  let matchedReleaseTag: string | null = null;
  const installedCommitLabel =
    currentCommit !== "unknown" ? currentCommit.slice(0, 7) : undefined;
  let releaseSameVersion = false;
  if (options.ref === undefined) {
    const githubRepo = parseGithubRepo(repoUrl);
    if (githubRepo) {
      const fetchFn =
        deps.fetchFn ??
        ((url: string) =>
          fetch(url, {
            headers: {
              Accept: "application/vnd.github+json",
              "User-Agent": "champ-cli",
            },
          }));
      let lookup: ReleaseLookup = { target: null, unsigned: false };
      try {
        lookup = await fetchReleaseTarget(githubRepo, fetchFn);
      } catch {
        lookup = { target: null, unsigned: false };
      }
      const target = lookup.target;

      if (lookup.unsigned && !options.check) {
        stderr(
          "champ: published release has no signed checksum; refusing to install an unsigned artifact.\n",
        );
        return 1;
      }

      const sameVersion =
        target !== null && compareSemver(target.version, currentVersion) === 0;
      releaseSameVersion = sameVersion;

      if (target) {
        stderr(
          `champ: installed ${currentVersion}${installedCommitLabel ? ` (${installedCommitLabel})` : ""}\n`,
        );
        stderr(`champ: latest    ${target.version} (${target.tag})\n`);
      }

      if (target && sameVersion && !options.force) {
        matchedReleaseTag = target.tag;
      }

      if (
        target &&
        (options.force || compareSemver(target.version, currentVersion) > 0)
      ) {
        if (options.check) {
          stdout(
            options.force && sameVersion
              ? `Already at latest: champ ${currentVersion} (${target.tag}). Run 'champ update --force' to reinstall.\n`
              : `Update available: champ ${currentVersion} -> ${target.version} (${target.tag}). Run 'champ update' to install.\n`,
          );
          return 0;
        }

        const releaseDir = mkdtemp(path.join(tmpdir(), "champ-release-"));
        try {
          stderr(
            options.force && sameVersion
              ? `[champ] reinstalling champ ${target.version} (${target.tag})...\n`
              : `[champ] updating champ: ${currentVersion} -> ${target.version}...\n`,
          );
          stderr(
            `[champ] downloading ${target.assetName} from ${target.tag}...\n`,
          );
          const download = await fetchFn(target.assetUrl);
          if (!download.ok) {
            throw new Error(`download failed with HTTP ${download.status}`);
          }
          const tarballPath = path.join(releaseDir, target.assetName);
          const artifact = Buffer.from(await download.arrayBuffer());
          writeFile(tarballPath, artifact);

          const [checksumResponse, signatureResponse] = await Promise.all([
            fetchFn(target.checksumUrl),
            fetchFn(target.signatureUrl),
          ]);
          if (!checksumResponse.ok || !signatureResponse.ok) {
            throw new Error(
              `signed checksum download failed (${checksumResponse.status ?? "?"}/${signatureResponse.status ?? "?"})`,
            );
          }
          const verified = verifySignedChecksum({
            artifact,
            checksum: Buffer.from(await checksumResponse.arrayBuffer()),
            signature: Buffer.from(await signatureResponse.arrayBuffer()),
            publicKeyPem: deps.publicKeyPem,
          });
          if (!verified.ok) {
            throw new Error(verified.error ?? "signature verification failed");
          }

          const resolvedPrefix = resolveInstallPrefix(
            options,
            packageRoot,
            env,
            homedir,
          );
          installWithRollback({
            exec,
            exists,
            readFile,
            readdir,
            rename,
            rm,
            env,
            packageRoot: releaseDir,
            prefix: resolvedPrefix,
            tarballPath,
            targetVersion: target.version,
            stdout,
            stderr,
          });
          stdout(
            options.force && sameVersion
              ? `Reinstalled champ ${target.version} (${target.tag}).\n`
              : `Updated champ: ${currentVersion} -> ${target.version}.\n`,
          );
          return 0;
        } catch (err) {
          stderr(`champ: release install failed: ${formatExecError(err)}\n`);
          return 1;
        } finally {
          rm(releaseDir, { recursive: true, force: true });
        }
      }

      stderr(
        target && releaseSameVersion
          ? `[champ] published release matches ${target.version}; checking default branch for newer commits...\n`
          : target
            ? "[champ] no newer published CLI tarball; checking default branch...\n"
            : "[champ] no published CLI tarball; building from default branch...\n",
      );
    }
  }

  try {
    exec("git", ["--version"], { cwd: packageRoot });
  } catch {
    if (matchedReleaseTag) {
      stdout(
        `Already up to date: champ ${currentVersion} (${matchedReleaseTag}). No download needed.\n`,
      );
      return 0;
    }
    stderr("champ: missing required tool 'git' on PATH.\n");
    return 1;
  }

  const targetRef = options.ref ?? "HEAD";
  if (!matchedReleaseTag) {
    stderr(
      `champ: installed ${currentVersion}${installedCommitLabel ? ` (${installedCommitLabel})` : ""}\n`,
    );
  }

  let remoteFullSha = "";
  try {
    const lsOut = exec("git", ["ls-remote", repoUrl, targetRef], {
      cwd: tmpdir(),
    });
    const firstLine = lsOut
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find(Boolean);
    remoteFullSha = firstLine ? firstLine.split(/\s+/)[0] : "";
  } catch (err) {
    if (matchedReleaseTag) {
      stdout(
        `Already up to date: champ ${currentVersion} (${matchedReleaseTag}). No download needed.\n`,
      );
      return 0;
    }
    stderr(`champ: failed to query ${repoUrl}: ${formatExecError(err)}\n`);
    return 1;
  }

  if (!remoteFullSha) {
    stderr(`champ: ref "${targetRef}" not found in ${repoUrl}.\n`);
    return 1;
  }
  const remoteShortSha = remoteFullSha.slice(0, 7);
  stderr(`champ: target    ${targetRef} (${remoteShortSha})\n`);

  if (!options.force && sameCommitPrefix(currentCommit, remoteFullSha)) {
    stdout(
      `Already up to date: champ ${currentVersion} (${matchedReleaseTag ?? remoteShortSha}). No download needed.\n`,
    );
    return 0;
  }

  const workDir = mkdtemp(path.join(tmpdir(), "champ-update-"));
  const cloneDir = path.join(workDir, "champ");
  try {
    stderr(
      `[champ] fetching ${repoUrl} (${options.ref ?? "default branch"})...\n`,
    );
    const cloneArgs = [
      "clone",
      "--depth",
      "1",
      ...(options.ref ? ["--branch", options.ref] : []),
      repoUrl,
      cloneDir,
    ];
    try {
      exec("git", cloneArgs, { cwd: workDir });
    } catch (err) {
      stderr(`champ: git clone failed: ${formatExecError(err)}\n`);
      return 1;
    }

    const remoteManifest = readManifest(cloneDir, readFile, exists);
    const targetVersion = remoteManifest.version;
    let headShort = remoteShortSha;
    try {
      const parsed = exec("git", ["rev-parse", "--short", "HEAD"], {
        cwd: cloneDir,
      }).trim();
      if (parsed) headShort = parsed;
    } catch {
      // ls-remote short SHA is already available as fallback.
    }

    const versionCmp = compareSemver(targetVersion, currentVersion);
    const commitKnown = Boolean(currentCommit && currentCommit !== "unknown");
    const sameCommit =
      commitKnown && sameCommitPrefix(currentCommit, remoteFullSha);

    if (!options.force && matchedReleaseTag && versionCmp < 0) {
      stdout(
        `Already up to date: champ ${currentVersion} (${matchedReleaseTag}). No download needed.\n`,
      );
      return 0;
    }

    if (options.check) {
      if (versionCmp > 0) {
        stdout(
          `Update available: champ ${currentVersion} -> ${targetVersion} (${headShort}). Run 'champ update' to install.\n`,
        );
      } else if (commitKnown && !sameCommit) {
        stdout(
          `Update available: champ ${currentVersion} (${currentCommit} -> ${headShort}). Run 'champ update' to install.\n`,
        );
      } else if (!commitKnown) {
        stdout(
          `Current: champ ${currentVersion}; remote: ${targetVersion} (${headShort}). Run 'champ update' to install.\n`,
        );
      } else {
        stdout(
          `Already up to date: champ ${currentVersion} (${headShort}). No download needed.\n`,
        );
      }
      return 0;
    }

    if (!options.force && versionCmp === 0 && sameCommit) {
      stdout(
        `Already up to date: champ ${currentVersion} (${headShort}). No download needed.\n`,
      );
      return 0;
    }

    const commitOnlyUpdate = versionCmp === 0 && commitKnown && !sameCommit;
    const reinstalling =
      options.force && versionCmp === 0 && (sameCommit || !commitKnown);
    stderr(
      reinstalling
        ? `[champ] reinstalling champ ${targetVersion} (${headShort})...\n`
        : commitOnlyUpdate
          ? `[champ] updating champ ${targetVersion}: ${installedCommitLabel} -> ${headShort}...\n`
          : `[champ] updating champ: ${currentVersion} -> ${targetVersion} (${headShort})...\n`,
    );
    try {
      const pnpm = resolvePnpmCommand(exec, cloneDir);
      exec(
        pnpm[0],
        [...pnpm.slice(1), "install", "--frozen-lockfile", "--ignore-scripts"],
        { cwd: cloneDir },
      );
      exec(nodeExecPath, ["esbuild.mjs", "--production"], { cwd: cloneDir });
      exec(pnpm[0], [...pnpm.slice(1), "pack", "--pack-destination", workDir], {
        cwd: cloneDir,
      });
    } catch (err) {
      stderr(`champ: build failed: ${formatExecError(err)}\n`);
      return 1;
    }

    const tgzName = readdir(workDir).find((name) => name.endsWith(".tgz"));
    if (!tgzName) {
      stderr(
        `champ: pnpm pack did not produce a .tgz archive in ${workDir}.\n`,
      );
      return 1;
    }
    const tarballPath = path.join(workDir, tgzName);

    const resolvedPrefix = resolveInstallPrefix(
      options,
      packageRoot,
      env,
      homedir,
    );
    stderr(`[champ] installing ${tgzName}...\n`);
    try {
      installWithRollback({
        exec,
        exists,
        readFile,
        readdir,
        rename,
        rm,
        env,
        packageRoot: workDir,
        prefix: resolvedPrefix,
        tarballPath,
        targetVersion,
        stdout,
        stderr,
      });
    } catch {
      return 1;
    }

    stdout(
      reinstalling
        ? `Reinstalled champ ${targetVersion} (${headShort}).\n`
        : commitOnlyUpdate
          ? `Updated champ ${targetVersion} (${installedCommitLabel} -> ${headShort}).\n`
          : `Updated champ: ${currentVersion} -> ${targetVersion}.\n`,
    );
    return 0;
  } finally {
    rm(workDir, { recursive: true, force: true });
  }
}
