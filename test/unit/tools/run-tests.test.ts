import * as fs from "fs/promises";
import * as os from "os";
import * as path from "path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { detectRunner, runTestsTool } from "@/tools/run-tests";
import { ToolRegistry } from "@/tools/registry";
import { PolicyEngine } from "@/policy/engine";
import type {
  ExecutionBackend,
  ExecutionRequest,
} from "@/safety/execution-backend";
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

  it("requires approval and is denied under the read-only permission profile", async () => {
    expect(runTestsTool.requiresApproval).toBe(true);
    await fs.writeFile(path.join(ws, "Cargo.toml"), "[package]\n", "utf8");

    const registry = new ToolRegistry();
    registry.register(runTestsTool);

    const readOnlyResult = await registry.execute(
      "run_tests",
      {},
      { ...makeContext(ws), permissionProfile: "read-only" },
    );
    expect(readOnlyResult.success).toBe(false);
    expect(readOnlyResult.output).toContain("read-only profile denies");

    const requestApproval = vi.fn().mockResolvedValue(false);
    const supervisedResult = await registry.execute(
      "run_tests",
      {},
      {
        ...makeContext(ws),
        permissionProfile: "supervised",
        requestApproval,
      },
    );
    expect(requestApproval).toHaveBeenCalledTimes(1);
    expect(supervisedResult.success).toBe(false);
  });

  it("executes test commands through ExecutionBackend with argv, allowNetwork:false, and policy checks", async () => {
    await fs.writeFile(path.join(ws, "Cargo.toml"), "[package]\n", "utf8");

    const captured: ExecutionRequest[] = [];
    const fakeBackend: ExecutionBackend = {
      name: "fake-bwrap",
      isolation: {
        level: "os",
        mechanism: "bubblewrap --unshare-all",
        verified: true,
        resourceLimits: "enforced",
      },
      execute: async (req) => {
        captured.push(req);
        return {
          stdout: "test result: ok. 2 passed; 0 failed; 0 ignored",
          stderr: "",
          output: "test result: ok. 2 passed; 0 failed; 0 ignored",
          exitCode: 0,
          signal: null,
          timedOut: false,
          truncated: false,
          isolation: fakeBackend.isolation,
        };
      },
    };

    const result = await runTestsTool.execute(
      { pattern: "auth" },
      { ...makeContext(ws), executionBackend: fakeBackend },
    );

    expect(result.success).toBe(true);
    expect(captured).toHaveLength(1);
    expect(captured[0].argv).toEqual(["cargo", "test", "auth"]);
    expect(captured[0].command).toBeUndefined();
    expect(captured[0].allowNetwork).toBe(false);
    expect(captured[0].allowedPaths).toEqual([ws]);
    expect(result.metadata?.isolation).toEqual(fakeBackend.isolation);

    const denied = await runTestsTool.execute(
      {},
      {
        ...makeContext(ws),
        executionBackend: fakeBackend,
        policy: new PolicyEngine({
          managed: [
            {
              scope: "managed",
              kind: "shell",
              target: "cargo *",
              decision: "DENY",
              reason: "blocked cargo",
            },
          ],
        }),
      },
    );
    expect(denied.success).toBe(false);
    expect(denied.output).toContain("blocked cargo");
    expect(captured).toHaveLength(1);
  });
});
