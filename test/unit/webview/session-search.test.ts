import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");
const MAIN_JS = readFileSync(
  path.join(ROOT, "webview-ui/static/main.js"),
  "utf8",
);
const COMPONENTS_JS = readFileSync(
  path.join(ROOT, "webview-ui/dist/components.js"),
  "utf8",
);
const MAIN_CSS = readFileSync(
  path.join(ROOT, "webview-ui/static/main.css"),
  "utf8",
);

describe("webview session search (#192)", () => {
  it("delegates session tabs and overflow menu to ChampPanels.mountSessionTabBar", () => {
    expect(MAIN_JS).toContain("window.ChampPanels?.mountSessionTabBar");
    expect(MAIN_JS).not.toContain("function filterSessions");
    expect(MAIN_JS).not.toContain("function renderSessionList");
    expect(COMPONENTS_JS).toContain("mountSessionTabBar");
    expect(COMPONENTS_JS).toContain("session-search-input");
    expect(COMPONENTS_JS).toContain("Filter sessions");
  });

  it("uses shared session filter from src/session/search.ts in the Preact bundle", () => {
    expect(COMPONENTS_JS).toContain("updatedAt");
  });

  it("styles the search input with theme variables", () => {
    const section = MAIN_CSS.slice(
      MAIN_CSS.indexOf(".session-search-input"),
      MAIN_CSS.indexOf(".overflow-item {"),
    );
    expect(section).toContain("var(--vscode-input-background)");
  });
});
