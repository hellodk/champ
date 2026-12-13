import { createHash, generateKeyPairSync, sign } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import {
  compareSemver,
  DEFAULT_UPDATE_REPO,
  findShadowingBinary,
  inferInstallPrefix,
  normalizeRepoUrl,
  runUpdateCommand,
  sameCommitPrefix,
  validateRepoOrRef,
  type ExecFn,
  type UpdateDeps,
  type UpdateFetchFn,
} from "@/cli/update";

interface RecordedCall {
  file: string;
  args: string[];
  cwd: string;
}

type InstallBehavior = "ok" | "fail" | "wrong-version" | "missing-bin";

function makeHarness(overrides: {
  installedVersion?: string;
  installedCommit?: string;
  installedRepo?: string;
  isGitCheckout?: boolean;
  remoteSha?: string;
  remoteVersion?: string;
  env?: Record<string, string>;
  execImpl?: (
    call: RecordedCall,
    cloneDir: string | null,
  ) => string | undefined;
  installBehavior?: InstallBehavior;
  publicKeyPem?: string;
}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "champ-upd-test-"));
  const prefix = path.join(root, ".local");
  const pkgRoot = path.join(root, "pkg");
  fs.mkdirSync(pkgRoot, { recursive: true });
  fs.writeFileSync(
    path.join(pkgRoot, "package.json"),
    JSON.stringify({
      name: "champ",
      version: overrides.installedVersion ?? "2.0.2",
      repository: {
        type: "git",
        url: overrides.installedRepo ?? "git+https://github.com/hellodk/champ",
      },
    }),
  );
  if (overrides.isGitCheckout) fs.mkdirSync(path.join(pkgRoot, ".git"));

  const out: string[] = [];
  const err: string[] = [];
  const calls: RecordedCall[] = [];
  let createdWorkDir = "";
  const remoteSha =
    overrides.remoteSha ?? "9999999abcdef1234567890abcdef1234567890ab";
  const installedVersion = overrides.installedVersion ?? "2.0.2";
  const targetVersion = overrides.remoteVersion ?? "2.1.0";
  const behavior = overrides.installBehavior ?? "ok";

  const exec: ExecFn = (file, args, opts) => {
    const call = { file, args, cwd: opts.cwd };
    calls.push(call);
    const override = overrides.execImpl?.(
      call,
      createdWorkDir ? path.join(createdWorkDir, "champ") : null,
    );
    if (override !== undefined) return override;

    if (file === "git" && args[0] === "--version")
      return "git version 2.43.0\n";
    if (file === "pnpm" && args[0] === "--version") return "10.29.3\n";
    if (file === "corepack" && args[0] === "pnpm") return "10.29.3\n";
    if (file === "git" && args[0] === "ls-remote") {
      return `${remoteSha}\tHEAD\n`;
    }
    if (file === "git" && args[0] === "clone") {
      const target = args[args.length - 1];
      createdWorkDir = path.dirname(target);
      fs.mkdirSync(target, { recursive: true });
      fs.writeFileSync(
        path.join(target, "package.json"),
        JSON.stringify({ name: "champ", version: targetVersion }),
      );
      fs.writeFileSync(
        path.join(target, "pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
      );
      return "";
    }
    if (file === "git" && args[0] === "rev-parse") {
      return `${remoteSha.slice(0, 7)}\n`;
    }
    if (args[0] === "pack") {
      const dest = args[args.indexOf("--pack-destination") + 1] ?? opts.cwd;
      fs.writeFileSync(
        path.join(dest, `champ-${targetVersion}.tgz`),
        "fake-tgz",
      );
      return "";
    }
    const tarballVersion =
      /champ-cli-(\d+\.\d+\.\d+)\.tgz$/.exec(args.at(-1) ?? "")?.[1] ??
      targetVersion;
    if (args.includes("add") && args.includes("-g")) {
      if (behavior === "fail") throw new Error("pnpm add failed: EACCES");
      const globalDir = args[args.indexOf("--global-dir") + 1];
      const binDir = args[args.indexOf("--global-bin-dir") + 1];
      const version = behavior === "wrong-version" ? "0.0.0" : tarballVersion;
      const moduleDir = path.join(globalDir, "5", "node_modules", "champ");
      fs.mkdirSync(moduleDir, { recursive: true });
      fs.writeFileSync(
        path.join(moduleDir, "package.json"),
        JSON.stringify({ name: "champ", version }),
      );
      if (behavior !== "missing-bin") {
        fs.mkdirSync(binDir, { recursive: true });
        fs.writeFileSync(path.join(binDir, "champ"), "#!/bin/sh\n");
      } else {
        fs.rmSync(path.join(binDir, "champ"), { force: true });
      }
      return "";
    }
    if (file.endsWith(path.join("bin", "champ"))) {
      const binaryPrefix = path.resolve(path.dirname(file), "..");
      const manifest = path.join(
        binaryPrefix,
        "pnpm-global",
        "5",
        "node_modules",
        "champ",
        "package.json",
      );
      const version = behavior === "wrong-version" ? "0.0.0" : tarballVersion;
      if (fs.existsSync(manifest)) {
        const parsed = JSON.parse(fs.readFileSync(manifest, "utf8")) as {
          version: string;
        };
        return `champ ${parsed.version}\n`;
      }
      return `champ ${version}\n`;
    }
    return "";
  };

  const deps: UpdateDeps = {
    packageRoot: pkgRoot,
    currentCommit: overrides.installedCommit,
    nodeExecPath: "/usr/bin/node",
    env: { CHAMP_PREFIX: prefix, ...overrides.env },
    stdout: (text) => out.push(text),
    stderr: (text) => err.push(text),
    exec,
    publicKeyPem: overrides.publicKeyPem,
    fetchFn: async () => {
      throw new Error("no release in test harness");
    },
  };

  const installDir = path.join(
    prefix,
    "pnpm-global",
    "5",
    "node_modules",
    "champ",
  );
  fs.mkdirSync(installDir, { recursive: true });
  fs.writeFileSync(
    path.join(installDir, "package.json"),
    JSON.stringify({ name: "champ", version: installedVersion }),
  );
  fs.mkdirSync(path.join(prefix, "bin"), { recursive: true });
  fs.writeFileSync(path.join(prefix, "bin", "champ"), "#!/bin/sh\n");

  return {
    root,
    prefix,
    pkgRoot,
    out,
    err,
    calls,
    deps,
    installDir,
    cleanup: () => fs.rmSync(root, { recursive: true, force: true }),
  };
}

