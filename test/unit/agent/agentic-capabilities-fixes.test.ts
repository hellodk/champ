/**
 * Verification tests for P0/P1/P2 agentic capability fixes:
 *  - delegate_task isolation without parent _isProcessing deadlock + depth guard
 *  - StagedEdits mid-turn flush before disk-observing tools
 *  - ClaudeProvider multi-tool ContentBlock[] coalescing & prompt caching
 *  - Dynamic tool output budget + scratch spill + proactive 85% compaction
 *  - Parallel read-only execution + doom-loop failure guard
 *  - todo_write, ask_user, fetch_rules, AGENTS.md/CLAUDE.md loading
 *  - Background terminal jobs + Hooks v2 + always-allow TUI helper
 */
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentController } from "@/agent/agent-controller";
import { ToolRegistry } from "@/tools/registry";
import { createHeadlessToolRegistry } from "@/tools/headless";
import { todoWriteTool } from "@/tools/todo-write";
import { askUserTool } from "@/tools/ask-user";
import { fetchRulesTool } from "@/tools/fetch-rules";
import { resetTerminalJobManager } from "@/safety/terminal-job-manager";
import { RulesEngine } from "@/rules/rules-engine";
import {
  budgetToolOutputWithSpill,
  toolOutputBudgetForContext,
} from "@/utils/tool-output-budget";
import { ContextWindowManager } from "@/providers/context-manager";
import { ClaudeProvider } from "@/providers/claude";
import { isAlwaysAllowApprovalInput } from "@/tui/chrome";
import type { LLMMessage, LLMProvider, StreamDelta } from "@/providers/types";
import type { ToolExecutionContext } from "@/tools/types";

let mockAnthropicCreate = vi.fn();

vi.mock("@anthropic-ai/sdk", () => {
  return {
    default: class MockAnthropic {
      messages = {
        create: (...args: unknown[]) => mockAnthropicCreate(...args),
      };
    },
  };
});

function makeScriptedProvider(
  scripts: StreamDelta[][],
  opts: { contextWindow?: number; supportsToolUse?: boolean } = {},
): LLMProvider {
  let idx = 0;
  const contextWindow = opts.contextWindow ?? 128_000;
  const supportsTools = opts.supportsToolUse ?? true;
  const make = (modelId: string): LLMProvider => ({
    name: "mock",
    config: {
      provider: "mock",
      model: modelId,
      maxTokens: 2048,
      temperature: 0.2,
    },
    supportsToolUse: () => supportsTools,
    supportsStreaming: () => true,
    countTokens: (text: string) => Math.ceil(text.length / 4),
    modelInfo: () => ({
      id: modelId,
      name: modelId,
      provider: "mock",
      contextWindow,
      maxOutputTokens: 2048,
      supportsToolUse: supportsTools,
      supportsImages: false,
      supportsStreaming: true,
    }),
    chat: vi.fn(async function* () {
      const turn = scripts[idx] ?? scripts[scripts.length - 1];
      idx++;
      for (const delta of turn) yield delta;
    }),
    complete: vi.fn(async function* () {
      yield {
        type: "done" as const,
        usage: { inputTokens: 0, outputTokens: 0 },
      };
    }),
    withModel: (nextModel: string) => make(nextModel),
    dispose: vi.fn(),
  });
  return make("mock-primary");
}

