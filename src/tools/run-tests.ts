/**
 * run_tests tool: runs the project's test suite and returns structured results.
 *
 * Auto-detects the test runner (vitest, jest, pytest, go test, cargo test)
 * from workspace files and executes it through ExecutionBackend so isolation,
 * env allowlisting, resource caps, and process-tree termination apply.
 */
import * as fs from "fs";
import * as path from "path";
import type { Tool, ToolResult, ToolExecutionContext } from "./types";
import {
  createExecutionBackend,
  executionBackendOptionsFromEnv,
  executionLimitsFromEnv,
  formatIsolationPreviewTag,
  type ExecutionBackend,
} from "../safety/execution-backend";
import { PolicyEngine } from "../policy/engine";
import { safeCwd } from "../utils/safe-cwd";

const MAX_OUTPUT_BYTES = 512 * 1024;
const ENV_ALLOWLIST = ["PATH", "HOME", "LANG", "LC_ALL", "TMPDIR"];

function getDefaultBackend(): ExecutionBackend {
  return createExecutionBackend(executionBackendOptionsFromEnv(process.env));
}

const NPM_UNCONFIGURED_TEST_SCRIPT = /no test specified/i;

export function detectRunner(
  workspaceRoot: string,
): { cmd: string; args: string[] } | null {
  const pkgPath = path.join(workspaceRoot, "package.json");

  if (fs.existsSync(pkgPath)) {
    let pkg: {
      scripts?: Record<string, string>;
      devDependencies?: Record<string, string>;
      dependencies?: Record<string, string>;
    } = {};
    try {
      pkg = JSON.parse(fs.readFileSync(pkgPath, "utf8")) as typeof pkg;
    } catch {
      // ignore parse errors
    }
    const deps = { ...pkg.dependencies, ...pkg.devDependencies };
    if (deps?.vitest) {
      return { cmd: "npx", args: ["vitest", "run", "--reporter=verbose"] };
    }
    if (deps?.jest) {
      return { cmd: "npx", args: ["jest", "--ci", "--verbose"] };
    }
    if (
      pkg.scripts?.test &&
      !NPM_UNCONFIGURED_TEST_SCRIPT.test(pkg.scripts.test)
    ) {
      return { cmd: "npm", args: ["test", "--", "--ci"] };
    }
  }

  if (
    fs.existsSync(path.join(workspaceRoot, "pytest.ini")) ||
    fs.existsSync(path.join(workspaceRoot, "pyproject.toml"))
  ) {
    return { cmd: "python", args: ["-m", "pytest", "-v", "--tb=short"] };
  }

  if (fs.existsSync(path.join(workspaceRoot, "go.mod"))) {
    return { cmd: "go", args: ["test", "./..."] };
  }

  if (fs.existsSync(path.join(workspaceRoot, "Cargo.toml"))) {
    return { cmd: "cargo", args: ["test"] };
  }

  return null;
}

function missingRunnerMessage(workspaceRoot: string): string {
  try {
    const entries = fs.readdirSync(workspaceRoot);
    if (entries.some((name) => name.endsWith(".rs"))) {
      return (
        "No test runner detected in workspace: found standalone Rust file(s) without Cargo.toml. " +
        "Do not run npm; compile and run directly with rustc or initialize a Cargo project."
      );
    }
  } catch {
    // Fall through to generic guidance when directory cannot be listed.
  }
  return (
    "No supported test runner detected in workspace " +
    "(expected package.json with a configured test script, pyproject.toml/pytest.ini, go.mod, or Cargo.toml). " +
    "Do not run npm install; verify directly with the language's compiler or interpreter if needed."
  );
}

interface ParsedCounts {
  passed: number;
  failed: number;
  skipped: number;
  total?: number;
  failedTests: string[];
}

function parseVitestOutput(output: string): ParsedCounts {
  const passMatch = output.match(/(\d+) passed/);
  const failMatch = output.match(/(\d+) failed/);
  const skipMatch = output.match(/(\d+) skipped/);
  const passed = passMatch ? parseInt(passMatch[1], 10) : 0;
  const failed = failMatch ? parseInt(failMatch[1], 10) : 0;
  const skipped = skipMatch ? parseInt(skipMatch[1], 10) : 0;
  const failedTests = [...output.matchAll(/× (.+)/g)].map((m) => m[1].trim());
  return { passed, failed, skipped, failedTests };
}

function parseJestOutput(output: string): ParsedCounts {
  const passMatch = output.match(/(\d+) passed/);
  const failMatch = output.match(/(\d+) failed/);
  const passed = passMatch ? parseInt(passMatch[1], 10) : 0;
  const failed = failMatch ? parseInt(failMatch[1], 10) : 0;
  const failedTests = [...output.matchAll(/✕ (.+)/g)].map((m) => m[1].trim());
  return { passed, failed, skipped: 0, failedTests };
}