function signedReleaseFetch(
  version: string,
  key: ReturnType<typeof generateKeyPairSync>,
  options: { tamper?: boolean; omitSignature?: boolean } = {},
) {
  const name = `champ-cli-${version}.tgz`;
  const artifact = Buffer.from(`release-${version}`);
  const checksum = Buffer.from(
    `${createHash("sha256").update(artifact).digest("hex")}  ${name}\n`,
    "utf8",
  );
  const signature = sign("sha256", checksum, key.privateKey);
  const assets = [{ name, url: `https://example.test/${name}` }];
  if (!options.omitSignature) {
    assets.push({
      name: `${name}.sha256`,
      url: `https://example.test/${name}.sha256`,
    });
    assets.push({
      name: `${name}.sha256.sig`,
      url: `https://example.test/${name}.sha256.sig`,
    });
  }
  const fetchFn: UpdateFetchFn = async (url) => {
    if (url.includes("/releases?")) {
      return {
        ok: true,
        json: async () => [
          {
            tag_name: `v${version}`,
            published_at: "2026-11-29T00:00:00Z",
            assets: assets.map((asset) => ({
              name: asset.name,
              browser_download_url: asset.url,
            })),
          },
        ],
        arrayBuffer: async () => new ArrayBuffer(0),
      };
    }
    if (url.endsWith(".sha256")) {
      return {
        ok: true,
        json: async () => ({}),
        arrayBuffer: async () =>
          checksum.buffer.slice(
            checksum.byteOffset,
            checksum.byteOffset + checksum.byteLength,
          ) as ArrayBuffer,
      };
    }
    if (url.endsWith(".sha256.sig")) {
      return {
        ok: true,
        json: async () => ({}),
        arrayBuffer: async () =>
          signature.buffer.slice(
            signature.byteOffset,
            signature.byteOffset + signature.byteLength,
          ) as ArrayBuffer,
      };
    }
    if (url.startsWith("https://example.test/")) {
      return {
        ok: true,
        json: async () => ({}),
        arrayBuffer: async () => {
          const bytes = options.tamper
            ? Buffer.from("tampered-tarball")
            : artifact;
          return bytes.buffer.slice(
            bytes.byteOffset,
            bytes.byteOffset + bytes.byteLength,
          ) as ArrayBuffer;
        },
      };
    }
    return {
      ok: false,
      status: 404,
      json: async () => ({}),
      arrayBuffer: async () => new ArrayBuffer(0),
    };
  };
  return { fetchFn, name };
}

