import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");

describe("IMPLEMENTATION_PLAN TS sunset roadmap (§4)", () => {
  const plan = readFileSync(
    path.join(ROOT, "docs/IMPLEMENTATION_PLAN.md"),
    "utf8",
  );
  const sunset = readFileSync(
    path.join(ROOT, "docs/plans/TS_SUNSET_UX_README_PLAN.md"),
    "utf8",
  );

  it("links GitHub epics #525–#528 and merged PR #524", () => {
    for (const needle of [
      "issues/525",
      "issues/526",
      "issues/527",
      "issues/528",
      "ts-cli-sunset-v3",
      "rust-zero-delegate",
      "readme-ga-positioning",
      "#524",
      "create-ts-sunset-roadmap-github-issues.sh",
    ]) {
      expect(plan).toContain(needle);
    }
    expect(plan).not.toContain("**In review**");
  });

  it("sunset plan §13 maps epics instead of placeholders to create", () => {
    expect(sunset).toContain("## 13. GitHub epics (issue ↔ roadmap ID)");
    expect(sunset).toContain("issues/525");
    expect(sunset).not.toMatch(/## 13\. GitHub issues to create/);
  });
});
