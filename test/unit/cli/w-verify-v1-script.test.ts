import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");

describe("W-VERIFY V.1 live session helper", () => {
  it("ships scripts/w-verify-v1-live-session.sh and package script", () => {
    const script = readFileSync(
      path.join(ROOT, "scripts/w-verify-v1-live-session.sh"),
      "utf8",
    );
    expect(script).toContain(
      "all_worker_fixtures_survive_wverify_terminal_matrix",
    );
    expect(script).toContain("champ doctor");
    expect(script).toContain("champ --tui");

    const pkg = JSON.parse(
      readFileSync(path.join(ROOT, "package.json"), "utf8"),
    ) as { scripts?: Record<string, string> };
    expect(pkg.scripts?.["w-verify:v1-live"]).toContain(
      "w-verify-v1-live-session.sh",
    );
  });
});