describe("cli update helpers", () => {
  it("normalizes git+ repository URLs and defaults cleanly", () => {
    expect(normalizeRepoUrl()).toBe(DEFAULT_UPDATE_REPO);
    expect(normalizeRepoUrl("git+https://github.com/hellodk/champ/")).toBe(
      "https://github.com/hellodk/champ",
    );
    expect(normalizeRepoUrl("https://example.com/repo.git/")).toBe(
      "https://example.com/repo.git",
    );
  });

  it("compares semver strings accurately", () => {
    expect(compareSemver("2.1.0", "2.0.2")).toBe(1);
    expect(compareSemver("2.0.2", "2.0.2")).toBe(0);
    expect(compareSemver("2.0.1", "2.0.2")).toBe(-1);
    expect(compareSemver("v2.0.2", "2.0.2-rc1")).toBe(1);
  });

  it("matches short and full commit prefixes cleanly", () => {
    expect(sameCommitPrefix("abc1234", "abc1234567890")).toBe(true);
    expect(sameCommitPrefix("ABC1234", "abc1234")).toBe(true);
    expect(sameCommitPrefix("unknown", "unknown")).toBe(false);
    expect(sameCommitPrefix("def9999", "abc1234567")).toBe(false);
  });

  it("rejects empty or option-like repo/ref strings", () => {
    expect(validateRepoOrRef("", "ref")).toMatch(/empty/);
    expect(validateRepoOrRef("--upload-pack=x", "repo")).toMatch(/start with/);
    expect(validateRepoOrRef("main --bad", "ref")).toMatch(/whitespace/);
    expect(validateRepoOrRef("v2.0.3", "ref")).toBeNull();
  });

  it("infers install prefix for both pnpm-global and npm global layouts", () => {
    const customPrefix = path.join(os.tmpdir(), "custom-node");
    const localPrefix = path.join(os.tmpdir(), "local-prefix");
    expect(
      inferInstallPrefix(
        path.join(
          customPrefix,
          "pnpm-global",
          "5",
          ".pnpm",
          "champ@file+..+tmp+champ-2.8.7.tgz_abc",
          "node_modules",
          "champ",
        ),
      ),
    ).toBe(customPrefix);
    expect(
      inferInstallPrefix(
        path.join(localPrefix, "pnpm-global", "5", "node_modules", "champ"),
      ),
    ).toBe(localPrefix);
    expect(
      inferInstallPrefix(
        path.join(localPrefix, "lib", "node_modules", "champ"),
      ),
    ).toBe(localPrefix);
    expect(
      inferInstallPrefix(
        "C:\\Users\\example\\.local\\pnpm-global\\5\\.pnpm\\champ@2.8.7\\node_modules\\champ",
      ),
    ).toBe("C:\\Users\\example\\.local");
    expect(
      inferInstallPrefix(path.join(os.tmpdir(), "checkout", "champ")),
    ).toBeUndefined();
    expect(
      inferInstallPrefix(
        `${path.sep}pnpm-global${path.sep}5${path.sep}node_modules${path.sep}champ`,
      ),
    ).toBeUndefined();
    expect(
      inferInstallPrefix("C:\\pnpm-global\\5\\node_modules\\champ"),
    ).toBeUndefined();
    expect(
      inferInstallPrefix("\\pnpm-global\\5\\node_modules\\champ"),
    ).toBeUndefined();
  });

  it("detects when another champ binary appears earlier on PATH", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "champ-shadow-test-"));
    try {
      const updated = path.join(root, "primary", "bin", "champ");
      const older = path.join(root, "secondary", "bin", "champ");
      const existing = new Set([updated, older]);
      const exists = (target: string) => existing.has(target);

      expect(
        findShadowingBinary(
          updated,
          {
            PATH: `${path.dirname(older)}${path.delimiter}${path.dirname(updated)}`,
          },
          exists,
        ),
      ).toBe(older);

      expect(
        findShadowingBinary(
          updated,
          {
            PATH: `${path.dirname(updated)}${path.delimiter}${path.dirname(older)}`,
          },
          exists,
        ),
      ).toBeUndefined();

      expect(findShadowingBinary(updated, {}, exists)).toBeUndefined();
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("runUpdateCommand from git", () => {
  it("reports an available update on --check without installing", async () => {
    const h = makeHarness({});
    try {
      const code = await runUpdateCommand(
        { check: true, force: false },
        h.deps,
      );
      expect(code).toBe(0);
      expect(h.out.join("")).toContain(
        "Update available: champ 2.0.2 -> 2.1.0",
      );
      expect(
        h.calls.some((c) => c.args.includes("add") && c.args.includes("-g")),
      ).toBe(false);
    } finally {
      h.cleanup();
    }
  });

  it("installs with pnpm into an isolated global dir", async () => {
    const h = makeHarness({});
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        h.deps,
      );
      expect(code).toBe(0);
      expect(h.err.join("")).toContain("champ: installed 2.0.2");
      expect(h.err.join("")).toContain(
        "[champ] updating champ: 2.0.2 -> 2.1.0",
      );
      expect(h.out.join("")).toContain("Updated champ: 2.0.2 -> 2.1.0.");
      const add = h.calls.find(
        (c) =>
          c.file === "pnpm" && c.args.includes("add") && c.args.includes("-g"),
      );
      expect(add?.args).toContain("--global-dir");
      expect(add?.args).toContain(path.join(h.prefix, "pnpm-global"));
      expect(add?.args).toContain("--global-bin-dir");
      expect(add?.args).toContain(path.join(h.prefix, "bin"));
      expect(h.calls.some((c) => c.file === "npm")).toBe(false);
    } finally {
      h.cleanup();
    }
  });

  it("refuses to overwrite a local git checkout unless --force is passed", async () => {
    const h = makeHarness({ isGitCheckout: true });
    try {
      const refused = await runUpdateCommand(
        { check: false, force: false },
        h.deps,
      );
      expect(refused).toBe(1);
      expect(h.err.join("")).toContain("local git checkout");

      const forced = await runUpdateCommand(
        { check: false, force: true },
        h.deps,
      );
      expect(forced).toBe(0);
    } finally {
      h.cleanup();
    }
  });

  it("fails gracefully when git is missing or the ref does not exist", async () => {
    const missingGit = makeHarness({
      execImpl: (call) => {
        if (call.file === "git" && call.args[0] === "--version")
          throw new Error("spawn git ENOENT");
        return "";
      },
    });
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        missingGit.deps,
      );
      expect(code).toBe(1);
      expect(missingGit.err.join("")).toContain("missing required tool 'git'");
    } finally {
      missingGit.cleanup();
    }

    const missingRef = makeHarness({
      execImpl: (call) => (call.args[0] === "ls-remote" ? "" : undefined),
    });
    try {
      const code = await runUpdateCommand(
        { check: false, force: false, ref: "nope" },
        missingRef.deps,
      );
      expect(code).toBe(1);
      expect(missingRef.err.join("")).toContain('ref "nope" not found');
    } finally {
      missingRef.cleanup();
    }
  });

  it("restores the previous global install when pnpm install fails", async () => {
    const h = makeHarness({ installBehavior: "fail" });
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        h.deps,
      );
      expect(code).toBe(1);
      expect(h.err.join("")).toContain("rolled back to previous version");
      const manifest = JSON.parse(
        fs.readFileSync(path.join(h.installDir, "package.json"), "utf8"),
      ) as { version: string };
      expect(manifest.version).toBe("2.0.2");
    } finally {
      h.cleanup();
    }
  });

  it("restores the previous global install when the new binary reports the wrong version", async () => {
    const h = makeHarness({ installBehavior: "wrong-version" });
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        h.deps,
      );
      expect(code).toBe(1);
      expect(h.err.join("")).toContain("rolled back to previous version");
      const manifest = JSON.parse(
        fs.readFileSync(path.join(h.installDir, "package.json"), "utf8"),
      ) as { version: string };
      expect(manifest.version).toBe("2.0.2");
    } finally {
      h.cleanup();
    }
  });
});

