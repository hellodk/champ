import { describe, expect, it } from "vitest";
import { resolveLocalCiScope } from "../../../scripts/ci-local-scope.mjs";

describe("ci-local-scope", () => {
  it("full mode runs all gates", () => {
    const scope = resolveLocalCiScope({ files: ["README.md"], full: true });
    expect(scope.tsLight).toBe(true);
    expect(scope.rust).toBe(true);
    expect(scope.runE2e).toBe(true);
  });

  it("rust-only diff skips ts_light but runs rust and unit (CI parity)", () => {
    const scope = resolveLocalCiScope({
      files: ["cli-rs/src/main.rs"],
      full: false,
    });
    expect(scope.tsLight).toBe(false);
    expect(scope.rust).toBe(true);
    expect(scope.runUnit).toBe(true);
    expect(scope.runIntegration).toBe(false);
  });

  it("docs-only diff runs unit tests without lint matrix", () => {
    const scope = resolveLocalCiScope({
      files: ["docs/FOO.md"],
      full: false,
    });
    expect(scope.tsLight).toBe(false);
    expect(scope.tsDocs).toBe(true);
    expect(scope.runUnit).toBe(true);
    expect(scope.runIntegration).toBe(false);
  });

  it("src change enables full TS matrix", () => {
    const scope = resolveLocalCiScope({
      files: ["src/foo.ts"],
      full: false,
    });
    expect(scope.tsLight).toBe(true);
    expect(scope.tsMatrix).toBe(true);
    expect(scope.runE2e).toBe(true);
  });
});
