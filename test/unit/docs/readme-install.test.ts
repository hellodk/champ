import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");

describe("clone-based CLI install documentation (#360)", () => {
  const readme = readFileSync(path.join(ROOT, "README.md"), "utf8");
  it("documents clone installation and an explicit fast-forward update", () => {
    expect(readme).toContain("./scripts/install-from-git.sh");
    expect(readme).toContain("CHAMP_RUST_ONLY=1");
    expect(readme).toContain("git pull --ff-only");
    expect(readme).toContain("CHAMP_PREFIX");
    expect(readme).toContain("docs/INSTALL.md");
  });
  it("documents pnpm as the only package manager for development installs", () => {
    expect(readme).toContain("pnpm");
    // "pnpm install" must not match: require npm to stand alone.
    expect(readme).not.toMatch(/(?<![p])npm\s+(?:install|run|pack)/i);
  });
});
