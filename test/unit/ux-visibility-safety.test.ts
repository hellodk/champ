import { describe, it, expect, vi } from "vitest";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import {
  probeExecutionStatus,
  createDefaultOperationalStatus,
  classifyProviderFailureState,
} from "@/observability/operational-status";
import { BudgetEnforcer } from "@/config/budget";
import { initialTuiState, tuiReducer } from "@/tui/state";
import { evaluateProfileGate } from "@/policy/profiles";
import { gitTool } from "@/tools/git-tool";
import { browserTool } from "@/tools/browser";
import { runTerminalTool } from "@/tools/run-terminal";
import { runTestsTool } from "@/tools/run-tests";
import { createFileTool } from "@/tools/create-file";
import { deleteFileTool } from "@/tools/delete-file";
import { applyHunksTool } from "@/tools/apply-hunks";
import { ToolRegistry } from "@/tools/registry";
import { EditReviewTracker } from "@/agent/edit-review-tracker";
import { CliReviewStore } from "@/cli/review-store";
import { runReviewCommand } from "@/cli/review-commands";
import { parseCliArgs } from "@/cli/args";
import { formatDoctorReport, runFullDoctor } from "@/cli/doctor";

describe("UX Visibility & Safety Priorities (A–E)", () => {
  describe("A. Operational Status Panel contracts", () => {
    it("explicitly distinguishes non-isolated fallback when OS isolation is unavailable or fails closed", () => {
      const status = probeExecutionStatus({ CHAMP_REQUIRE_OS_ISOLATION: "1" });
      if (!status.isolated) {
        expect(status.level).toBe("none");
        expect(status.label).toContain("Non-isolated");
      }
      const def = createDefaultOperationalStatus({
        model: { id: "qwen2.5", provider: "ollama" },
        routing: { mode: "auto", reason: "local coding task" },
      });
      expect(def.model.id).toBe("qwen2.5");
      expect(def.routing.reason).toBe("local coding task");
    });

    it("classifies provider authentication errors vs unreachable errors", () => {
      expect(
        classifyProviderFailureState("401 Unauthorized: invalid API key"),
      ).toBe("auth_error");
      expect(classifyProviderFailureState("ECONNREFUSED 127.0.0.1:11434")).toBe(
        "unavailable",
      );
    });

    it("computes remaining tokens and USD budget accurately", () => {
      const enforcer = new BudgetEnforcer({
        maxTokensPerRun: 1000,
        maxUsdPerRun: 2.0,
      });
      enforcer.record({
        provider: "openai",
        model: "gpt-4o",
        inputTokens: 200,
        outputTokens: 100,
      });
      const rem = enforcer.remaining();
      expect(rem.consumedTokens).toBe(300);
      expect(rem.remainingTokens).toBe(700);
      expect(rem.consumedUsd).toBeGreaterThan(0);
      expect(rem.remainingUsd).not.toBeNull();
    });

    it("updates TUI operational status cleanly through reducer", () => {
      const base = initialTuiState({
        workspace: "/repo",
        model: "qwen",
        endpoints: [],
      });
      const next = tuiReducer(base, {
        type: "status/operational",
        patch: {
          provider: { state: "auth_error", name: "openai" },
          index: { state: "persistence_failed", detail: "disk full" },
          execution: {
            isolated: false,
            level: "none",
            label: "Non-isolated (local)",
          },
          task: {
            state: "running",
            iteration: 2,
            maxIterations: 15,
            currentTool: "run_terminal_cmd",
            elapsedMs: 1400,
          },
        },
      });
      expect(next.operationalStatus.provider.state).toBe("auth_error");
      expect(next.operationalStatus.index.state).toBe("persistence_failed");
      expect(next.operationalStatus.execution.isolated).toBe(false);
      expect(next.operationalStatus.task.currentTool).toBe("run_terminal_cmd");
    });
  });

  describe("B. Action-specific approval UX & previews", () => {
    it("skips approval for read-only git and browser observation actions under supervised and read-only profiles", () => {
      expect(
        evaluateProfileGate("read-only", gitTool, {
          args: { action: "git_status" },
        }),
      ).toMatchObject({ denied: false, decision: "ALLOW" });
      expect(
        evaluateProfileGate("read-only", gitTool, {
          args: { action: "git_diff" },
        }),
      ).toMatchObject({ denied: false, decision: "ALLOW" });
      expect(
        evaluateProfileGate("supervised", gitTool, {
          args: { action: "git_status" },
        }),
      ).toMatchObject({ denied: false, decision: "ALLOW" });
      expect(
        evaluateProfileGate("supervised", browserTool, {
          args: { action: "screenshot" },
        }),
      ).toMatchObject({ denied: false, decision: "ALLOW" });
      expect(
        evaluateProfileGate("read-only", browserTool, {
          args: { action: "screenshot" },
        }),
      ).toMatchObject({ denied: false, decision: "ALLOW" });

      // Mutating git/browser actions stay gated
      expect(
        evaluateProfileGate("read-only", gitTool, {
          args: { action: "git_commit", message: "x" },
        }).denied,
      ).toBe(true);
      expect(
        evaluateProfileGate("supervised", gitTool, {
          args: { action: "git_commit", message: "x" },
        }),
      ).toMatchObject({ denied: false, decision: "ASK" });
      expect(
        evaluateProfileGate("supervised", browserTool, {
          args: { action: "click", selector: "#go" },
        }),
      ).toMatchObject({ denied: false, decision: "ASK" });
    });

    it("does not prompt when ToolRegistry executes git_status under supervised mode", async () => {
      const registry = new ToolRegistry();
      const ask = vi.fn(async () => true);
      registry.register({
        ...gitTool,
        execute: vi.fn(async () => ({ success: true, output: "clean" })),
      });
      const res = await registry.execute(
        "git",
        { action: "git_status" },
        {
          workspaceRoot: os.tmpdir(),
          permissionProfile: "supervised",
          requestApproval: ask,
        },
      );
      expect(res.success).toBe(true);
      expect(ask).not.toHaveBeenCalled();
    });

    it("populates action-specific previews for shell, test execution, browser interaction, and file mutations", () => {
      const termPreview = runTerminalTool.getPreview?.(
        { command: "echo hi" },
        { workspaceRoot: "/tmp/proj" },
      );
      expect(termPreview?.category).toBe("shell");
      expect(termPreview?.cwd).toBe("/tmp/proj");
      expect(termPreview?.isolation).toBeTruthy();

      expect(runTestsTool.requiresApproval).toBe(true);
      const testPreview = runTestsTool.getPreview?.(
        { command: "pnpm test" },
        { workspaceRoot: "/tmp/proj" },
      );
      expect(testPreview?.category).toBe("test_execution");
      expect(testPreview?.cwd).toBe("/tmp/proj");
      expect(testPreview?.warning).toMatch(/project-defined.*code/i);

      const obsPreview = browserTool.getPreview?.({ action: "screenshot" });
      expect(obsPreview?.category).toBe("browser_observe");
      const clickPreview = browserTool.getPreview?.({
        action: "click",
        selector: "button.delete",
      });
      expect(clickPreview?.category).toBe("browser_interact");
      expect(clickPreview?.warning).toBeTruthy();

      const createPrev = createFileTool.getPreview?.({
        path: "src/a.ts",
        content: "export const a = 1;\n",
      });
      expect(createPrev?.targetPaths).toEqual(["src/a.ts"]);

      const delPrev = deleteFileTool.getPreview?.({ path: "src/old.ts" });
      expect(delPrev?.targetPaths).toEqual(["src/old.ts"]);
      expect(delPrev?.warning).toBeTruthy();

      const hunkPrev = applyHunksTool.getPreview?.({
        hunks: [{ path: "src/b.ts", old_content: "foo", new_content: "bar" }],
      });
      expect(hunkPrev?.targetPaths).toEqual(["src/b.ts"]);
      expect(hunkPrev?.content).toContain("-foo");
      expect(hunkPrev?.content).toContain("+bar");
    });
  });

  describe("D. Review store conflict safety & recovery", () => {
    it("detects concurrent disk edits without overwriting and supports dismiss + durable hunk decisions", async () => {
      const workspace = await fs.mkdtemp(
        path.join(os.tmpdir(), "champ-ux-rev-"),
      );
      try {
        await fs.writeFile(path.join(workspace, "app.ts"), "v2\n", "utf8");
        const store = new CliReviewStore(workspace);
        const tracker = new EditReviewTracker();
        tracker.record({
          path: "app.ts",
          oldContent: "v1\n",
          newContent: "v2\n",
        });
        const entry = await store.recordFromTracker(tracker);
        expect(entry).not.toBeNull();

        // Simulate user modifying the file on disk
        await fs.writeFile(
          path.join(workspace, "app.ts"),
          "user-edit\n",
          "utf8",
        );

        const detected = await store.detectConflicts(entry!.id);
        expect(detected?.status).toBe("conflicting");
        expect(detected?.conflictReasons?.["app.ts"]).toMatch(/changed/i);

        // Durable per-hunk decision persists across reload
        await store.decideHunk(entry!.id, "app.ts", 0, "accepted");
        const reloaded = await store.get(entry!.id);
        expect(reloaded?.hunkDecisions?.["app.ts"]?.[0]).toBe("accepted");

        // Explicit dismiss keeps user file untouched
        const out: string[] = [];
        const code = await runReviewCommand(
          { name: "dismiss", id: entry!.id },
          {
            workspace,
            store,
            stdout: (s) => out.push(s),
            stderr: () => {},
          },
        );
        expect(code).toBe(0);
        expect(await fs.readFile(path.join(workspace, "app.ts"), "utf8")).toBe(
          "user-edit\n",
        );
        expect((await store.get(entry!.id))?.status).toBe("rejected");
      } finally {
        await fs.rm(workspace, { recursive: true, force: true });
      }
    });
  });

  describe("E. Top-level champ doctor diagnostics", () => {
    it("parses `champ doctor` and validates all 8 diagnostic checks with remediation", async () => {
      const parsed = parseCliArgs(["doctor"], { cwd: os.tmpdir() });
      expect(parsed).toMatchObject({
        kind: "provider-command",
        command: { name: "doctor" },
      });

      const healthyReport = await runFullDoctor({
        cwd: "/tmp/repo",
        nodeVersion: "v22.0.0",
        env: {},
        registry: {
          discover: async () => [{ id: "nomic-embed-text" }],
          test: async (_id, opts) => ({
            ok: true,
            latencyMs: 12,
            mode: opts?.inference ? "inference" : "connectivity+auth",
          }),
        },
        settings: {
          doctor: async () =>
            ({
              config: { indexing: { enabled: true } },
              registry: {
                version: 1,
                routingMode: "auto",
                endpoints: [],
                assignments: {
                  embedding: { endpointId: "ep1", model: "nomic-embed-text" },
                },
              },
              workspaceRef: null,
              selection: {
                endpoint: {
                  id: "ep1",
                  name: "Local Ollama",
                  provider: "ollama",
                  enabled: true,
                  isDefault: true,
                  models: [{ id: "nomic-embed-text" }],
                  credential: null,
                },
                model: "qwen2.5",
                source: "default",
              },
              diagnostics: [],
              sources: { yaml: null, registry: null, workspace: null },
              checks: [
                { name: "yaml", ok: true, detail: "ok" },
                { name: "registry", ok: true, detail: "ok" },
                { name: "selection", ok: true, detail: "ok" },
                { name: "credentials", ok: true, detail: "ok" },
                { name: "workspace", ok: true, detail: "ok" },
                { name: "assignments", ok: true, detail: "ok" },
              ],
              healthy: true,
            }) as never,
        },
        execProbe: async (file, args) => {
          if (file === "pnpm")
            return { ok: true, stdout: "10.0.0", stderr: "" };
          if (file === "npm") return { ok: true, stdout: "10.9.0", stderr: "" };
          if (file === "git" && args[0] === "--version")
            return { ok: true, stdout: "git version 2.45.0", stderr: "" };
          if (file === "git" && args[0] === "rev-parse")
            return { ok: true, stdout: "true", stderr: "" };
          return { ok: true, stdout: "", stderr: "" };
        },
        probeIsolation: () => ({
          level: "os",
          mechanism: "bubblewrap",
          verified: true,
          resourceLimits: "enforced",
        }),
        describeBrowser: async () => ({
          protocol: "playwright",
          endpoint: "playwright",
          ok: true,
          message: "ready",
        }),
        checkWritableDir: async () => true,
      });

      expect(healthyReport.healthy).toBe(true);
      expect(healthyReport.checks.every((c) => c.status === "pass")).toBe(true);
      expect(healthyReport.checks.map((c) => c.id)).toEqual([
        "runtime",
        "config",
        "provider-credentials",
        "provider-connectivity",
        "model-inference",
        "embedding",
        "git",
        "browser",
        "execution-isolation",
        "writable-paths",
      ]);

      const failingReport = await runFullDoctor({
        cwd: "/tmp/non-repo",
        nodeVersion: "v18.0.0",
        env: { CHAMP_REQUIRE_OS_ISOLATION: "1" },
        registry: {
          discover: async () => [],
          test: async () => ({ ok: false, error: "ECONNREFUSED" }),
        },
        settings: {
          doctor: async () =>
            ({
              config: {},
              registry: {
                version: 1,
                routingMode: "auto",
                endpoints: [],
                assignments: {},
              },
              workspaceRef: null,
              selection: null,
              diagnostics: [],
              sources: { yaml: null, registry: null, workspace: null },
              checks: [
                { name: "yaml", ok: false, detail: "bad yaml" },
                { name: "selection", ok: false, detail: "no provider" },
                { name: "credentials", ok: true, detail: "none" },
              ],
              healthy: false,
            }) as never,
        },
        execProbe: async () => ({ ok: false, stdout: "", stderr: "not found" }),
        probeIsolation: () => ({
          level: "none",
          mechanism: "none",
          verified: false,
          resourceLimits: "none",
          reason: "bwrap missing",
        }),
        describeBrowser: async () => ({
          protocol: "webdriver",
          endpoint: "http://localhost:4444",
          ok: false,
          message: "webdriver offline",
        }),
        checkWritableDir: async () => false,
      });

      expect(failingReport.healthy).toBe(false);
      expect(failingReport.summary.fail).toBeGreaterThanOrEqual(6);
      const rendered = formatDoctorReport(failingReport);
      expect(rendered).toContain("FAIL");
      expect(rendered).toContain("Fix:");
      expect(rendered).toContain("bubblewrap");
    });
  });
});
