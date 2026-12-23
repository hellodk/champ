import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");

describe("consolidated README user guide & docs consistency (#441)", () => {
  const readme = readFileSync(path.join(ROOT, "README.md"), "utf8");
  const userGuide = readFileSync(path.join(ROOT, "docs/USER_GUIDE.md"), "utf8");

  it("README includes positioning, comparison, and sunset sections (W-DOCS)", () => {
    for (const needle of [
      "## How Champ compares",
      "## Who should use Champ",
      "## Engineering roadmap",
      "Migration from champ-ts",
      "v3.0.0",
      "champ index --rebuild",
      "github.com/hellodk/champ/issues/525",
      "github.com/hellodk/champ/issues/528",
      "docs/IMPLEMENTATION_PLAN.md",
      "create-ts-sunset-roadmap-github-issues.sh",
    ]) {
      expect(readme).toContain(needle);
    }
    expect(readme).not.toMatch(/rebuild via champ-ts/i);
    expect(readme).not.toMatch(/\b(Claude Code|Cline|Aider|OpenCode)\b/);
  });

  it("README covers all required sections and native commands", () => {
    for (const needle of [
      "champ setup --yes --ollama",
      "champ provider onboard",
      "champ update",
      "champ --tui",
      "! ls -ltr",
      "run_terminal_cmd",
      ".champ/skills",
      "~/.champ/plugins",
      ".champ/mcp.json",
      "champ mcp status",
      "champ mcp list",
      "champ mcp tools",
      "champ mcp call",
      "champ mcp serve",
      "champ lsp status",
      "champ lsp list",
      "champ lsp diagnostics",
      "champ lsp doctor",
      "champ plugin list",
      "champ plugin inspect",
      "CHAMP_SERVER_TOKEN",
      "rust-analyzer",
      "pyright-langserver",
      "typescript-language-server",
      "gopls",
      ".champ/lsp.yaml",
      "--worktree",
      "champ index search",
      "OpenSSH",
      "8.4",
      "CHAMP_USE_TS_CLI=1",
      "champ-ts",
    ]) {
      expect(readme).toContain(needle);
    }
  });

  it("fixes inaccurate `champ tui` and unimplemented CLI/TUI claims", () => {
    for (const bad of [
      /`champ tui`/,
      /`champ mcp (add|remove|test)/,
      /champ mcp (add|remove|test)\b/,
      /champ lsp install\b/,
      /champ plugin (install|remove)\b/,
      /champ server[^\n]*--token\b/,
      /CHAMP_TUI_MOUSE/,
      /Cycle primary tabs/,
      /Mouse drag copies/,
    ]) {
      expect(readme).not.toMatch(bad);
      expect(userGuide).not.toMatch(bad);
    }
  });
});