function parsePytestOutput(output: string): ParsedCounts {
  // Match pytest summary line: "3 failed, 47 passed in 2.31s"
  // or "50 passed in 1.23s" or "3 failed in 0.5s"
  const summaryMatch = output.match(
    /(?:(\d+) failed(?:, )?)?(?:(\d+) passed)?(?:(?:, )?(\d+) skipped)? in [\d.]+s/,
  );
  const failed = summaryMatch?.[1] ? parseInt(summaryMatch[1], 10) : 0;
  const passed = summaryMatch?.[2] ? parseInt(summaryMatch[2], 10) : 0;
  const skipped = summaryMatch?.[3] ? parseInt(summaryMatch[3], 10) : 0;

  // Failed test names from lines like: "FAILED tests/test_auth.py::test_logout - AssertionError"
  const failedTests = [
    ...output.matchAll(/^FAILED (.+?)(?:\s+-\s+.*)?$/gm),
  ].map((m) => m[1].trim());
  return {
    passed,
    failed,
    skipped,
    total: passed + failed + skipped,
    failedTests,
  };
}

function parseGoTestOutput(output: string): ParsedCounts {
  const passed = (output.match(/^--- PASS:/gm) ?? []).length;
  const failed = (output.match(/^--- FAIL:/gm) ?? []).length;
  const failedTests = [...output.matchAll(/^--- FAIL: (\S+)/gm)].map(
    (m) => m[1],
  );
  return { passed, failed, skipped: 0, total: passed + failed, failedTests };
}

function parseCargoTestOutput(output: string): ParsedCounts {
  const summaryMatch = output.match(
    /test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed/,
  );
  const passed = summaryMatch?.[1] ? parseInt(summaryMatch[1], 10) : 0;
  const failed = summaryMatch?.[2] ? parseInt(summaryMatch[2], 10) : 0;
  const failedTests = [...output.matchAll(/^test (.+) \.\.\. FAILED/gm)].map(
    (m) => m[1],
  );
  return { passed, failed, skipped: 0, total: passed + failed, failedTests };
}

function parseGenericOutput(output: string): ParsedCounts {
  const passed = (output.match(/\bPASS\b|\bok\b/g) ?? []).length;
  const failed = (output.match(/\bFAIL\b|\bFAILED\b/g) ?? []).length;
  return {
    passed,
    failed,
    skipped: 0,
    total: passed + failed,
    failedTests: [],
  };
}