describe("released tarball updates", () => {
  const key = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const publicKeyPem = key.publicKey
    .export({
      type: "spki",
      format: "pem",
    })
    .toString();

  it("installs a published tarball only with a valid signature", async () => {
    const h = makeHarness({ publicKeyPem });
    const release = signedReleaseFetch("2.2.0", key);
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        { ...h.deps, fetchFn: release.fetchFn },
      );
      expect(code, h.err.join("")).toBe(0);
      expect(h.err.join("")).toContain("champ: installed 2.0.2");
      expect(h.err.join("")).toContain("champ: latest    2.2.0 (v2.2.0)");
      expect(h.err.join("")).toContain(
        "[champ] updating champ: 2.0.2 -> 2.2.0",
      );
      expect(h.out.join("")).toContain("Updated champ: 2.0.2 -> 2.2.0.");
      expect(h.calls.some((c) => c.args[0] === "clone")).toBe(false);
      expect(h.calls.some((c) => c.args[0] === "esbuild.mjs")).toBe(false);
    } finally {
      h.cleanup();
    }
  });

  it("rejects a tampered tarball without installing it", async () => {
    const h = makeHarness({ publicKeyPem });
    const release = signedReleaseFetch("2.2.0", key, { tamper: true });
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        { ...h.deps, fetchFn: release.fetchFn },
      );
      expect(code).toBe(1);
      expect(h.err.join("")).toContain("digest mismatch");
      expect(
        h.calls.some((c) => c.args.includes("add") && c.args.includes("-g")),
      ).toBe(false);
    } finally {
      h.cleanup();
    }
  });

  it("fails closed when the published release has no signed checksum", async () => {
    const h = makeHarness({ publicKeyPem });
    const release = signedReleaseFetch("2.2.0", key, { omitSignature: true });
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        { ...h.deps, fetchFn: release.fetchFn },
      );
      expect(code).toBe(1);
      expect(h.err.join("")).toContain("no signed checksum");
      expect(h.calls.some((c) => c.args[0] === "clone")).toBe(false);
    } finally {
      h.cleanup();
    }
  });

  it("reports a stable update from the release without installing", async () => {
    const h = makeHarness({ publicKeyPem });
    const release = signedReleaseFetch("2.2.0", key);
    try {
      const code = await runUpdateCommand(
        { check: true, force: false },
        { ...h.deps, fetchFn: release.fetchFn },
      );
      expect(code).toBe(0);
      expect(h.out.join("")).toContain(
        "Update available: champ 2.0.2 -> 2.2.0",
      );
      expect(h.calls.some((c) => c.args.includes("add"))).toBe(false);
    } finally {
      h.cleanup();
    }
  });

  it("falls back to git only when GitHub has no release response", async () => {
    const h = makeHarness({ publicKeyPem });
    const fetchFn: UpdateFetchFn = async () => ({
      ok: false,
      status: 404,
      json: async () => ({}),
      arrayBuffer: async () => new ArrayBuffer(0),
    });
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        { ...h.deps, fetchFn },
      );
      expect(code).toBe(0);
      expect(h.calls.some((c) => c.args[0] === "clone")).toBe(true);
    } finally {
      h.cleanup();
    }
  });

  it("reports up to date when stable release matches installed version and commit", async () => {
    const h = makeHarness({
      publicKeyPem,
      installedVersion: "2.2.0",
      installedCommit: "9999999abcdef1234567890abcdef1234567890ab",
    });
    const release = signedReleaseFetch("2.2.0", key);
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        { ...h.deps, fetchFn: release.fetchFn },
      );
      expect(code).toBe(0);
      expect(h.out.join("")).toContain(
        "Already up to date: champ 2.2.0 (v2.2.0). No download needed.",
      );
      expect(h.err.join("")).toContain("champ: installed 2.2.0");
      expect(h.err.join("")).toContain("champ: latest    2.2.0 (v2.2.0)");
      expect(h.calls.some((c) => c.args.includes("add"))).toBe(false);
      expect(h.calls.some((c) => c.args[0] === "clone")).toBe(false);
    } finally {
      h.cleanup();
    }
  });

  it("checks default branch and updates when stable release matches version but installedCommit is behind", async () => {
    const h = makeHarness({
      publicKeyPem,
      installedVersion: "2.2.0",
      installedCommit: "1111111abcdef1234567890abcdef1234567890ab",
      remoteSha: "9999999abcdef1234567890abcdef1234567890ab",
      remoteVersion: "2.2.1",
    });
    const release = signedReleaseFetch("2.2.0", key);
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        { ...h.deps, fetchFn: release.fetchFn },
      );
      expect(code, h.err.join("")).toBe(0);
      expect(h.calls.some((c) => c.args[0] === "clone")).toBe(true);
      expect(h.out.join("")).toContain("Updated champ: 2.2.0 -> 2.2.1.");
    } finally {
      h.cleanup();
    }
  });

  it("builds from default branch with commit messaging when release version matches but HEAD moved", async () => {
    const h = makeHarness({
      publicKeyPem,
      installedVersion: "2.2.0",
      installedCommit: "1111111abcdef1234567890abcdef1234567890ab",
      remoteSha: "9999999abcdef1234567890abcdef1234567890ab",
      remoteVersion: "2.2.0",
    });
    const release = signedReleaseFetch("2.2.0", key);
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        { ...h.deps, fetchFn: release.fetchFn },
      );
      expect(code, h.err.join("")).toBe(0);
      expect(h.err.join("")).toContain(
        "published release matches 2.2.0; checking default branch for newer commits",
      );
      expect(h.err.join("")).toContain(
        "[champ] updating champ 2.2.0: 1111111 -> 9999999",
      );
      expect(h.out.join("")).toContain(
        "Updated champ 2.2.0 (1111111 -> 9999999).",
      );
      expect(h.out.join("")).not.toContain("2.2.0 -> 2.2.0");
    } finally {
      h.cleanup();
    }
  });

  it("rolls back if installed champ binary is missing or reports non-exact version match", async () => {
    const missingBin = makeHarness({
      publicKeyPem,
      installedVersion: "2.0.2",
      installBehavior: "missing-bin",
    });
    const release = signedReleaseFetch("2.2.0", key);
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        { ...missingBin.deps, fetchFn: release.fetchFn },
      );
      expect(code).toBe(1);
      expect(missingBin.err.join("")).toContain("installed binary missing at");
      expect(missingBin.err.join("")).toContain("rolled back");
    } finally {
      missingBin.cleanup();
    }

    const mismatch = makeHarness({
      publicKeyPem,
      installedVersion: "2.0.2",
      execImpl: (call) => {
        if (call.file.endsWith(path.join("bin", "champ"))) {
          return "champ 2.2.0-rc1\n";
        }
        return undefined;
      },
    });
    const release2 = signedReleaseFetch("2.2.0", key);
    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        { ...mismatch.deps, fetchFn: release2.fetchFn },
      );
      expect(code).toBe(1);
      expect(mismatch.err.join("")).toContain("installed version mismatch");
      expect(mismatch.err.join("")).toContain("rolled back");
    } finally {
      mismatch.cleanup();
    }
  });

  it("reinstalls when stable release matches installed version with --force", async () => {
    const h = makeHarness({ publicKeyPem, installedVersion: "2.2.0" });
    const release = signedReleaseFetch("2.2.0", key);
    try {
      const code = await runUpdateCommand(
        { check: false, force: true },
        { ...h.deps, fetchFn: release.fetchFn },
      );
      expect(code, h.err.join("")).toBe(0);
      expect(h.err.join("")).toContain(
        "[champ] reinstalling champ 2.2.0 (v2.2.0)",
      );
      expect(h.out.join("")).toContain("Reinstalled champ 2.2.0 (v2.2.0).");
      expect(h.calls.some((c) => c.args.includes("add"))).toBe(true);
    } finally {
      h.cleanup();
    }
  });

  it("updates in-place into the running pnpm-global prefix instead of falling back to ~/.local", async () => {
    const h = makeHarness({ publicKeyPem });
    const release = signedReleaseFetch("2.2.0", key);
    const activePrefix = path.join(h.root, "custom-prefix");
    const activePkgRoot = path.join(
      activePrefix,
      "pnpm-global",
      "5",
      ".pnpm",
      "champ@file+champ-2.0.2.tgz_abc",
      "node_modules",
      "champ",
    );
    fs.mkdirSync(activePkgRoot, { recursive: true });
    fs.writeFileSync(
      path.join(activePkgRoot, "package.json"),
      JSON.stringify({
        name: "champ",
        version: "2.0.2",
        repository: { type: "git", url: "https://github.com/hellodk/champ" },
      }),
    );

    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        {
          ...h.deps,
          packageRoot: activePkgRoot,
          fetchFn: release.fetchFn,
        },
      );
      expect(code, h.err.join("")).toBe(0);
      const add = h.calls.find(
        (c) =>
          c.file === "pnpm" && c.args.includes("add") && c.args.includes("-g"),
      );
      expect(add?.args).toContain(path.join(activePrefix, "pnpm-global"));
      expect(add?.args).toContain(path.join(activePrefix, "bin"));
    } finally {
      h.cleanup();
    }
  });

  it("warns when another champ binary earlier on PATH shadows the updated install", async () => {
    const h = makeHarness({ publicKeyPem });
    const release = signedReleaseFetch("2.2.0", key);
    const shadowingDir = path.join(h.root, "other-bin");
    const shadowingBin = path.join(shadowingDir, "champ");
    fs.mkdirSync(shadowingDir, { recursive: true });
    fs.writeFileSync(shadowingBin, "#!/bin/sh\n");

    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        {
          ...h.deps,
          env: {
            ...h.deps.env,
            PATH: `${shadowingDir}${path.delimiter}${path.join(h.prefix, "bin")}`,
          },
          fetchFn: release.fetchFn,
        },
      );
      expect(code, h.err.join("")).toBe(0);
      expect(h.err.join("")).toContain("appears earlier on PATH");
      expect(h.err.join("")).toContain(shadowingBin);
      expect(h.err.join("")).toContain(
        "remove the previous installation item(s) manually",
      );
      expect(h.err.join("")).toContain(
        process.platform === "win32" ? "$env:Path" : "export PATH=",
      );
    } finally {
      h.cleanup();
    }
  });

  it("cleans verified previous installation binaries and stale npm/pnpm module directories", async () => {
    const h = makeHarness({ publicKeyPem });
    const release = signedReleaseFetch("2.2.0", key);
    const oldPrefix = path.join(h.root, "pi-node", "node-v22");
    const oldBinDir = path.join(oldPrefix, "bin");
    const oldBin = path.join(oldBinDir, "champ");
    const oldNpmMod = path.join(oldPrefix, "lib", "node_modules", "champ");
    const samePrefixOldNpmMod = path.join(
      h.prefix,
      "lib",
      "node_modules",
      "champ",
    );
    const foreignMod = path.join(oldPrefix, "lib", "node_modules", "other-pkg");

    fs.mkdirSync(oldBinDir, { recursive: true });
    fs.writeFileSync(
      oldBin,
      `#!/bin/sh\nexec ${path.join(h.prefix, "bin", "champ")} "$@"\n`,
    );
    fs.mkdirSync(oldNpmMod, { recursive: true });
    fs.writeFileSync(
      path.join(oldNpmMod, "package.json"),
      JSON.stringify({ name: "champ", version: "2.8.5" }),
    );
    fs.mkdirSync(samePrefixOldNpmMod, { recursive: true });
    fs.writeFileSync(
      path.join(samePrefixOldNpmMod, "package.json"),
      JSON.stringify({ name: "champ", version: "2.0.0" }),
    );
    fs.mkdirSync(foreignMod, { recursive: true });
    fs.writeFileSync(
      path.join(foreignMod, "package.json"),
      JSON.stringify({ name: "other-pkg", version: "1.0.0" }),
    );

    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        {
          ...h.deps,
          env: {
            ...h.deps.env,
            PATH: `${oldBinDir}${path.delimiter}${path.join(h.prefix, "bin")}`,
          },
          fetchFn: release.fetchFn,
        },
      );
      expect(code, h.err.join("")).toBe(0);
      expect(fs.existsSync(oldBin)).toBe(false);
      expect(fs.existsSync(oldNpmMod)).toBe(false);
      expect(fs.existsSync(samePrefixOldNpmMod)).toBe(false);
      expect(fs.existsSync(foreignMod)).toBe(true);
      expect(h.err.join("")).toContain("removed previous installation item(s)");
      expect(h.err.join("")).not.toContain("appears earlier on PATH");
    } finally {
      h.cleanup();
    }
  });

  it("prints exact cleanup commands when automatic removal fails", async () => {
    const h = makeHarness({ publicKeyPem });
    const release = signedReleaseFetch("2.2.0", key);
    const oldPrefix = path.join(h.root, "locked-node");
    const oldBinDir = path.join(oldPrefix, "bin");
    const oldBin = path.join(oldBinDir, "champ");
    const oldNpmMod = path.join(oldPrefix, "lib", "node_modules", "champ");

    fs.mkdirSync(oldBinDir, { recursive: true });
    fs.writeFileSync(oldBin, "#!/bin/sh\necho champ\n");
    fs.mkdirSync(oldNpmMod, { recursive: true });
    fs.writeFileSync(
      path.join(oldNpmMod, "package.json"),
      JSON.stringify({ name: "champ", version: "2.8.5" }),
    );

    try {
      const code = await runUpdateCommand(
        { check: false, force: false },
        {
          ...h.deps,
          env: {
            ...h.deps.env,
            PATH: `${oldBinDir}${path.delimiter}${path.join(h.prefix, "bin")}`,
          },
          rmSync: (target, opts) => {
            if (target.startsWith(oldPrefix)) {
              throw new Error("EACCES: permission denied");
            }
            fs.rmSync(target, opts);
          },
          fetchFn: release.fetchFn,
        },
      );
      expect(code, h.err.join("")).toBe(0);
      expect(fs.existsSync(oldBin)).toBe(true);
      expect(fs.existsSync(oldNpmMod)).toBe(true);
      expect(h.err.join("")).toContain("appears earlier on PATH");
      expect(h.err.join("")).toContain(oldBin);
      expect(h.err.join("")).toContain(oldNpmMod);
      expect(h.err.join("")).toContain(
        process.platform === "win32" ? "Remove-Item" : "rm -rf",
      );
    } finally {
      h.cleanup();
    }
  });
});
