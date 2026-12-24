import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

/**
 * The chat UI's mode picker (agent / ask / manual / plan / composer) must
 * use standard VS Code codicon glyphs, not emoji. Mode icons live in
 * composer-mode-model-pickers.ts after W-WV W.1 extraction from main.js.
 */
const ROOT = path.resolve(__dirname, "../../..");
const PICKERS_SRC = readFileSync(
  path.join(ROOT, "webview-ui/src/composer-mode-model-pickers.ts"),
  "utf8",
);

const MODE_SECTION = PICKERS_SRC.slice(
  PICKERS_SRC.indexOf("const MODE_ICONS"),
  PICKERS_SRC.indexOf("const MODE_DESCS"),
);

describe("mode picker icons use standard codicons", () => {
  it("maps every mode to a codicon name (no emoji)", () => {
    const names = ["agent", "ask", "manual", "plan", "composer"];
    for (const mode of names) {
      expect(MODE_SECTION, `mode '${mode}' must have a codicon entry`).toMatch(
        new RegExp(`${mode}:\\s*"[a-z-]+"`),
      );
    }
  });

  it("does not use emoji glyphs in the mode icon map", () => {
    expect(MODE_SECTION).not.toMatch(/[\u{1F300}-\u{1FAFF}]/u);
  });

  it("renders mode icons through the codicon() helper", () => {
    expect(PICKERS_SRC).toMatch(
      /codicon\(MODE_ICONS\[m\] \|\| "circuit-board"\)/,
    );
  });
});
