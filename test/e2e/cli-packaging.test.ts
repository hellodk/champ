/**
 * End-to-end packaging tests for the headless CLI — issue #139.
 *
 * The deliverable is the standalone CLI tarball, so these tests measure
 * the tarball itself: exactly what `npm pack` puts in it, that the extracted
 * bundle runs with no VS Code and no `node_modules` around it, and that a real
 * `npm install -g` of it yields a working `champ` command.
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

/** The published payload: the standalone bundle, manifest, licence and readme. */
const EXPECTED_FILES = ["LICENSE", "README.md", "dist/cli.js", "package.json"];

/** Never allowed inside the tarball: repo internals and user/team state. */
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
];

let tmp = "";
let tarball = "";
let packedFiles: string[] = [];
let extracted = "";

function manifestVersion(): string {
  const manifest = JSON.parse(
    fs.readFileSync(path.join(ROOT, "package.json"), "utf8"),
  ) as { version?: string };
  return manifest.version ?? "unknown";
}

beforeAll(async () => {
  await buildCli();

  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "champ-pack-"));
  const packDir = path.join(tmp, "packed");
  fs.mkdirSync(packDir, { recursive: true });

  const { stdout: raw } = await execFileAsync(
    "npm",
    ["pack", "--ignore-scripts", "--json", "--pack-destination", packDir],
    { cwd: ROOT, encoding: "utf8", shell: process.platform === "win32" },
  );
  // Lifecycle hooks or env notices (e.g. HUSKY=0) can prepend lines before JSON.
  const jsonStart = raw.indexOf("[");
  const report = JSON.parse(jsonStart >= 0 ? raw.slice(jsonStart) : raw) as Array<{
    filename: string;
    files: Array<{ path: string }>;
  }>;
  tarball = path.join(packDir, report[0].filename);
  packedFiles = report[0].files.map((f) => f.path).sort();

  extracted = path.join(tmp, "extracted");
  fs.mkdirSync(extracted, { recursive: true });
  await execFileAsync("tar", ["-xzf", tarball, "-C", extracted]);
}, TIMEOUT);

afterAll(() => {
  if (tmp) fs.rmSync(tmp, { recursive: true, force: true });
});

describe("champ CLI packaging (#139)", () => {
  it("ships exactly the CLI payload", () => {
    expect(packedFiles).toEqual(EXPECTED_FILES);
  });

  it("leaves repo internals and user state out of the tarball", () => {
    const leaked = packedFiles.filter((file) =>
      FORBIDDEN_PREFIXES.some((prefix) => file.startsWith(prefix)),
    );
    expect(leaked).toEqual([]);
  });

  it("extracts to a bundle that runs with no VS Code and no node_modules", () => {
    const pkgDir = path.join(extracted, "package");
    const cli = path.join(pkgDir, "dist", "cli.js");

    expect(fs.existsSync(cli)).toBe(true);
    expect(fs.existsSync(path.join(pkgDir, "node_modules"))).toBe(false);
    // The executable bit has to survive packing and extraction, or `bin`
    // installs produce a command that cannot be run (POSIX mode bits).
    if (process.platform !== "win32") {
      expect(fs.statSync(cli).mode & 0o111).not.toBe(0);
    }

    const version = execFileSync(process.execPath, [cli, "--version"], {
      cwd: tmp,
      encoding: "utf8",
    });
    expect(version.trim()).toBe(`champ ${manifestVersion()}`);

    // Read-only workspace query with no config anywhere: the installed layout
    // finds its own manifest and needs no repository around it.
    const sessions = execFileSync(process.execPath, [cli, "--sessions"], {
      cwd: tmp,
      encoding: "utf8",
      env: { ...process.env, CHAMP_CONFIG: path.join(tmp, "absent.yaml") },
    });
    expect(sessions).toContain("no sessions in");

    const skills = execFileSync(
      process.execPath,
      [cli, "--list-skills", "--cwd", tmp],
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
      [cli, "--list-skills", "--no-skills", "--cwd", tmp],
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
      [cli, "provider", "list", "--cwd", tmp],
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

    const setupHelp = execFileSync(process.execPath, [cli, "setup", "--help"], {
      cwd: tmp,
      encoding: "utf8",
      env: { ...process.env, HOME: emptyHome },
    });
    expect(setupHelp).toContain("champ setup");
    expect(setupHelp).toContain("champ provider");
    expect(setupHelp).toContain("--permission-profile");
  });

  it("installs globally and exposes a working champ-ts bin", async () => {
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
    expect(fs.existsSync(bin)).toBe(true);

    const { stdout: version } = await execFileAsync(bin, ["--version"], {
      cwd: tmp,
      encoding: "utf8",
      shell: process.platform === "win32",
      env: { ...process.env, CHAMP_CONFIG: path.join(tmp, "absent.yaml") },
    });
    expect(version.trim()).toBe(`champ ${manifestVersion()}`);
  }, 120_000);
});
