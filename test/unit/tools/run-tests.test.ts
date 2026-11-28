import * as fs from "fs/promises";
import * as os from "os";
import * as path from "path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { detectRunner, runTestsTool } from "@/tools/run-tests";
import type { ToolExecutionContext } from "@/tools/types";

function makeContext(workspaceRoot: string): ToolExecutionContext {
  return {
    workspaceRoot,
    abortSignal: new AbortController().signal,
    reportProgress: () => {},
    requestApproval: async () => true,
  };
}

describe("run_tests runner detection (#215)", () => {
  let ws: string;

  beforeEach(async () => {
    ws = await fs.mkdtemp(path.join(os.tmpdir(), "champ-run-tests-"));
  });

  afterEach(async () => {
    await fs.rm(ws, { recursive: true, force: true });
  });

  it("returns null instead of falling back to npm test in an empty workspace", () => {
    expect(detectRunner(ws)).toBeNull();
  });

  it("does not run npm when a standalone Rust file has no Cargo.toml", async () => {
    await fs.writeFile(
      path.join(ws, "hello_world.rs"),
      'fn main() { println!("Hello, world!"); }\n',
      "utf8",
    );

    expect(detectRunner(ws)).toBeNull();

    const result = await runTestsTool.execute({}, makeContext(ws));
    expect(result.success).toBe(false);
    expect(result.output).toContain("standalone Rust");
    expect(result.output).toContain("Do not run npm");
    expect(result.metadata?.testsSummary).toBeUndefined();
  });

  it("ignores default unconfigured npm test stubs in package.json", async () => {
    await fs.writeFile(
      path.join(ws, "package.json"),
      JSON.stringify({
        name: "scratch",
        scripts: { test: 'echo "Error: no test specified" && exit 1' },
      }),
      "utf8",
    );

    expect(detectRunner(ws)).toBeNull();
  });

  it("detects cargo, go, pytest, vitest, and configured npm scripts", async () => {
    await fs.writeFile(path.join(ws, "Cargo.toml"), "[package]\n", "utf8");
    expect(detectRunner(ws)).toEqual({ cmd: "cargo", args: ["test"] });

    await fs.rm(path.join(ws, "Cargo.toml"));
    await fs.writeFile(path.join(ws, "go.mod"), "module example\n", "utf8");
    expect(detectRunner(ws)).toEqual({ cmd: "go", args: ["test", "./..."] });

    await fs.rm(path.join(ws, "go.mod"));
    await fs.writeFile(path.join(ws, "pyproject.toml"), "[project]\n", "utf8");
    expect(detectRunner(ws)).toEqual({
      cmd: "python",
      args: ["-m", "pytest", "-v", "--tb=short"],
    });

    await fs.rm(path.join(ws, "pyproject.toml"));
    await fs.writeFile(
      path.join(ws, "package.json"),
      JSON.stringify({ devDependencies: { vitest: "^3.0.0" } }),
      "utf8",
    );
    expect(detectRunner(ws)).toEqual({
      cmd: "npx",
      args: ["vitest", "run", "--reporter=verbose"],
    });
  });
});
