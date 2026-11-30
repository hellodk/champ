import * as path from "node:path";
import { describe, expect, it } from "vitest";
import { scoreWorkspace } from "../../../eval/score-workspace";

describe("scoreWorkspace", () => {
  it("passes the smoke greeting fixture", () => {
    const root = path.join(process.cwd(), "eval/fixtures/smoke/project");
    const result = scoreWorkspace(root, {
      files: { "src/greet.js": "export function greet" },
      testCommand: ["node", "test.js"],
    });
    expect(result.ok, result.errors.join("; ")).toBe(true);
  });

  it("fails when expected content is missing", () => {
    const root = path.join(process.cwd(), "eval/fixtures/smoke/project");
    const result = scoreWorkspace(root, {
      files: { "src/greet.js": "export function missing" },
    });
    expect(result.ok).toBe(false);
  });
});
