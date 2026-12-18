import { describe, expect, it } from "vitest";
import { readFileSync, statSync } from "node:fs";
import { resolve } from "node:path";

const script = resolve(process.cwd(), "scripts/install-from-git.sh");
const installer = resolve(process.cwd(), "scripts/install.sh");
const readme = resolve(process.cwd(), "README.md");

describe("scripts/install-from-git.sh", () => {
  it("is executable and builds then delegates to install.sh", () => {
    if (process.platform !== "win32") {
      const mode = statSync(script).mode & 0o111;
      expect(mode).not.toBe(0);
    }
    const contents = readFileSync(script, "utf8");
    expect(contents).toMatch(/git clone/);
    expect(contents).toMatch(/CHAMP_INSTALL_TARBALL/);
    expect(contents).toMatch(/scripts\/install\.sh/);
    expect(contents).toMatch(/esbuild\.mjs --production/);
    expect(contents).toMatch(/cli-rs/);
    expect(contents).toMatch(/CHAMP_INSTALL_RUST_BIN/);
    expect(contents).toMatch(/CHAMP_RUST_ONLY/);
    expect(contents).toMatch(/read_package_version/);
  });

  it("install.sh accepts a local tarball for git-based installs", () => {
    const contents = readFileSync(installer, "utf8");
    expect(contents).toMatch(/CHAMP_INSTALL_TARBALL/);
    expect(contents).toMatch(/ARTIFACT_PATH/);
    expect(contents).toMatch(/CHAMP_INSTALL_RUST_BIN/);
    expect(contents).toMatch(/champ-ts/);
  });

  it("README documents install-from-git for restricted networks", () => {
    const doc = readFileSync(readme, "utf8");
    expect(doc).toMatch(/install-from-git\.sh/);
    expect(doc).toMatch(/git clone https:\/\/github\.com\/hellodk\/champ\.git/);
    expect(doc.toLowerCase()).toMatch(/restricted network/);
  });
});
