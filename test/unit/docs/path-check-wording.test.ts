/**
 * TDD for P1-10: documentation must not claim the filesystem path check uses
 * an AST parser. The implementation is symlink-aware containment via
 * realpath, so the defect row must say that accurately.
 */
import { describe, it, expect } from "vitest";
import * as fs from "fs";
import * as path from "path";

const DOCS_ROOT = path.resolve(__dirname, "../../../docs");

describe("P1-10 filesystem path check documentation", () => {
  it("does not claim AST parsing for filesystem path checks", () => {
    const files = fs
      .readdirSync(DOCS_ROOT)
      .filter((name) => name.endsWith(".md"));
    for (const name of files) {
      const text = fs.readFileSync(path.join(DOCS_ROOT, name), "utf-8");
      expect(text, `${name} claims AST parsing for a path check`).not.toMatch(
        /path check[^\n]*\bAST\b/i,
      );
      expect(
        text,
        `${name} claims a parser backs a filesystem path check`,
      ).not.toMatch(/filesystem path[^\n]*parser/i);
    }
  });

  it("describes the actual symlink-aware containment mechanism", () => {
    const text = fs.readFileSync(
      path.join(DOCS_ROOT, "implementation-plan-2026-11-30.md"),
      "utf-8",
    );
    expect(text).toContain("symlink-aware");
    expect(text).toContain("realpath");
    expect(text).not.toContain("regex/brace matching");
  });
});