export const runTestsTool: Tool = {
  name: "run_tests",
  description:
    "Run the project's test suite and return structured results. Automatically detects test runner (vitest, jest, pytest, go test, cargo test). Returns pass/fail counts, failed test names, and a summary. Use this after making changes to verify correctness.",
  parameters: {
    type: "object",
    properties: {
      pattern: {
        type: "string",
        description:
          "Optional: filter tests by pattern/file path (e.g. 'src/auth', 'TestLogin')",
      },
      timeout_seconds: {
        type: "number",
        description: "Timeout in seconds (default: 60)",
      },
    },
    required: [],
  },
  requiresApproval: true,

  getPreview(args: Record<string, unknown>, context?: ToolExecutionContext) {
    const pattern = args.pattern as string | undefined;
    let tag = "UNSANDBOXED — runs with full user OS permissions";
    let isIsolated = false;
    let networkRestricted = false;
    try {
      const backend = context?.executionBackend ?? getDefaultBackend();
      tag = formatIsolationPreviewTag(backend.isolation);
      isIsolated =
        backend.isolation.level === "os" && backend.isolation.verified;
      networkRestricted = backend.isolation.networkRestricted ?? isIsolated;
    } catch {
      // Conservative label if strict OS isolation fails backend creation.
    }
    const detected = context?.workspaceRoot
      ? detectRunner(context.workspaceRoot)
      : null;
    const content = detected
      ? `${detected.cmd} ${[...detected.args, ...(pattern ? [pattern] : [])].join(" ")}`
      : pattern
        ? `Run tests matching "${pattern}"`
        : "Run test suite";
    return {
      type: "command" as const,
      content,
      label: `Run tests (${tag})`,
      category: "test_execution" as const,
      ...(context?.workspaceRoot ? { cwd: context.workspaceRoot } : {}),
      isolation: tag,
      networkRestricted,
      warning: isIsolated
        ? "Running tests executes project-defined scripts and code in the workspace (network restricted)."
        : "Running tests executes project-defined scripts and code in the workspace; network access is not restricted without an OS sandbox.",
    };
  },

  async execute(
    args: Record<string, unknown>,
    context: ToolExecutionContext,
  ): Promise<ToolResult> {
    const pattern = args.pattern as string | undefined;
    const timeoutMs =
      ((args.timeout_seconds as number | undefined) ?? 60) * 1000;

    const detected = detectRunner(context.workspaceRoot);
    if (!detected) {
      return {
        success: false,
        output: missingRunnerMessage(context.workspaceRoot),
      };
    }
    const { cmd, args: cmdArgs } = detected;
    const fullArgs = pattern ? [...cmdArgs, pattern] : [...cmdArgs];
    const shellCommand = [cmd, ...fullArgs].join(" ");

    const policy =
      context.policy ??
      (context.sessionPolicy
        ? new PolicyEngine({ session: context.sessionPolicy })
        : undefined);
    if (policy) {
      const evaluation = policy.evaluate(
        { kind: "shell", id: shellCommand, args },
        { headless: context.headless === true },
      );
      if (evaluation.decision === "DENY") {
        return {
          success: false,
          output: `Test command denied by policy (${evaluation.source}): ${evaluation.reason}`,
        };
      }
    }

    const runner = cmd === "npx" ? fullArgs[0] : cmd;
    const cwd = fs.existsSync(context.workspaceRoot)
      ? context.workspaceRoot
      : safeCwd();

    context.reportProgress(`Running ${runner} tests…\n`);

    const start = Date.now();
    const result = await (
      context.executionBackend ?? getDefaultBackend()
    ).execute({
      argv: [cmd, ...fullArgs],
      cwd,
      allowedPaths: [cwd],
      allowNetwork: false,
      envAllowlist: ENV_ALLOWLIST,
      env: { TERM: "dumb" },
      limits: executionLimitsFromEnv(timeoutMs, MAX_OUTPUT_BYTES),
      abortSignal: context.abortSignal,
      onOutput: (stream, text) => {
        if (stream === "stdout") context.reportProgress?.(text);
      },
    });

    const networkRestricted = result.isolation?.networkRestricted === true;
    context.auditLog?.record(
      "terminal_run",
      `tool=run_tests isolation=${result.isolation?.level ?? "unknown"} networkRestricted=${networkRestricted} exitCode=${result.exitCode ?? "null"}`,
    );

    if (result.timedOut) {
      return {
        success: false,
        output: `Error: Test run timed out after ${timeoutMs / 1000}s`,
        metadata: {
          exitCode: -1,
          isolation: result.isolation,
        },
      };
    }

    if (
      result.exitCode === -1 &&
      !result.stdout.trim() &&
      result.stderr.trim()
    ) {
      return {
        success: false,
        output: `Test execution failed: ${result.stderr.trim()}`,
        metadata: {
          exitCode: -1,
          stderr: result.stderr.trim(),
          isolation: result.isolation,
        },
      };
    }

    const stdout = result.stdout;
    const stderr = result.stderr;
    const exitCode = result.exitCode ?? 1;

    const duration = `${((Date.now() - start) / 1000).toFixed(1)}s`;
    const combined = `${stdout}\n${stderr}`.trim();

    let parsed: ParsedCounts;
    if (runner === "pytest" || runner === "python") {
      parsed = parsePytestOutput(combined);
    } else if (runner === "go") {
      parsed = parseGoTestOutput(combined);
    } else if (runner === "cargo") {
      parsed = parseCargoTestOutput(combined);
    } else if (runner === "vitest") {
      parsed = parseVitestOutput(combined);
    } else if (runner === "jest") {
      parsed = parseJestOutput(combined);
    } else {
      parsed = parseGenericOutput(combined);
    }

    const status = exitCode === 0 ? "PASSED" : "FAILED";
    const lines = [
      `${status} — ${runner} (${duration})`,
      `Tests: ${parsed.passed} passed, ${parsed.failed} failed, ${parsed.skipped} skipped`,
    ];

    if (parsed.failedTests.length > 0) {
      lines.push("", "Failed tests:");
      parsed.failedTests.slice(0, 20).forEach((t) => lines.push(`  x ${t}`));
    }

    // Include last 50 lines of raw output for debugging context
    const rawLines = combined.split("\n");
    const tail = rawLines.slice(-50).join("\n");
    if (tail.trim()) {
      lines.push("", "--- Output (last 50 lines) ---", tail);
    }

    return {
      success: exitCode === 0,
      output: lines.join("\n"),
      metadata: {
        exitCode,
        ...(stderr.trim() ? { stderr: stderr.trim() } : {}),
        isolation: result.isolation,
        testsSummary: {
          passed: parsed.passed,
          failed: parsed.failed,
          skipped: parsed.skipped,
        },
      },
    };
  },
};
