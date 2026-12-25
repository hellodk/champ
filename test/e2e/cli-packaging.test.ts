/**
 * Packaging tests — npm metadata tarball (v3 #525) and local dist/cli.js dev bundle (#139).
 */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { execFile, execFileSync } from "node:child_process";
import { promisify } from "node:util";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { buildCli } from "../helpers/cli-harness";

const execFileAsync = promisify(execFile);

const ROOT = path.resolve(__dirname, "../..");
const TIMEOUT = 180_000;

const EXPECTED_NPM_FILES = ["LICENSE", "README.md", "package.json"];

const FORBIDDEN_PREFIXES = [
  "src/",
  "test/",
  "docs/",
  "webview-ui/",
  ".champ/",
  ".github/",
  ".husky/",
  ".vscode/",
  "dist/extension.js",
  "dist/scripts/",
  "dist/cli.js",
];

let tmp = "";
let tarball = "";
let packedFiles: string[] = [];
let localCli = "";

function manifestVersion(): string {
  const manifest = JSON.parse(
    fs.readFileSync(path.join(ROOT, "package.json"), "utf8"),
  ) as { version?: string };
  return manifest.version ?? "unknown";
}

beforeAll(async () => {
  await buildCli();
  localCli = path.join(ROOT, "dist", "cli.js");

  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "champ-pack-"));
  const packDir = path.join(tmp, "packed");
  fs.mkdirSync(packDir, { recursive: true });

  const { stdout: raw } = await execFileAsync(
    "npm",
    ["pack", "--ignore-scripts", "--json", "--pack-destination", packDir],
    { cwd: ROOT, encoding: "utf8", shell: process.platform === "win32" },
  );
  const jsonStart = raw.indexOf("[");
  const report = JSON.parse(
    jsonStart >= 0 ? raw.slice(jsonStart) : raw,
  ) as Array<{
    filename: string;
    files: Array<{ path: string }>;
  }>;
  tarball = path.join(packDir, report[0].filename);
  packedFiles = report[0].files.map((f) => f.path).sort();
}, TIMEOUT);

afterAll(() => {
  if (tmp) fs.rmSync(tmp, { recursive: true, force: true });
});

describe("champ npm packaging (v3 #525)", () => {
  it("ships metadata-only npm payload (no champ-ts global CLI)", () => {
    expect(packedFiles).toEqual(EXPECTED_NPM_FILES);
  });

  it("leaves repo internals and user state out of the tarball", () => {
    const leaked = packedFiles.filter((file) =>
      FORBIDDEN_PREFIXES.some((prefix) => file.startsWith(prefix)),
    );
    expect(leaked).toEqual([]);
  });

  it("local dist/cli.js dev bundle runs with no VS Code and no node_modules", () => {
    expect(fs.existsSync(localCli)).toBe(true);
    if (process.platform !== "win32") {
      expect(fs.statSync(localCli).mode & 0o111).not.toBe(0);
    }

    const version = execFileSync(process.execPath, [localCli, "--version"], {
      cwd: tmp,
      encoding: "utf8",
    });
    expect(version.trim()).toBe(`champ ${manifestVersion()}`);

    const sessions = execFileSync(process.execPath, [localCli, "--sessions"], {
      cwd: tmp,
      encoding: "utf8",
      env: { ...process.env, CHAMP_CONFIG: path.join(tmp, "absent.yaml") },
    });
    expect(sessions).toContain("no sessions in");

    const skills = execFileSync(
      process.execPath,
      [localCli, "--list-skills", "--cwd", tmp],
      {
        cwd: tmp,
        encoding: "utf8",
        env: { ...process.env, CHAMP_CONFIG: path.join(tmp, "absent.yaml") },
      },
    );
    expect(skills).toContain("explain");
    expect(skills).toContain("review");
    expect(skills).toContain("commit");

    const noDiskSkills = execFileSync(
      process.execPath,
      [localCli, "--list-skills", "--no-skills", "--cwd", tmp],
      {
        cwd: tmp,
        encoding: "utf8",
        env: { ...process.env, CHAMP_CONFIG: path.join(tmp, "absent.yaml") },
      },
    );
    for (const name of [
      "explain",
      "test",
      "refactor",
      "review",
      "commit",
      "doc",
      "fix",
      "optimize",
    ]) {
      expect(noDiskSkills).toContain(name);
    }

    const emptyHome = path.join(tmp, "empty-home");
    fs.mkdirSync(emptyHome, { recursive: true });
    const providerList = execFileSync(
      process.execPath,
      [localCli, "provider", "list", "--cwd", tmp],
      {
        cwd: tmp,
        encoding: "utf8",
        env: {
          ...process.env,
          HOME: emptyHome,
          CHAMP_CONFIG: path.join(tmp, "absent.yaml"),
        },
      },
    );
    expect(providerList).toContain("No endpoints configured");

    const setupHelp = execFileSync(
      process.execPath,
      [localCli, "setup", "--help"],
      {
        cwd: tmp,
        encoding: "utf8",
        env: { ...process.env, HOME: emptyHome },
      },
    );
    expect(setupHelp).toContain("champ setup");
    expect(setupHelp).toContain("champ provider");
    expect(setupHelp).toContain("--permission-profile");
  });

  it("global npm install does not register champ-ts (#525)", async () => {
    const prefix = path.join(tmp, "prefix");
    await execFileAsync(
      "npm",
      [
        "install",
        "--global",
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
        "--prefix",
        prefix,
        tarball,
      ],
      { cwd: tmp, encoding: "utf8", shell: process.platform === "win32" },
    );

    const bin =
      process.platform === "win32"
        ? path.join(prefix, "champ-ts.cmd")
        : path.join(prefix, "bin", "champ-ts");
    expect(fs.existsSync(bin)).toBe(false);
  }, 120_000);
});