describe("agentic capability fixes", () => {
  let tempDir: string;

  beforeEach(() => {
    tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-agentic-"));
    mockAnthropicCreate = vi.fn();
  });

  afterEach(() => {
    resetTerminalJobManager();
    fs.rmSync(tempDir, { recursive: true, force: true });
    vi.clearAllMocks();
  });

  it("executes delegate_task without deadlocking parent AgentController", async () => {
    const provider = makeScriptedProvider([
      // Parent turn 1: invoke delegate_task
      [
        {
          type: "tool_call_start",
          toolCall: {
            id: "d1",
            name: "delegate_task",
            arguments: {
              task: "Inspect workspace",
              scope: "file",
              model: "mock-fast",
            },
          },
        },
        { type: "tool_call_end" },
        { type: "done", usage: { inputTokens: 20, outputTokens: 10 } },
      ],
      // Child turn 1: immediate answer
      [
        { type: "text", text: "Sub-agent finished inspecting." },
        { type: "done", usage: { inputTokens: 15, outputTokens: 8 } },
      ],
      // Parent turn 2: final summary
      [
        { type: "text", text: "Delegated task complete." },
        { type: "done", usage: { inputTokens: 30, outputTokens: 12 } },
      ],
    ]);

    let controllerRef: AgentController | null = null;
    const registry = createHeadlessToolRegistry({
      getAgentController: () => controllerRef,
    });
    const controller = new AgentController(provider, registry, tempDir);
    controllerRef = controller;

    const result = await controller.processMessage(
      "Please delegate inspection",
      {
        permissionProfile: "autonomous",
        requestApproval: async () => true,
      },
    );

    expect(result.text).toContain("Delegated task complete");
    expect(result.toolCalls).toHaveLength(1);
    expect(result.toolCalls[0].result.success).toBe(true);
    expect(result.toolCalls[0].result.output).toContain(
      "Sub-agent finished inspecting",
    );
  });

  it("flushes StagedEdits to disk before mid-turn run_terminal_cmd execution", async () => {
    const targetFile = path.join(tempDir, "hello.txt");
    fs.writeFileSync(targetFile, "before\n", "utf8");

    const provider = makeScriptedProvider([
      [
        {
          type: "tool_call_start",
          toolCall: {
            id: "e1",
            name: "edit_file",
            arguments: {
              path: "hello.txt",
              old_content: "before",
              new_content: "after-staged-flush",
            },
          },
        },
        { type: "tool_call_end" },
        { type: "done", usage: { inputTokens: 20, outputTokens: 10 } },
      ],
      [
        {
          type: "tool_call_start",
          toolCall: {
            id: "t1",
            name: "run_terminal_cmd",
            arguments: { command: "cat hello.txt" },
          },
        },
        { type: "tool_call_end" },
        { type: "done", usage: { inputTokens: 25, outputTokens: 10 } },
      ],
      [
        { type: "text", text: "Verified on disk." },
        { type: "done", usage: { inputTokens: 30, outputTokens: 10 } },
      ],
    ]);

    const registry = createHeadlessToolRegistry();
    const controller = new AgentController(provider, registry, tempDir);

    const isolation = {
      level: "none" as const,
      verified: false,
      resourceLimits: "none" as const,
      networkRestricted: false,
    };

    const result = await controller.processMessage("Edit and verify", {
      permissionProfile: "autonomous",
      requestApproval: async () => true,
      executionBackend: {
        name: "disk-probe-backend",
        isolation,
        execute: async ({ cwd }) => {
          const content = fs.readFileSync(path.join(cwd, "hello.txt"), "utf8");
          return {
            stdout: content,
            stderr: "",
            output: content,
            exitCode: 0,
            signal: null,
            timedOut: false,
            truncated: false,
            isolation,
          };
        },
      },
    });

    expect(result.toolCalls).toHaveLength(2);
    expect(result.toolCalls[1].result.output).toContain("after-staged-flush");
  });

  it("coalesces consecutive ContentBlock[] tool results and adds cache_control in ClaudeProvider", async () => {
    mockAnthropicCreate.mockResolvedValue(
      (async function* () {
        yield {
          type: "message_start",
          message: { usage: { input_tokens: 10 } },
        };
        yield {
          type: "content_block_delta",
          index: 0,
          delta: { type: "text_delta", text: "done" },
        };
        yield { type: "message_delta", usage: { output_tokens: 2 } };
      })(),
    );

    const claude = new ClaudeProvider({
      provider: "claude",
      model: "claude-sonnet-4-20250514",
      apiKey: "test-key",
      maxTokens: 1024,
      temperature: 0,
    });

    const messages: LLMMessage[] = [
      { role: "system", content: "You are helpful." },
      { role: "user", content: "Read two files" },
      {
        role: "assistant",
        content: "",
        toolCalls: [
          { id: "c1", name: "read_file", arguments: { path: "a.ts" } },
          { id: "c2", name: "read_file", arguments: { path: "b.ts" } },
        ],
      },
      {
        role: "tool",
        toolCallId: "c1",
        content: [{ type: "tool_result", toolUseId: "c1", content: "file A" }],
      },
      {
        role: "tool",
        toolCallId: "c2",
        content: [
          {
            type: "tool_result",
            toolUseId: "c2",
            content: "missing",
            isError: true,
          },
        ],
      },
    ];

    const controller = new AbortController();
    for await (const _delta of claude.chat(messages, {
      abortSignal: controller.signal,
      tools: [
        {
          name: "read_file",
          description: "Read file",
          parameters: { type: "object", properties: {}, required: [] },
        },
      ],
    })) {
      // consume stream
    }

    expect(mockAnthropicCreate).toHaveBeenCalledTimes(1);
    const [reqBody, reqOpts] = mockAnthropicCreate.mock.calls[0] as [
      {
        system: Array<{ cache_control?: unknown }>;
        tools: Array<{ cache_control?: unknown }>;
        messages: Array<{ role: string; content: unknown }>;
      },
      { signal?: AbortSignal },
    ];
    expect(reqOpts?.signal).toBe(controller.signal);
    expect(reqBody.system[0].cache_control).toEqual({ type: "ephemeral" });
    expect(reqBody.tools[0].cache_control).toEqual({ type: "ephemeral" });

    // Two consecutive tool messages must merge into one user message with 2 tool_result blocks
    const lastMsg = reqBody.messages[reqBody.messages.length - 1];
    expect(lastMsg.role).toBe("user");
    const blocks = lastMsg.content as Array<{
      type: string;
      tool_use_id: string;
      content: string;
      is_error?: boolean;
    }>;
    expect(blocks).toHaveLength(2);
    expect(blocks[0]).toMatchObject({
      type: "tool_result",
      tool_use_id: "c1",
      content: "file A",
    });
    expect(blocks[1]).toMatchObject({
      type: "tool_result",
      tool_use_id: "c2",
      content: "missing",
      is_error: true,
    });
  });

  it("scales tool output budget with context window and spills oversized outputs to disk", () => {
    expect(toolOutputBudgetForContext(8192)).toBe(4000);
    expect(toolOutputBudgetForContext(200_000)).toBe(24_000);

    const big = Array.from({ length: 200 }, (_, i) => `line-${i}`).join("\n");
    const budgeted = budgetToolOutputWithSpill(big, {
      budget: 200,
      workspaceRoot: tempDir,
      toolName: "read_file",
      callId: "spill1",
    });
    expect(budgeted).toContain("chars elided");
    expect(budgeted).toContain(".champ/tool-outputs/read_file-spill1.log");
    const saved = fs.readFileSync(
      path.join(tempDir, ".champ", "tool-outputs", "read_file-spill1.log"),
      "utf8",
    );
    expect(saved).toBe(big);
  });

  it("supports proactive compaction ratio in ContextWindowManager.fitWithSummary", async () => {
    const provider = makeScriptedProvider([], { contextWindow: 1000 });
    const manager = new ContextWindowManager(provider, 200); // available = 800
    const summarize = vi.fn().mockResolvedValue("summary");
    // ~950 tokens total (> 85% of 800 = 680) across 8 user/assistant turns
    const msgs: LLMMessage[] = [
      { role: "system", content: "sys" },
      ...Array.from({ length: 8 }, (_, i) => ({
        role: (i % 2 === 0 ? "user" : "assistant") as "user" | "assistant",
        content: "x".repeat(460),
      })),
    ];

    const fitted = await manager.fitWithSummary(msgs, summarize, {
      proactiveThresholdRatio: 0.85,
    });
    expect(summarize).toHaveBeenCalledTimes(1);
    expect(fitted.length).toBeLessThan(msgs.length);
    expect(
      fitted.some(
        (m) =>
          typeof m.content === "string" &&
          m.content.includes("[Earlier conversation summary: summary]"),
      ),
    ).toBe(true);
  });

  it("runs parallel read-only tools and emits doom-loop hint after 3 identical failures", async () => {
    let active = 0;
    let maxActive = 0;
    const registry = new ToolRegistry();
    registry.register({
      name: "read_file",
      description: "mock read",
      parameters: { type: "object", properties: {}, required: [] },
      requiresApproval: false,
      execute: async () => {
        active++;
        maxActive = Math.max(maxActive, active);
        await new Promise((r) => setTimeout(r, 10));
        active--;
        return { success: true, output: "ok" };
      },
    });
    registry.register({
      name: "edit_file",
      description: "mock failing edit",
      parameters: { type: "object", properties: {}, required: [] },
      requiresApproval: false,
      execute: async () => ({ success: false, output: "not found" }),
    });

    const failCall: StreamDelta[] = [
      {
        type: "tool_call_start",
        toolCall: { id: "e", name: "edit_file", arguments: { path: "x.ts" } },
      },
      { type: "tool_call_end" },
      { type: "done", usage: { inputTokens: 5, outputTokens: 5 } },
    ];

    const provider = makeScriptedProvider([
      [
        {
          type: "tool_call_start",
          toolCall: {
            id: "r1",
            name: "read_file",
            arguments: { path: "a.ts" },
          },
        },
        {
          type: "tool_call_start",
          toolCall: {
            id: "r2",
            name: "read_file",
            arguments: { path: "b.ts" },
          },
        },
        {
          type: "tool_call_start",
          toolCall: {
            id: "r3",
            name: "read_file",
            arguments: { path: "c.ts" },
          },
        },
        { type: "tool_call_end" },
        { type: "done", usage: { inputTokens: 10, outputTokens: 5 } },
      ],
      failCall,
      failCall,
      failCall,
      [
        { type: "text", text: "stopped" },
        { type: "done", usage: { inputTokens: 10, outputTokens: 5 } },
      ],
    ]);

    const ctrl = new AgentController(provider, registry, tempDir);
    await ctrl.processMessage("test parallel and doom loop");

    expect(maxActive).toBeGreaterThan(1);
    const toolMsgs = ctrl
      .getHistory()
      .filter((m) => m.role === "tool")
      .map((m) => JSON.stringify(m.content));
    expect(toolMsgs[toolMsgs.length - 1]).toContain("Loop guard");
  });

  it("supports todo_write, ask_user, fetch_rules, and AGENTS.md/CLAUDE.md loading", async () => {
    fs.writeFileSync(
      path.join(tempDir, "AGENTS.md"),
      "Always run vitest.",
      "utf8",
    );
    fs.mkdirSync(path.join(tempDir, ".champ", "rules"), { recursive: true });
    fs.writeFileSync(
      path.join(tempDir, ".champ", "rules", "security.md"),
      "---\nname: security-checklist\ntype: agent-requested\n---\nValidate all inputs.",
      "utf8",
    );

    const engine = new RulesEngine(tempDir);
    await engine.loadRulesFromDirectory(path.join(tempDir, ".champ", "rules"));
    await engine.loadWorkspaceInstructionFiles();
    const active = engine.getActiveRules({ mode: "agent" });
    expect(active.some((r) => r.name === "AGENTS.md")).toBe(true);
    expect(active.some((r) => r.name === "security-checklist")).toBe(false);

    const onPlanUpdate = vi.fn();
    const ctx: ToolExecutionContext = {
      workspaceRoot: tempDir,
      abortSignal: new AbortController().signal,
      reportProgress: () => {},
      requestApproval: async () => true,
      rulesEngine: engine,
      onPlanUpdate,
      askUser: async (q, choices) => `${q} -> ${choices?.[0] ?? "yes"}`,
    };

    const planRes = await todoWriteTool.execute(
      {
        todos: [
          { id: "1", content: "Inspect bug", status: "completed" },
          { id: "2", content: "Apply fix", status: "in_progress" },
        ],
      },
      ctx,
    );
    expect(planRes.success).toBe(true);
    expect(onPlanUpdate).toHaveBeenCalledWith([
      { id: "1", text: "Inspect bug", status: "done" },
      { id: "2", text: "Apply fix", status: "active" },
    ]);

    const ruleRes = await fetchRulesTool.execute(
      { name: "security-checklist" },
      ctx,
    );
    expect(ruleRes.success).toBe(true);
    expect(ruleRes.output).toContain("Validate all inputs.");

    const askRes = await askUserTool.execute(
      { question: "Proceed?", choices: ["Option A", "Option B"] },
      ctx,
    );
    expect(askRes.success).toBe(true);
    expect(askRes.output).toContain("Option A");

    const headlessAsk = await askUserTool.execute(
      { question: "Proceed?" },
      { ...ctx, headless: true },
    );
    expect(headlessAsk.success).toBe(false);
  });

  it("manages background terminal jobs and recognizes TUI always-allow input", async () => {
    const registry = createHeadlessToolRegistry();
    const ctx: ToolExecutionContext = {
      workspaceRoot: tempDir,
      abortSignal: new AbortController().signal,
      reportProgress: () => {},
      requestApproval: async () => true,
      permissionProfile: "autonomous",
    };

    const startRes = await registry.execute(
      "run_terminal_cmd",
      {
        command: "echo bg-ok && sleep 1",
        background: true,
        jobId: "job-test-1",
      },
      ctx,
    );
    expect(startRes.success).toBe(true);
    const jobId = "job-test-1";

    await new Promise((r) => setTimeout(r, 150));

    const listRes = await registry.execute("list_terminal_jobs", {}, ctx);
    expect(listRes.success).toBe(true);
    expect(listRes.output).toContain(jobId);

    const readRes = await registry.execute("read_terminal_job", { jobId }, ctx);
    expect(readRes.success).toBe(true);
    expect(readRes.output).toContain("bg-ok");

    const killRes = await registry.execute("kill_terminal_job", { jobId }, ctx);
    expect(killRes.success).toBe(true);

    expect(isAlwaysAllowApprovalInput("a", "supervised")).toBe(true);
    expect(isAlwaysAllowApprovalInput("always", "supervised")).toBe(true);
    expect(isAlwaysAllowApprovalInput("a", "read-only")).toBe(false);
  });
});
