import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const root = resolve(process.cwd());

describe("Rust CLI Phase 1 parity (docs)", () => {
  it("documents native index clear and codebase_search", () => {
    const usage = readFileSync(resolve(root, "docs/RUST_CLI_USAGE.md"), "utf8");
    expect(usage).toMatch(/index --clear/);
    expect(usage).toMatch(/codebase_search/);
  });

  it("deprecation plan marks Phase 1 review and search items", () => {
    const plan = readFileSync(
      resolve(root, "docs/DEPRECATE_TS_CLI.md"),
      "utf8",
    );
    expect(plan).toMatch(/codebase_search/);
    expect(plan).toMatch(/review queue/);
    expect(plan).toMatch(/team run.*deferred/i);
  });
});
