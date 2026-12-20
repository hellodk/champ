import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");

describe("repository-local helper script ignore rule (#361)", () => {
  it("ignores root champ-*.sh files without ignoring arbitrary shell scripts", () => {
    const rules = readFileSync(path.join(ROOT, ".gitignore"), "utf8").split(
      /\r?\n/,
    );
    expect(rules).toContain("/champ-*.sh");
    expect(rules).not.toContain("*.sh");
    expect(rules).toContain(".worktrees/");
    expect(rules).toContain("node_modules/");
    expect(rules).toContain("deprecated/external-implementation/");
    expect(rules).toContain("deprecated/external_implementation/");
    expect(rules).toContain("/champ/");
  });
});
