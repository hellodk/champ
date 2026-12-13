import * as fs from "fs";
import * as path from "path";
import { describe, expect, it } from "vitest";
import { readPackageVersion } from "@/package-version";
import { formatVersionLabel } from "@/tui/chrome";

describe("package-version", () => {
  it("reads version from the repo package.json next to src/", () => {
    const repoRoot = path.resolve(__dirname, "../..");
    const expected = JSON.parse(
      fs.readFileSync(path.join(repoRoot, "package.json"), "utf8"),
    ).version as string;
    expect(readPackageVersion(path.join(repoRoot, "src"))).toBe(expected);
    expect(readPackageVersion(path.join(repoRoot, "dist"))).toBe(expected);
  });

  it("formats version labels for display", () => {
    expect(formatVersionLabel("2.12.0")).toBe("v2.12.0");
    expect(formatVersionLabel("v2.12.0")).toBe("v2.12.0");
    expect(formatVersionLabel("unknown")).toBe("");
  });
});
