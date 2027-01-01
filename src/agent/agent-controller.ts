/**
 * AgentController: the single-agent loop.
 *
 * Receives a user message, streams an LLM response, parses tool calls,
 * executes them via the ToolRegistry, feeds results back to the LLM, and
 * repeats until the LLM produces a text-only response or an iteration
 * limit is hit.
 *
 * Supports two tool-calling modes transparently:
 *   - **Native**: providers with supportsToolUse() === true receive
 *     ToolDefinition[] in the chat options and emit tool_call_start
 *     deltas in their stream.
 *   - **Prompt-based**: providers without native tool calling get
 *     XML tool definitions injected into a system prompt; the agent
 *     parses <tool_call> blocks from the response text and executes
 *     them. Tool results are formatted as <tool_result> blocks in
 *     the next user message.
 *
 * The mode is selected automatically based on the provider's capability
 * report — callers don't need to know which path is in use.
 */
import type {
  LLMProvider,
  LLMMessage,
  StreamDelta,
  ToolCall,
  ToolDefinition,
  ContentBlock,
} from "../providers/types";
import {
  parseToolCallsFromText,
  extractTextContent,
  extractPreToolText,
  hasFabricatedNarration,
  TOOL_CALL_START_PREFIX,
  buildPrefillAssistantMessage,
  type MalformedToolCall,
} from "../providers/prompt-based-tools";
import { SecretScanner } from "../safety/secret-scanner";
import { PiiScanner } from "../safety/pii-scanner";
import { PromptGuard, PromptInjectionError } from "../safety/prompt-guard";
import type { SmartRouter, TaskType } from "../providers/smart-router";
import type { ToolRegistry } from "../tools/registry";
import type { ToolExecutionContext, ToolResult } from "../tools/types";
import {
  atomicGroups,
  ContextWindowManager,
  isContextOverflowOrMemoryError,
} from "../providers/context-manager";
import { executionStatus, type ExecutionStatus } from "./execution-status";
import { shouldRunVerification } from "./verification-pass";
import { detectRunner } from "../tools/run-tests";

import * as fs from "fs";
import * as path from "path";
import {
  createContextSummariser,
  EMPTY_SUMMARY,
} from "../providers/context-summariser";
import {
  budgetToolOutputWithSpill,
  toolOutputBudgetForContext,
  truncateToolOutput,
} from "../utils/tool-output-budget";
import { ThinkingTagRouter } from "../providers/thinking-tag-router";
import type { MemoryBank } from "../memory/memory-bank";
import {
  createExecutionCorrelation,
  type ExecutionCorrelation,
} from "../observability/trace-context";
import { SystemPromptBuilder } from "./system-prompt-builder";
import { StagedEdits } from "./staged-edits";
import type { ResponseCache } from "../providers/response-cache";
import { classifyFailure, type FailureClass } from "../config/runtime-status";

export { PromptInjectionError };

/** Minimal runtime hook implemented by the endpoint registry. */
export interface RoutingRuntimeSink {
  beginRequest(target: { endpointId: string; modelId: string }): () => void;
  recordSuccess(
    target: { endpointId: string; modelId: string },
    latencyMs?: number,
    ttftMs?: number,
  ): void;
  recordFailure(
    target: { endpointId: string; modelId: string },
    error: import("../config/runtime-status").FailureClass,
  ): void;
}

/** Sanitized routing decision event. Never includes prompts or credentials. */
export interface RoutingDecisionEvent {
  task: string;
  decision: import("../config/model-router").RouteDecision;
  selectedProvider: string;
  selectedModel: string;
  actualProvider: string;
  actualModel: string;
  requestId?: string;
  sessionId?: string;
  runId?: string;
  turnId?: string;
  traceId?: string;
  spanId?: string;
}

/** Sanitized routing failure. The original error text is never emitted. */
export interface RoutingFailureEvent {
  target: { endpointId: string; modelId: string };
  error: FailureClass;
  requestId?: string;
  sessionId?: string;
  runId?: string;
  turnId?: string;
  traceId?: string;
  spanId?: string;
}

/** Sanitized failover attempt. Error text is never emitted. */
export interface RoutingFailoverEvent {
  attempt: number;
  from: { endpointId: string; modelId: string };
  to: { endpointId: string; modelId: string };
  error: FailureClass;
  requestId?: string;
  sessionId?: string;
  runId?: string;
  turnId?: string;
  traceId?: string;
  spanId?: string;
}

export interface RoutingObserver {
  onDecision(event: RoutingDecisionEvent): void;
  onFailure?(event: RoutingFailureEvent): void;
  onFailover?(event: RoutingFailoverEvent): void;
}

import { DEFAULT_MAX_ITERATIONS } from "./iteration-constants";
export { DEFAULT_MAX_ITERATIONS };
/** First reduction step for an oversized repo map (issue #176). */
const REDUCED_REPO_MAP_CHARS = 4000;

// PROMPT_BASED_BASE_INSTRUCTIONS and MODE_INSTRUCTIONS live in
// src/agent/system-prompt-builder.ts — see SystemPromptBuilder.

export interface ProcessMessageOptions {
  abortSignal?: AbortSignal;
  maxIterations?: number;
  /** Approval callback invoked before destructive tool calls. */
  requestApproval?: (description: string) => Promise<boolean>;
  /** Called after user input PII is redacted, before the LLM is called. */
  onPiiRedacted?: (summary: string) => void;
  /** Optional per-run/day token and USD budget, checked before each call. */
  budget?: import("../config/budget").BudgetEnforcer;
  /** True when no human can answer an approval prompt. */
  headless?: boolean;
  /** Snapshot the given paths before a mutating tool writes to disk. */
  onBeforeMutation?: (paths: string[]) => Promise<void>;
  policy?: import("../policy/engine").PolicyEngine;
  sessionPolicy?: import("../policy/engine").PolicyRule[];
  /** Operator-selected permission profile, never derived from model output. */
  permissionProfile?: import("../policy/profiles").PermissionProfile;
  executionBackend?: import("../safety/execution-backend").ExecutionBackend;
  correlation?: Partial<ExecutionCorrelation>;
  /** Suppress synthetic "Using `tool`…" text deltas when the caller renders structured tool activity. */
  suppressToolNarration?: boolean;
  /** Current nested sub-agent delegation depth (0 for top-level). */
  delegationDepth?: number;
  /** Optional interactive clarification callback for ask_user. */
  askUser?: import("../tools/types").ToolExecutionContext["askUser"];
  /** Optional RulesEngine for fetch_rules. */
  rulesEngine?: import("../rules/rules-engine").RulesEngine;
  /** Optional plan update emitter for todo_write. */
  onPlanUpdate?: import("../tools/types").ToolExecutionContext["onPlanUpdate"];
  /** Optional proactive compaction threshold ratio (e.g. 0.85). */
  proactiveCompactionRatio?: number;
  /** Optional per-tool-output character cap (overrides DEFAULT_TOOL_OUTPUT_BUDGET_CHARS). */
  toolOutputBudgetChars?: number;
}

export interface ProcessMessageResult {
  text: string;
  toolCalls: Array<{ call: ToolCall; result: ToolResult }>;
  /** Additive outcome classification for headless exit-code mapping. */
  status?: ExecutionStatus;
  /** Actual model/provider metadata that served this turn (including SmartRouter/failover). */
  actualModel?: string;
  actualProvider?: string;
  contextWindow?: number;
  /** Estimated tokens in the full conversation history after the turn. */
  contextUsed?: number;
  fallbacks?: number;
  compactions?: number;
}

export type StreamDeltaListener = (delta: StreamDelta) => void;
export type IterationStartListener = (
  iteration: number,
  totalTokens: number,
) => void;

export interface AgentStatusEvent {
  phase:
    | "turn_start"
    | "iteration"
    | "compacting"
    | "compacted"
    | "tool_start"
    | "tool_end"
    | "plan_update"
    | "usage"
    | "turn_end";
  iteration?: number;
  maxIterations?: number;
  toolName?: string;
  planSteps?: Array<{
    id: string;
    text: string;
    status: "pending" | "active" | "done" | "blocked";
  }>;
  model?: string;
  provider?: string;
  routingMode?: "manual" | "auto";
  routingReason?: string;
  isFailover?: boolean;
  contextUsed?: number;
  contextLimit?: number;
  compactions?: number;
  budgetRemaining?: import("../config/budget").BudgetRemaining;
  cancelled?: boolean;
}

export type AgentStatusListener = (event: AgentStatusEvent) => void;

/**
 * Optional grounding source. If supplied, AgentController calls
 * getRepoMap() once per session and prepends the result to the system
 * prompt so the model has factual workspace context. The repo map
 * builder lives in src/indexing/repo-map-builder.ts.
 */
export interface RepoMapProvider {
  getRepoMap(): Promise<string>;
}

/**
 * Available agent modes. See SystemPromptBuilder for the per-mode
 * system prompt content. Mode controls:
 *  - which tools are exposed to the model
 *  - which mode-specific instructions are appended to the system prompt
 */
export type AgentMode = "agent" | "ask" | "manual" | "plan" | "composer";

/**
 * Tools that read state but never modify it. Allowed in every mode.
 */
const READ_ONLY_TOOLS = new Set([
  "read_file",
  "list_directory",
  "grep_search",
  "file_search",
  "codebase_search",
  "web_search",
  "fetch_rules",
  "list_terminal_jobs",
  "read_terminal_job",
  "lsp_diagnostics",
  "lsp_definition",
  "lsp_references",
  "lsp_document_symbols",
  "lsp_workspace_symbols",
]);

const PLAN_EXTRA_TOOLS = new Set(["todo_write", "ask_user"]);

const PARALLEL_READ_TOOLS = new Set([
  "read_file",
  "list_directory",
  "grep_search",
  "file_search",
  "codebase_search",
  "fetch_rules",
  "list_terminal_jobs",
  "read_terminal_job",
  "lsp_diagnostics",
  "lsp_definition",
  "lsp_references",
  "lsp_document_symbols",
  "lsp_workspace_symbols",
]);

const MAX_PARALLEL_READ_TOOLS = 4;

const DISK_OBSERVING_TOOLS = new Set([
  "run_tests",
  "run_terminal_cmd",
  "git",
  "lsp_diagnostics",
  "wait_for_diagnostics",
  "lsp_definition",
  "lsp_references",
  "lsp_document_symbols",
  "lsp_workspace_symbols",
]);

export class AgentController {
  private history: LLMMessage[] = [];
  private streamListeners = new Set<StreamDeltaListener>();
  private iterationStartListeners = new Set<IterationStartListener>();
  private statusListeners = new Set<AgentStatusListener>();
  private workspaceRoot: string;
  private provider: LLMProvider;
  private repoMapProvider: RepoMapProvider | undefined;
  private cachedRepoMap: string | undefined;
  private mode: AgentMode = "agent";
  /**
   * Secret scanner used to redact API keys, passwords, and other
   * sensitive strings from tool outputs before they're added to the
   * conversation history (and therefore sent to the LLM on the next
   * turn). See docs/ARCHITECTURE.md#hallucination-mitigation and src/safety/.
   */
  private readonly secretScanner = new SecretScanner();
  private readonly piiScanner = new PiiScanner();
  private promptGuard = new PromptGuard();
  private smartRouter: SmartRouter | null = null;
  private routingRuntime?: RoutingRuntimeSink;
  private routingObserver?: RoutingObserver;
  private metrics?: import("../observability/metrics-collector").MetricsCollector;
  // Inline import type avoids a top-level circular-dependency risk; analytics
  // is optional infrastructure and should not be in the core import chain.
  private analyticsInstance:
    import("../observability/agent-analytics").AgentAnalytics | null = null;
  private analyticsAgentName = "champ";
  /**
   * Files the model has read in this session. Used to enforce the
   * "read before edit" rule from docs/ARCHITECTURE.md#hallucination-mitigation —
   * before edit_file is called on a path not in this set, the agent
   * auto-injects a read_file call first.
   */
  private filesReadThisSession = new Set<string>();
  /**
   * MemoryBank for this workspace session. Used for two purposes:
   *  1. Injecting pinned/recent context into the system prompt (delegated to systemPromptBuilder).
   *  2. Storing interaction summaries after each message.
   */
  private memoryBank: MemoryBank | undefined;
  private editReviewTracker?: import("./edit-review-tracker").EditReviewTracker;
  private responseCache: ResponseCache | null = null;
  /**
   * Optional shared budget. A per-call `options.budget` takes precedence;
   * this fallback lets a host (CLI/extension) enforce one budget across all
   * turns and sessions without threading options through every call site.
   */
  private budget?: import("../config/budget").BudgetEnforcer;
  private proactiveCompactionRatio: number | undefined;
  private dynamicToolOutputBudget = false;
  /** True while a processMessage() call is actively executing (streaming or tool calls). */
  private _isProcessing = false;
  /** FIFO queue of processMessage() calls that arrived while _isProcessing was true. */
  private _messageQueue: Array<{
    userText: string | import("../providers/types").ContentBlock[];
    options: ProcessMessageOptions;
    resolve: (r: ProcessMessageResult) => void;
    reject: (e: unknown) => void;
  }> = [];
  /** Provider swap queued while _isProcessing was true. Applied after the current call ends. */
  private _pendingProvider: LLMProvider | null = null;
  private _auditLog?: import("../observability/audit-log").AuditLog;
  /** Owns all system prompt construction. Injectable for tests. */
  private readonly systemPromptBuilder: SystemPromptBuilder;

  constructor(
    provider: LLMProvider,
    private readonly toolRegistry: ToolRegistry,
    workspaceRoot = process.cwd(),
    systemPromptBuilder?: SystemPromptBuilder,
  ) {
    this.provider = provider;
    this.workspaceRoot = workspaceRoot;
    this.systemPromptBuilder =
      systemPromptBuilder ?? new SystemPromptBuilder("agent");
  }

  /**
   * Spawn an isolated child controller for sub-agent delegation (`delegate_task`).
   * Starts with an empty history so it never deadlocks on this controller's
   * `_isProcessing` queue or mutates parent state.
   */
  createChildController(options?: {
    model?: string;
    excludeTools?: string[];
  }): AgentController {
    let childProvider = this.provider;
    if (
      options?.model &&
      this.provider.withModel &&
      options.model !== this.provider.config.model
    ) {
      childProvider = this.provider.withModel(options.model);
    }
    const excluded = new Set(options?.excludeTools ?? []);
    const allTools = this.toolRegistry.getAll?.() ?? [];
    const childRegistry =
      typeof this.toolRegistry.scoped === "function"
        ? this.toolRegistry.scoped(
            allTools.map((t) => t.name).filter((name) => !excluded.has(name)),
          )
        : this.toolRegistry;
    const child = new AgentController(
      childProvider,
      childRegistry,
      this.workspaceRoot,
    );
    child.setMode("agent");
    if (this.repoMapProvider) child.setRepoMapProvider(this.repoMapProvider);
    if (this._auditLog) child.setAuditLog(this._auditLog);
    if (this.budget) child.setBudget(this.budget);
    if (this.metrics) child.setMetrics(this.metrics);
    if (this.editReviewTracker) {
      child.setEditReviewTracker(this.editReviewTracker);
    }
    const rules = this.systemPromptBuilder.getProjectRules?.();
    if (rules) child.setProjectRules(rules);
    if (this.proactiveCompactionRatio !== undefined) {
      child.setProactiveCompactionRatio(this.proactiveCompactionRatio);
    }
    if (this.dynamicToolOutputBudget) {
      child.setDynamicToolOutputBudget(true);
    }
    return child;
  }

  setEditReviewTracker(
    tracker: import("./edit-review-tracker").EditReviewTracker,
  ): void {
    this.editReviewTracker = tracker;
  }

  /** Wire the audit log — called from extension.ts after activation. */
  setAuditLog(log: import("../observability/audit-log").AuditLog): void {
    this._auditLog = log;
  }

  /**
   * Attach a shared budget enforced across all turns of this controller.
   * Pass undefined to remove it. A per-call `options.budget` still wins.
   */
  setBudget(
    budget: import("../config/budget").BudgetEnforcer | undefined,
  ): void {
    this.budget = budget;
  }

  /**
   * Attach a TTL-based response cache. When set, single-turn responses
   * (no tool calls) are looked up in the cache before calling the provider
   * and stored in the cache after receiving a complete response. Pass null
   * to disable caching.
   */
  setResponseCache(cache: ResponseCache | null): void {
    this.responseCache = cache;
  }

  /**
   * Attach a repo-map provider. If supplied, the map is fetched lazily
   * on the first processMessage() call and cached for the session.
   */
  setRepoMapProvider(provider: RepoMapProvider): void {
    this.repoMapProvider = provider;
    this.cachedRepoMap = undefined;
  }

  /**
   * Set the active agent mode. Affects which tools are exposed to the
   * model and which mode-specific instructions are appended to the
   * system prompt.
   */
  setMode(mode: AgentMode): void {
    this.mode = mode;
    this.systemPromptBuilder.setMode(mode);
  }

  getMode(): AgentMode {
    return this.mode;
  }

  /** Attach an analytics recorder for this controller's sessions. Called once after construction. */
  setAnalytics(
    analytics: import("../observability/agent-analytics").AgentAnalytics,
    agentName = "champ",
  ): void {
    this.analyticsInstance = analytics;
    this.analyticsAgentName = agentName;
  }

  getAnalytics():
    import("../observability/agent-analytics").AgentAnalytics | null {
    return this.analyticsInstance;
  }

  /** Attach a MetricsCollector to track live requests, token counts, latencies, and tool calls. */
  setMetrics(
    metrics: import("../observability/metrics-collector").MetricsCollector,
  ): void {
    this.metrics = metrics;
  }

  getMetrics():
    import("../observability/metrics-collector").MetricsCollector | undefined {
    return this.metrics;
  }

  getToolRegistry(): ToolRegistry {
    return this.toolRegistry;
  }

  getSmartRouter(): SmartRouter | null {
    return this.smartRouter;
  }

  getBudget(): import("../config/budget").BudgetEnforcer | undefined {
    return this.budget;
  }

  setSmartRouter(router: SmartRouter): void {
    this.smartRouter = router;
  }

  /** Attach runtime health/load recording for canonical model targets. */
  setRoutingRuntime(sink: RoutingRuntimeSink | undefined): void {
    this.routingRuntime = sink;
  }

  /** Attach a structured decision observer used by CLI and extension diagnostics. */
  setRoutingObserver(observer: RoutingObserver | undefined): void {
    this.routingObserver = observer;
  }

  setPromptGuardEnabled(enabled: boolean): void {
    this.promptGuard = new PromptGuard(enabled);
  }

  /** Enable proactive compaction at a fraction of inputBudget (e.g. 0.85). */
  setProactiveCompactionRatio(ratio: number | undefined): void {
    this.proactiveCompactionRatio = ratio;
  }

  /** Scale tool output character budget dynamically with the active model's context window. */
  setDynamicToolOutputBudget(enabled: boolean): void {
    this.dynamicToolOutputBudget = enabled;
  }

  /**
   * Inject project/user rules content into every system prompt built by
   * this controller. Called from loadProvider() after RulesEngine has
   * loaded rules from disk. Pass an empty string to clear.
   */
  setProjectRules(content: string): void {
    this.systemPromptBuilder.setProjectRules(content);
  }

  /** Attach a MemoryBank so cross-session facts are injected into prompts. */
  setMemoryBank(bank: MemoryBank): void {
    this.memoryBank = bank;
    this.systemPromptBuilder.setMemoryBank(bank);
  }

  /** Attach a global (user-level, cross-workspace) MemoryBank. */
  setGlobalMemoryBank(bank: MemoryBank): void {
    this.systemPromptBuilder.setGlobalMemoryBank(bank);
  }

  /** Map agent mode to a SmartRouter task type for model selection. */
  private modeToTaskType(mode: AgentMode): TaskType {
    switch (mode) {
      case "agent":
      case "composer":
        return "coding";
      case "ask":
      case "plan":
      case "manual":
      default:
        return "chat";
    }
  }

  /**
   * Filter the full tool catalog based on the active mode. Ask and
   * Plan modes restrict to read-only tools; other modes expose all
   * tools.
   */
  private filterToolsByMode(allTools: ToolDefinition[]): ToolDefinition[] {
    if (this.mode === "ask") {
      return allTools.filter((t) => READ_ONLY_TOOLS.has(t.name));
    }
    if (this.mode === "plan") {
      return allTools.filter(
        (t) => READ_ONLY_TOOLS.has(t.name) || PLAN_EXTRA_TOOLS.has(t.name),
      );
    }
    return allTools;
  }

  /**
   * Hot-swap the active LLM provider. Used when the user changes the
   * provider setting at runtime — the agent picks up the new provider
   * on the next call to processMessage() without needing a re-init.
   *
   * If a stream is currently in flight, the swap is queued and applied
   * atomically after the stream ends to prevent mid-stream provider
   * corruption (tool-format mismatches, history inconsistency).
   */
  setProvider(provider: LLMProvider): void {
    if (this._isProcessing) {
      // Queue the swap — applied after the active processMessage() call finishes.
      this._pendingProvider = provider;
      return;
    }
    this.provider = provider;
  }

  /**
   * Get the currently active LLM provider.
   */
  getProvider(): LLMProvider {
    return this.provider;
  }

  /** Build the message list for the active tool-calling mode. */
  private buildWireMessages(
    usePromptBased: boolean,
    tools: ToolDefinition[],
    repoMap: string,
  ): LLMMessage[] {
    return usePromptBased
      ? this.systemPromptBuilder.withInjectedToolPrompt(
          this.history,
          tools,
          repoMap,
        )
      : this.systemPromptBuilder.withGroundingSystemPrompt(
          this.history,
          repoMap,
        );
  }

  /**
   * Compact tool catalogue: keep every tool name but drop parameter schemas,
   * which are the largest part of the injected XML. Used only when the full
   * system prompt cannot fit (#176).
   */
  private compactTools(tools: ToolDefinition[]): ToolDefinition[] {
    return tools.map((tool) => ({
      name: tool.name,
      description: tool.description.split("\n")[0].slice(0, 120),
      parameters: { type: "object", properties: {}, required: [] },
    }));
  }

  /**
   * Register a listener for streaming deltas. Used by the UI to render
   * text as it arrives.
   */
  onStreamDelta(listener: StreamDeltaListener): () => void {
    this.streamListeners.add(listener);
    return () => this.streamListeners.delete(listener);
  }

  /**
   * Register a listener called at the start of each agent iteration with
   * the current iteration index (0-based) and the cumulative token count
   * so far. Used by the UI to show a live progress indicator during long runs.
   */
  onIterationStart(listener: IterationStartListener): () => void {
    this.iterationStartListeners.add(listener);
    return () => this.iterationStartListeners.delete(listener);
  }

  onStatusEvent(listener: AgentStatusListener): () => void {
    this.statusListeners.add(listener);
    return () => this.statusListeners.delete(listener);
  }

  /**
   * Get a snapshot of the conversation history.
   */
  getHistory(): LLMMessage[] {
    return [...this.history];
  }

  /**
   * Clear conversation history and per-session caches. Called when the
   * user starts a new chat.
   */
  reset(): void {
    this.history = [];
    this.cachedRepoMap = undefined;
    this.filesReadThisSession.clear();
  }

  /** Replace conversation history (used when restoring persisted sessions). */
  setHistory(messages: LLMMessage[]): void {
    this.history = [...messages];
  }

  /** Remove all history entries at index >= from. */
  truncateHistory(from: number): void {
    this.history.splice(from);
  }

  /**
   * Compact the live in-memory conversation history by summarising older
   * atomic groups and keeping the newest recent groups intact.
   *
   * Never splits an assistant tool-call from its tool-result messages, and
   * falls back gracefully if the provider summariser call fails.
   */
  async compactHistory(options?: {
    keepRecentGroups?: number;
    abortSignal?: AbortSignal;
  }): Promise<{
    compacted: boolean;
    beforeCount: number;
    afterCount: number;
    elided: number;
    /** Messages kept verbatim after the summary (all already persisted). */
    kept?: number;
    summary?: string;
  }> {
    if (this._isProcessing) {
      throw new Error("cannot compact while a turn is running");
    }
    const beforeCount = this.history.length;
    const groups = atomicGroups(this.history);
    const keepGroups = Math.max(1, options?.keepRecentGroups ?? 2);
    // A short conversation (fewer groups than keepGroups) still compacts on
    // explicit request by keeping only the newest group.
    const effectiveKeep = groups.length > keepGroups ? keepGroups : 1;
    if (groups.length <= effectiveKeep) {
      return {
        compacted: false,
        beforeCount,
        afterCount: beforeCount,
        elided: 0,
      };
    }

    const dropped = groups.slice(0, groups.length - effectiveKeep).flat();
    const kept = groups.slice(groups.length - effectiveKeep).flat();
    let summary: string;
    try {
      const summarize = createContextSummariser(
        this.provider,
        options?.abortSignal,
      );
      summary = await summarize(dropped);
    } catch {
      summary = EMPTY_SUMMARY;
    }

    // A leading system message is merged into the system prompt by
    // SystemPromptBuilder — the same shape session resume injects.
    const summaryMessage: LLMMessage = {
      role: "system",
      content: `Summary of earlier conversation: ${summary}`,
    };
    this.history = [summaryMessage, ...kept];
    for (const listener of this.historyCompactedListeners) listener();
    return {
      compacted: true,
      beforeCount,
      afterCount: this.history.length,
      elided: dropped.length,
      kept: kept.length,
      summary,
    };
  }

  private readonly historyCompactedListeners = new Set<() => void>();

  /**
   * Notified after compactHistory() replaces the history, so append-only
   * recorders can rebase their persisted-message counter.
   */
  onHistoryCompacted(listener: () => void): () => void {
    this.historyCompactedListeners.add(listener);
    return () => this.historyCompactedListeners.delete(listener);
  }

  /**
   * Lazily fetch the repo map from the configured provider, caching
   * the result for the session. Returns empty string if no provider
   * is attached or if the fetch fails.
   */
  private async getRepoMap(): Promise<string> {
    if (this.cachedRepoMap !== undefined) return this.cachedRepoMap;
    if (!this.repoMapProvider) {
      this.cachedRepoMap = "";
      return "";
    }
    try {
      this.cachedRepoMap = await this.repoMapProvider.getRepoMap();
    } catch {
      this.cachedRepoMap = "";
    }
    return this.cachedRepoMap;
  }

  /**
   * Process a user message through the full agent loop.
   * If a call is already in progress, the new call is queued and resolved
   * in FIFO order after the current call completes.
   */
  async processMessage(
    userText: string | ContentBlock[],
    options: ProcessMessageOptions = {},
  ): Promise<ProcessMessageResult> {
    if (this._isProcessing) {
      return new Promise<ProcessMessageResult>((resolve, reject) => {
        this._messageQueue.push({ userText, options, resolve, reject });
      });
    }
    return this._runMessage(userText, options);
  }

  /**
   * Internal implementation of processMessage(). Contains the full agent loop.
   * Always called with _isProcessing === false; sets it true for its duration.
   */
  private async _runMessage(
    userText: string | ContentBlock[],
    options: ProcessMessageOptions = {},
  ): Promise<ProcessMessageResult> {
    this._isProcessing = true;
    const messageStartTime = Date.now();
    const correlation = createExecutionCorrelation({
      sessionId: options.correlation?.sessionId ?? this.analyticsAgentName,
      ...options.correlation,
    });
    try {
      const maxIterations = options.maxIterations ?? DEFAULT_MAX_ITERATIONS;

      // ── Smart routing: pick the best provider for this agent mode ─────────
      // Selection is done once per message (not per-iteration) to avoid
      // tool-calling format mismatches mid-conversation.
      let activeProvider = this.provider;
      const taskType = this.modeToTaskType(this.mode);
      const routed =
        this.smartRouter?.select(taskType, undefined, correlation.sessionId) ??
        null;
      let runtimeTarget: { endpointId: string; modelId: string } | null = null;
      if (routed) {
        const routedPromptBased = !routed.provider.supportsToolUse();
        const currentPromptBased = !this.provider.supportsToolUse();
        const hasHistory = this.history.length > 0;

        if (routedPromptBased === currentPromptBased || !hasHistory) {
          // Same tool format, or no history yet — safe to route. The CLI
          // registers one provider per endpoint (pinned to its first
          // model), so clone it for the routed model before use. Without
          // this the route changes but the request still sends the old id.
          activeProvider =
            routed.model.id !== routed.provider.config.model
              ? (routed.provider.withModel?.(routed.model.id) ??
                routed.provider)
              : routed.provider;
          runtimeTarget =
            routed.decision?.target ??
            this.smartRouter?.getLastRouteDecision?.()?.target ??
            null;
          console.log(
            `Champ SmartRouter: ${this.mode} → ${routed.model.id} [${routed.reason}]`,
          );
        } else {
          console.log(
            `Champ SmartRouter: skipping ${routed.model.id} — ` +
              `tool format mismatch with existing history`,
          );
        }
      }

      const routeDecision =
        routed?.decision ?? this.smartRouter?.getLastRouteDecision?.() ?? null;
      const initialInfo = activeProvider.modelInfo();
      const routingMode: "manual" | "auto" = this.smartRouter
        ? routed
          ? "auto"
          : "manual"
        : "manual";
      const routingReason =
        routed?.reason ??
        routeDecision?.reason ??
        (this.smartRouter ? "pinned/default model" : "manual provider config");
      this.emitStatus({
        phase: "turn_start",
        iteration: 0,
        maxIterations,
        model: initialInfo.id ?? initialInfo.name,
        provider: activeProvider.name,
        routingMode,
        routingReason,
        contextLimit: initialInfo.contextWindow,
        budgetRemaining: (options.budget ?? this.budget)?.remaining(),
      });
      if (routeDecision && this.routingObserver) {
        const info = activeProvider.modelInfo();
        this.routingObserver.onDecision({
          task: taskType,
          decision: routeDecision,
          selectedProvider:
            routed?.provider.name ?? info.provider ?? activeProvider.name,
          selectedModel: routed?.model.id ?? info.id ?? info.name,
          actualProvider: info.provider ?? activeProvider.name,
          actualModel: info.id ?? info.name,
          requestId: routeDecision.requestId,
          sessionId: correlation.sessionId,
          runId: correlation.runId,
          turnId: correlation.turnId,
          traceId: correlation.traceContext?.traceId,
          spanId: correlation.traceContext?.spanId,
        });
      }
      const emitRoutingFailure = (error: FailureClass): void => {
        if (!runtimeTarget || !this.routingObserver?.onFailure) return;
        this.routingObserver.onFailure({
          target: runtimeTarget,
          error,
          ...(routeDecision?.requestId !== undefined
            ? { requestId: routeDecision.requestId }
            : {}),
          ...(correlation.sessionId !== undefined
            ? { sessionId: correlation.sessionId }
            : {}),
          ...(correlation.runId !== undefined
            ? { runId: correlation.runId }
            : {}),
          ...(correlation.turnId !== undefined
            ? { turnId: correlation.turnId }
            : {}),
          ...(correlation.traceContext?.traceId !== undefined
            ? { traceId: correlation.traceContext.traceId }
            : {}),
          ...(correlation.traceContext?.spanId !== undefined
            ? { spanId: correlation.traceContext.spanId }
            : {}),
        });
      };

      // Settle async provider metadata (e.g. context-window detection) before
      // any budget or system-prompt work. Otherwise the first turn is planned
      // against a fallback window and the detection log lands after the warning.
      if (activeProvider.ready) {
        try {
          await activeProvider.ready();
        } catch (err) {
          // A readiness probe must never block a turn; providers fall back.
          console.debug("[Champ] provider readiness probe failed:", err);
        }
      }

      // ── Prompt injection guard ────────────────────────────────────────────
      // Check the raw text before anything else. Blocks the request if an
      // injection attempt is detected and fires telemetry.
      const rawText = Array.isArray(userText)
        ? userText
            .filter(
              (b): b is ContentBlock & { type: "text" } => b.type === "text",
            )
            .map((b) => b.text)
            .join(" ")
        : userText;

      const guardResult = this.promptGuard.check(rawText);
      if (!guardResult.safe) {
        // Emit a text delta so the UI can show the block reason inline.
        this.emit({
          type: "text",
          text: `⛔ **Request blocked** — ${guardResult.reason}`,
        });
        throw new PromptInjectionError(guardResult);
      }

      // ── PII redaction ─────────────────────────────────────────────────────
      // Scan the user's message text and replace PII before it goes to history
      // (and therefore to the LLM). Non-text content blocks are not modified.
      if (typeof userText === "string") {
        const piiResult = this.piiScanner.scan(userText);
        if (piiResult.hasFindings) {
          const types = [
            ...new Set(piiResult.findings.map((f) => f.type)),
          ].join(", ");
          const summary = `${piiResult.findings.length} value(s) redacted before sending (${types})`;
          console.log(`Champ PII: ${summary}`);
          options.onPiiRedacted?.(summary);
          userText = piiResult.redacted;
        }
      } else {
        const allFindings: import("../safety/pii-scanner").PiiFinding[] = [];
        userText = userText.map((block) => {
          if (block.type !== "text") return block;
          const piiResult = this.piiScanner.scan(block.text);
          if (piiResult.hasFindings) allFindings.push(...piiResult.findings);
          return piiResult.hasFindings
            ? { ...block, text: piiResult.redacted }
            : block;
        });
        if (allFindings.length > 0) {
          const types = [...new Set(allFindings.map((f) => f.type))].join(", ");
          const summary = `${allFindings.length} value(s) redacted before sending (${types})`;
          console.log(`Champ PII: ${summary}`);
          options.onPiiRedacted?.(summary);
        }
      }

      // ── Image stripping for non-vision providers ──────────────────────────
      if (Array.isArray(userText)) {
        const supportsImages = activeProvider.modelInfo().supportsImages;
        if (!supportsImages) {
          const textParts = userText
            .filter(
              (b): b is ContentBlock & { type: "text" } => b.type === "text",
            )
            .map((b) => b.text)
            .join("\n");
          const imageCount = userText.filter((b) => b.type === "image").length;
          const combined =
            imageCount > 0
              ? `${textParts}\n\n[${imageCount} image(s) attached — this provider does not support image input]`
              : textParts;
          // Re-scan the collapsed string for PII — the image placeholder
          // itself is safe, but text parts from blocks were already redacted
          // individually; this second pass is a safety net for anything
          // introduced by the join or the image note.
          const postStripPii = this.piiScanner.scan(combined);
          if (postStripPii.hasFindings) {
            const types = [
              ...new Set(postStripPii.findings.map((f) => f.type)),
            ].join(", ");
            const summary = `${postStripPii.findings.length} value(s) redacted before sending (${types})`;
            options.onPiiRedacted?.(summary);
            userText = postStripPii.redacted;
          } else {
            userText = combined;
          }
        }
      }

      this.history.push({ role: "user", content: userText });

      // Keep the system prompt prefix cache-stable across turns once built for
      // the session; only rebuild on a fresh history (or explicit mode/rule/reset).
      if (this.history.length <= 1) {
        this.systemPromptBuilder.invalidateCache();
      }

      const collectedText: string[] = [];
      const collectedToolCalls: Array<{ call: ToolCall; result: ToolResult }> =
        [];
      let verificationAttempts = 0;
      const consecutiveFailures = new Map<string, number>();

      const usePromptBased = !activeProvider.supportsToolUse();
      // Filter tools by the active mode (Ask/Plan = read-only).
      const allTools = this.filterToolsByMode(
        this.toolRegistry.getDefinitions(),
      );
      // Fetch the repo map once per session for grounding. Cached after
      // first call. Empty string if no provider attached.
      const repoMap = await this.getRepoMap();
      // Context window manager — created once per message, reused across iterations.
      const contextManager = new ContextWindowManager(activeProvider);
      const estimateHistoryTokens = (): number | undefined => {
        try {
          return contextManager.estimateTokens(this.history);
        } catch {
          return undefined;
        }
      };

      // Analytics tracking — optional; must not affect message processing if it fails.
      const toolStartTimes = new Map<string, number>();
      let totalInputTokens = 0;
      let totalOutputTokens = 0;
      let hadError = false;
      let toolFailures = 0;
      let analyticsActive = false;
      if (this.analyticsInstance) {
        try {
          this.analyticsInstance.startTask(this.analyticsAgentName);
          analyticsActive = true;
        } catch (err) {
          // Analytics failure must not break the message path.
          console.debug("[Champ] analytics startTask failed:", err);
        }
      }

      // Staging buffer: all edit_file calls within this agent turn write to
      // this buffer instead of disk. Flushed atomically after the loop ends.
      const stagedEdits = new StagedEdits();

      let compactionsCount = 0;
      let totalFailovers = 0;
      let iterationRan = false;
      // Set only when an iteration finishes still expecting another model
      // turn and no iterations remain. An early break is not exhaustion.
      let hitIterationCap = false;
      for (let iteration = 0; iteration < maxIterations; iteration++) {
        if (options.abortSignal?.aborted) break;
        iterationRan = true;

        // Assistant-prefill (#121): on prompt-based continuation turns (there
        // is at least one tool registered and we have already run at least one
        // iteration), a trailing assistant seed makes the model begin its next
        // output inside the <tool_call> XML format instead of narrating.
        const prefillNeeded =
          usePromptBased && iteration > 0 && allTools.length > 0;

        // Emit iteration start event so the UI can display live progress.
        this.emitIterationStart(
          iteration,
          totalInputTokens + totalOutputTokens,
        );
        this.emitStatus({
          phase: "iteration",
          iteration: iteration + 1,
          maxIterations,
        });

        // Yield to the event loop between iterations. This keeps the VS Code
        // extension host responsive and allows cancellation signals (abort,
        // UI interactions) to be processed between agent steps.
        if (iteration > 0) {
          await new Promise<void>((resolve) => setImmediate(resolve));
          if (options.abortSignal?.aborted) break;
        }

        const pendingToolCalls: ToolCall[] = [];
        // Native tool arguments arrive as indexed deltas after tool_call_start.
        // Keep one accumulator per call so interleaved calls cannot corrupt
        // each other, and execute only calls whose JSON was fully parsed.
        const nativeToolCalls = new Map<
          string,
          { name: string; argsJson: string }
        >();
        const malformedNativeCalls: MalformedToolCall[] = [];
        let assistantText = "";

        // Build the message list to send. In prompt-based mode we prepend
        // (or merge into) a system message with the tool catalog as XML.
        // For native-tool-calling providers we still inject the repo map
        // and base directives as a system message — they need grounding too.
        let repoMapForPrompt = repoMap;
        let toolsForPrompt = allTools;
        let rawMessages = this.buildWireMessages(
          usePromptBased,
          toolsForPrompt,
          repoMapForPrompt,
        );
        const estimateToolsOption = usePromptBased
          ? undefined
          : { tools: allTools };
        const budget = contextManager.availableTokens(rawMessages);
        let estimated = contextManager.estimateTokens(
          rawMessages,
          estimateToolsOption,
        );

        // Reduce nonessential prompt material before touching a user turn
        // (#176): the repo map is generated context, the tool catalogue can
        // lose its parameter schemas while keeping the tool names.
        if (
          estimated > budget &&
          repoMapForPrompt.length > REDUCED_REPO_MAP_CHARS
        ) {
          const before = activeProvider.countTokens(repoMapForPrompt);
          repoMapForPrompt = `${repoMapForPrompt.slice(0, REDUCED_REPO_MAP_CHARS)}\n[repo map truncated to fit the context window]`;
          console.warn(
            `Champ: context window — repo map (~${before} tokens) reduced to fit the budget`,
          );
          this.systemPromptBuilder.invalidateCache();
          rawMessages = this.buildWireMessages(
            usePromptBased,
            toolsForPrompt,
            repoMapForPrompt,
          );
          estimated = contextManager.estimateTokens(
            rawMessages,
            estimateToolsOption,
          );
        }
        if (estimated > budget && toolsForPrompt.length > 0) {
          const before = activeProvider.countTokens(
            JSON.stringify(toolsForPrompt),
          );
          toolsForPrompt = this.compactTools(allTools);
          console.warn(
            `Champ: context window — tool catalogue (~${before} tokens) compacted to fit the budget`,
          );
          this.systemPromptBuilder.invalidateCache();
          rawMessages = this.buildWireMessages(
            usePromptBased,
            toolsForPrompt,
            repoMapForPrompt,
          );
          estimated = contextManager.estimateTokens(
            rawMessages,
            estimateToolsOption,
          );
        }

        // Fit into context window — summarises dropped turns via LLM instead of
        // silently discarding them. Falls back to plain drop if summarize throws.
        const effectiveRatio =
          options.proactiveCompactionRatio ?? this.proactiveCompactionRatio;
        const proactiveOptions =
          effectiveRatio !== undefined && this.history.length > 2
            ? {
                ...estimateToolsOption,
                proactiveThresholdRatio: effectiveRatio,
              }
            : estimateToolsOption;
        if (estimated > budget) {
          this.emitStatus({
            phase: "compacting",
            compactions: compactionsCount,
          });
        }
        let messagesToSend = await contextManager.fitWithSummary(
          rawMessages,
          createContextSummariser(activeProvider, options.abortSignal),
          proactiveOptions,
        );
        if (messagesToSend.length < rawMessages.length) {
          compactionsCount += 1;
          const dropped = rawMessages.length - messagesToSend.length;
          console.log(
            `Champ: context window — compacted ${dropped} oldest message(s) into summary`,
          );
          this.emitStatus({
            phase: "compacted",
            compactions: compactionsCount,
          });
        }

        // Still over budget after reductions and history compaction: nothing
        // safe is left to drop. Report the components actually consuming the
        // window and stop before any request reaches the provider (#176).
        let fittedEstimate = contextManager.estimateTokens(
          messagesToSend,
          estimateToolsOption,
        );
        if (fittedEstimate > budget) {
          const tokenText = (message: LLMMessage): string =>
            typeof message.content === "string"
              ? message.content
              : JSON.stringify(message.content);
          const systemTokens = messagesToSend
            .filter((message) => message.role === "system")
            .reduce(
              (sum, message) =>
                sum + activeProvider.countTokens(tokenText(message)),
              0,
            );
          const newestUser = [...messagesToSend]
            .reverse()
            .find((message) => message.role === "user");
          const newestTokens = newestUser
            ? activeProvider.countTokens(tokenText(newestUser))
            : 0;
          const components = [
            `system prompt (~${systemTokens} tokens)`,
            `newest user message (~${newestTokens} tokens)`,
          ].join(" and ");
          const error =
            `Prompt exceeds the context window (~${fittedEstimate} tokens, budget ${budget}): ` +
            `${components}. Shorten the request or choose a model with a larger context window.`;
          console.warn(`Champ: context window — ${error}`);
          this.emit({ type: "error", error });
          hadError = true;
          break;
        }

        // ── Response cache lookup ─────────────────────────────────────────────
        // Only cache on the first iteration (no tool calls yet) and when there
        // are no tool calls in-flight. Tool-using responses are never cached
        // because they depend on live workspace state.
        // Include tool names in cache key so different tool sets produce different keys.
        const toolNames = allTools
          .map((t) => t.name)
          .sort()
          .join(",");
        const cacheMessagesJson =
          this.responseCache && iteration === 0
            ? `${JSON.stringify(messagesToSend)}::tools:${toolNames}`
            : null;
        const cachedResponse =
          cacheMessagesJson && this.responseCache
            ? this.responseCache.get(
                activeProvider.modelInfo().name,
                activeProvider.modelInfo().id ?? "",
                cacheMessagesJson,
              )
            : null;

        if (cachedResponse !== null) {
          // Cache hit — emit the stored response as if it came from the provider.
          console.log("Champ ResponseCache: hit");
          this.emit({ type: "text", text: cachedResponse });
          collectedText.push(cachedResponse);
          assistantText = cachedResponse;
          this.history.push({ role: "assistant", content: cachedResponse });
          // No tool calls — break immediately.
          break;
        }

        // Append the assistant-prefill seed on continuation turns (#121).
        // Kept as a separate list so `messagesToSend` (the cache key) stays
        // stable. Iteration 0 is never prefilled, so cache behaviour is
        // unchanged; continuation turns are never cached anyway.
        const requestMessages = prefillNeeded
          ? [...messagesToSend, buildPrefillAssistantMessage()]
          : messagesToSend;

        const activeBudget = options.budget ?? this.budget;
        if (activeBudget) {
          const decision = activeBudget.checkCurrent();
          if (!decision.allowed) {
            this.emit({
              type: "error",
              error: `Budget exceeded: ${decision.reason}`,
            });
            hadError = true;
            break;
          }
        }

        // Failover is opt-in via selection.failover and only replayed before
        // any output is committed. A candidate must share the tool format and
        // context window so the already-built prompt and tool loop stay valid.
        type FailoverCandidate = {
          target: { endpointId: string; modelId: string };
          provider: LLMProvider;
        };
        const originalToolFormat = activeProvider.supportsToolUse();
        const originalContextWindow = activeProvider.modelInfo().contextWindow;
        let failoverCandidates: FailoverCandidate[] = [];
        let failoverAttempt = 0;
        const retryable = (failure: FailureClass): boolean =>
          failure !== "auth" &&
          failure !== "model_not_found" &&
          failure !== "memory_admission";
        const resolveCandidates = (
          failure: FailureClass,
        ): FailoverCandidate[] => {
          if (!retryable(failure)) return [];
          if (failoverAttempt > 0) {
            return failoverCandidates;
          }
          if (!routeDecision || !runtimeTarget || !this.smartRouter) return [];
          const targets =
            this.smartRouter.safeAlternatives?.(
              routeDecision,
              runtimeTarget,
              failure,
            ) ?? [];
          const found: FailoverCandidate[] = [];
          for (const target of targets) {
            const route = this.smartRouter.resolveTarget?.(target);
            if (!route) continue;
            if (route.provider.supportsToolUse() !== originalToolFormat)
              continue;
            if (
              originalContextWindow > 0 &&
              (route.model.contextWindow <= 0 ||
                route.model.contextWindow < originalContextWindow)
            )
              continue;
            found.push({ target, provider: route.provider });
          }
          return found;
        };

        // A failure is only replayed when no delta reached the UI and no tool
        // call started — there is nothing to duplicate in that window.
        let errorOccurred = false;
        let currentRequestMessages = requestMessages;
        let overflowCompactionRetries = 0;
        const MAX_OVERFLOW_COMPACTION_RETRIES = 1;
        while (true) {
          if (failoverAttempt > 0) {
            const next = failoverCandidates[failoverAttempt - 1];
            if (!next) break;
            activeProvider = next.provider;
            runtimeTarget = next.target;
          }

          const stream = activeProvider.chat(currentRequestMessages, {
            // Native tool defs only when the provider says it supports them.
            tools: usePromptBased ? undefined : allTools,
            abortSignal: options.abortSignal,
            taskHint: "coding",
          });

          // The backend continues from the seed we appended, so the buffered
          // assistant text must start there too — otherwise the streamed output
          // is just the tail of the tag and the assembled tool call would be
          // missing its opener.
          assistantText = "";
          if (prefillNeeded) {
            assistantText = TOOL_CALL_START_PREFIX;
          }

          const requestStartTime = Date.now();
          let firstTokenTime = 0;
          let emittedInAttempt = false;
          let retryFailure: FailureClass | null = null;
          let retryAfterOverflowCompaction = false;
          const thinkingTagRouter = new ThinkingTagRouter();
          const releaseRuntime = runtimeTarget
            ? this.routingRuntime?.beginRequest(runtimeTarget)
            : undefined;
          try {
            for await (const delta of stream) {
              if (
                !firstTokenTime &&
                (delta.type === "text" ||
                  delta.type === "reasoning" ||
                  delta.type === "tool_call_start")
              ) {
                firstTokenTime = Date.now();
              }

              if (delta.type === "text" && delta.text) {
                assistantText += delta.text;
                if (!usePromptBased) {
                  const routed = thinkingTagRouter.push(delta.text);
                  if (routed.reasoning) {
                    this.emit({ type: "reasoning", text: routed.reasoning });
                    emittedInAttempt = true;
                  }
                  if (routed.answer) {
                    this.emit({ type: "text", text: routed.answer });
                    emittedInAttempt = true;
                    collectedText.push(routed.answer);
                  }
                }
                // In prompt-based mode we buffer the text so we can strip out
                // the <tool_call> XML before showing it to the user.
              } else if (delta.type === "tool_call_start" && delta.toolCall) {
                // In native mode, if no text has been streamed yet, emit a synthetic
                // prefix so the user sees activity rather than a silent spinner.
                if (
                  !usePromptBased &&
                  !options.suppressToolNarration &&
                  assistantText.length === 0 &&
                  pendingToolCalls.length === 0
                ) {
                  this.emit({
                    type: "text",
                    text: `Using \`${delta.toolCall.name}\`…\n`,
                  });
                  emittedInAttempt = true;
                }
                const callId = delta.toolCall.id || `call_${Date.now()}`;
                const startArgs = delta.toolCall.arguments;
                if (startArgs && Object.keys(startArgs).length > 0) {
                  // Some providers deliver complete arguments in the start delta.
                  pendingToolCalls.push({ ...delta.toolCall, id: callId });
                } else {
                  nativeToolCalls.set(callId, {
                    name: delta.toolCall.name,
                    argsJson: "",
                  });
                }
                toolStartTimes.set(callId, Date.now());
                this.emit(delta);
                emittedInAttempt = true;
              } else if (delta.type === "tool_call_delta" && delta.toolCallId) {
                const pending = nativeToolCalls.get(delta.toolCallId);
                if (pending) {
                  pending.argsJson += delta.argumentsDelta ?? "";
                }
                this.emit(delta);
                emittedInAttempt = true;
              } else if (delta.type === "tool_call_end") {
                if (delta.toolCallId) {
                  const pending = nativeToolCalls.get(delta.toolCallId);
                  if (pending) {
                    try {
                      pendingToolCalls.push({
                        id: delta.toolCallId,
                        name: pending.name,
                        arguments: pending.argsJson
                          ? (JSON.parse(pending.argsJson) as Record<
                              string,
                              unknown
                            >)
                          : {},
                      });
                    } catch {
                      malformedNativeCalls.push({
                        name: pending.name,
                        reason: pending.argsJson.slice(0, 120),
                      });
                    }
                    nativeToolCalls.delete(delta.toolCallId);
                  }
                }
                this.emit(delta);
                emittedInAttempt = true;
              } else if (delta.type === "done") {
                if (!usePromptBased) {
                  const flushedTail = thinkingTagRouter.end();
                  if (flushedTail.reasoning) {
                    this.emit({
                      type: "reasoning",
                      text: flushedTail.reasoning,
                    });
                  }
                  if (flushedTail.answer) {
                    this.emit({ type: "text", text: flushedTail.answer });
                    collectedText.push(flushedTail.answer);
                  }
                }
                totalInputTokens += delta.usage.inputTokens;
                totalOutputTokens += delta.usage.outputTokens;
                activeBudget?.record({
                  provider: activeProvider.name,
                  model:
                    activeProvider.modelInfo().id ??
                    activeProvider.modelInfo().name,
                  inputTokens: delta.usage.inputTokens,
                  outputTokens: delta.usage.outputTokens,
                  cacheReadTokens:
                    delta.usage.cacheReadTokens ??
                    delta.usage.cachedInputTokens,
                  cacheWriteTokens: delta.usage.cacheWriteTokens,
                });

                const ttft = firstTokenTime
                  ? firstTokenTime - requestStartTime
                  : Date.now() - requestStartTime;
                const totalLatency = Date.now() - requestStartTime;
                this.metrics?.recordRequest({
                  requestLatency: ttft,
                  totalLatency,
                  inputTokens: delta.usage.inputTokens,
                  outputTokens: delta.usage.outputTokens,
                  cachedInputTokens: delta.usage.cachedInputTokens,
                  reasoningTokens: delta.usage.reasoningTokens,
                  provider: activeProvider.name,
                  model:
                    activeProvider.modelInfo().id ??
                    activeProvider.modelInfo().name,
                  runId: correlation.runId,
                  sessionId: correlation.sessionId,
                  turnId: correlation.turnId,
                  traceId: correlation.traceContext?.traceId,
                  spanId: correlation.traceContext?.spanId,
                });
                if (runtimeTarget) {
                  this.routingRuntime?.recordSuccess(
                    runtimeTarget,
                    totalLatency,
                    ttft,
                  );
                }

                // Anchor future estimates on the provider's authoritative prompt
                // token count for this prefix (#137). The prefill seed (prompt-based
                // continuation only) is a constant small delta, so recording against
                // `messagesToSend` keeps the measured prefix aligned with the next
                // turn's history while staying conservative.
                contextManager.recordUsage(
                  messagesToSend,
                  delta.usage.inputTokens,
                  estimateToolsOption,
                );
                const requestInfo = activeProvider.modelInfo();
                this.emitStatus({
                  phase: "usage",
                  model: requestInfo.id ?? requestInfo.name,
                  provider: activeProvider.name,
                  isFailover: totalFailovers > 0,
                  contextUsed: Number.isFinite(fittedEstimate)
                    ? fittedEstimate
                    : undefined,
                  contextLimit: requestInfo.contextWindow,
                  compactions: compactionsCount,
                  budgetRemaining: activeBudget?.remaining(),
                });
                this.emit({
                  ...delta,
                  provider: activeProvider.name,
                  model: requestInfo.id ?? requestInfo.name,
                  ...(routeDecision?.requestId !== undefined
                    ? { requestId: routeDecision.requestId }
                    : {}),
                  ...(Number.isFinite(fittedEstimate)
                    ? {
                        context: {
                          usedTokens: fittedEstimate,
                          limit: requestInfo.contextWindow,
                        },
                      }
                    : {}),
                });
                emittedInAttempt = true;
                break;
              } else if (delta.type === "error") {
                if (
                  !emittedInAttempt &&
                  isContextOverflowOrMemoryError(delta.error) &&
                  overflowCompactionRetries < MAX_OVERFLOW_COMPACTION_RETRIES
                ) {
                  const compacted = await contextManager.compactForRetry(
                    currentRequestMessages,
                    createContextSummariser(
                      activeProvider,
                      options.abortSignal,
                    ),
                    estimateToolsOption,
                  );
                  if (compacted) {
                    currentRequestMessages = compacted;
                    messagesToSend = compacted;
                    fittedEstimate = contextManager.estimateTokens(
                      compacted,
                      estimateToolsOption,
                    );
                    compactionsCount += 1;
                    overflowCompactionRetries += 1;
                    this.emitStatus({
                      phase: "compacted",
                      compactions: compactionsCount,
                    });
                    retryAfterOverflowCompaction = true;
                    break;
                  }
                }
                const failure = classifyFailure(delta.error);
                if (runtimeTarget) {
                  this.routingRuntime?.recordFailure(runtimeTarget, failure);
                  emitRoutingFailure(failure);
                }
                const candidates = emittedInAttempt
                  ? []
                  : resolveCandidates(failure);
                if (candidates.length > 0) {
                  failoverCandidates = candidates;
                  retryFailure = failure;
                  break;
                }
                this.emit(delta);
                emittedInAttempt = true;
                this.metrics?.recordFailure(delta.error);
                errorOccurred = true;
                break;
              } else {
                this.emit(delta);
                emittedInAttempt = true;
              }
            }
          } catch (err) {
            const errMsg = err instanceof Error ? err.message : String(err);
            if (
              !emittedInAttempt &&
              isContextOverflowOrMemoryError(errMsg) &&
              overflowCompactionRetries < MAX_OVERFLOW_COMPACTION_RETRIES
            ) {
              const compacted = await contextManager.compactForRetry(
                currentRequestMessages,
                createContextSummariser(activeProvider, options.abortSignal),
                estimateToolsOption,
              );
              if (compacted) {
                currentRequestMessages = compacted;
                messagesToSend = compacted;
                fittedEstimate = contextManager.estimateTokens(
                  compacted,
                  estimateToolsOption,
                );
                compactionsCount += 1;
                overflowCompactionRetries += 1;
                this.emitStatus({
                  phase: "compacted",
                  compactions: compactionsCount,
                });
                retryAfterOverflowCompaction = true;
              }
            }
            if (!retryAfterOverflowCompaction) {
              const failure = classifyFailure(err);
              if (runtimeTarget) {
                this.routingRuntime?.recordFailure(runtimeTarget, failure);
                emitRoutingFailure(failure);
              }
              if (!emittedInAttempt && resolveCandidates(failure).length > 0) {
                failoverCandidates = resolveCandidates(failure);
                retryFailure = failure;
              } else {
                throw err;
              }
            }
          } finally {
            releaseRuntime?.();
          }

          if (retryAfterOverflowCompaction) {
            continue;
          }

          if (retryFailure !== null) {
            const from = runtimeTarget;
            const next = failoverCandidates[failoverAttempt];
            if (from && next) {
              this.routingObserver?.onFailover?.({
                attempt: failoverAttempt + 1,
                from,
                to: next.target,
                error: retryFailure,
                ...(routeDecision?.requestId !== undefined
                  ? { requestId: routeDecision.requestId }
                  : {}),
                ...(correlation.sessionId !== undefined
                  ? { sessionId: correlation.sessionId }
                  : {}),
                ...(correlation.runId !== undefined
                  ? { runId: correlation.runId }
                  : {}),
                ...(correlation.turnId !== undefined
                  ? { turnId: correlation.turnId }
                  : {}),
                ...(correlation.traceContext?.traceId !== undefined
                  ? { traceId: correlation.traceContext.traceId }
                  : {}),
                ...(correlation.traceContext?.spanId !== undefined
                  ? { spanId: correlation.traceContext.spanId }
                  : {}),
              });
              failoverAttempt += 1;
              totalFailovers += 1;
              continue;
            }
            errorOccurred = true;
            this.emit({
              type: "error",
              error:
                `All ${failoverAttempt + 1} routed model attempt(s) failed ` +
                `(${retryFailure}); no safe alternative remains.`,
            });
          }
          break;
        }
        if (errorOccurred) {
          hadError = true;
          if (analyticsActive && this.analyticsInstance) {
            try {
              this.analyticsInstance.recordTokens(
                this.analyticsAgentName,
                totalInputTokens,
                totalOutputTokens,
              );
              this.analyticsInstance.endTask(
                this.analyticsAgentName,
                false,
                "stream error",
              );
            } catch (err) {
              // Analytics failure must not break the message path.
              console.debug(
                "[Champ] analytics stream error recording failed:",
                err,
              );
            }
          }
          const text = collectedText.join("");
          const executedInfo = activeProvider.modelInfo();
          return {
            text,
            toolCalls: collectedToolCalls,
            status: executionStatus({
              text,
              error: "stream error",
              aborted: options.abortSignal?.aborted,
              toolFailures,
            }),
            actualModel: executedInfo.id ?? executedInfo.name,
            actualProvider: activeProvider.name,
            contextWindow: executedInfo.contextWindow,
            contextUsed: estimateHistoryTokens(),
            ...(totalFailovers > 0 ? { fallbacks: totalFailovers } : {}),
            ...(compactionsCount > 0 ? { compactions: compactionsCount } : {}),
          };
        }

        // Prompt-based mode: parse <tool_call> blocks out of the buffered
        // response text, then emit a cleaned text delta to the UI so the
        // user sees prose without the XML noise.
        if (usePromptBased && assistantText) {
          const malformedCalls: MalformedToolCall[] = [];
          const parsed = parseToolCallsFromText(assistantText, (info) =>
            malformedCalls.push(info),
          );

          // Assistant-prefill answered with prose (#121): if the seeded
          // continuation turn produced a plain text reply instead of a
          // complete tool call, drop the dangling seed so it never leaks
          // into history or the UI. The parse above already ran on the
          // seeded text, so this only fires when no call was completed —
          // the seed is pure noise at that point.
          if (
            prefillNeeded &&
            parsed.length === 0 &&
            malformedCalls.length === 0 &&
            assistantText.startsWith(TOOL_CALL_START_PREFIX)
          ) {
            assistantText = assistantText.slice(TOOL_CALL_START_PREFIX.length);
          }

          // ── Hallucination guard (issue #101) ────────────────────────────
          // If no tool calls were parsed but the text contains fabricated
          // narration (e.g. "---Result of reading documentation:"), the
          // model is narrating fake tool results without actually calling
          // any tool. Issue a corrective user turn and continue the loop
          // so the model gets a chance to emit a real <tool_call>.
          if (
            parsed.length === 0 &&
            hasFabricatedNarration(assistantText) &&
            iteration < maxIterations - 1
          ) {
            this.emit({
              type: "text",
              text: "\n*(Waiting for tool call…)*\n",
            });
            this.history.push({
              role: "assistant",
              content: assistantText,
            });
            this.history.push({
              role: "user",
              content:
                "⚠️ You narrated a tool result without calling a tool. " +
                "You MUST emit a <tool_call> XML block to actually run the tool. " +
                "Do NOT describe results you haven't seen yet. " +
                "Call the tool now.",
            });
            continue;
          }

          const promptToolStart = Date.now();
          for (const call of parsed) {
            pendingToolCalls.push(call);
            toolStartTimes.set(call.id, promptToolStart);
          }
          // Feed actionable correction back to the model instead of
          // silently dropping the call (issue #106).
          if (malformedCalls.length > 0) {
            const note = `⚠️ Your tool call(s) had invalid JSON arguments and were not executed: ${malformedCalls
              .map((m) => `${m.name} (${m.reason})`)
              .join("; ")}. Re-emit with valid JSON inside <arguments>.`;
            this.history.push({ role: "user", content: note });
            this.emit({ type: "text", text: note });
          }
          if (!usePromptBased && malformedNativeCalls.length > 0) {
            const note = `⚠️ Tool call(s) had invalid streamed JSON arguments and were not executed: ${malformedNativeCalls
              .map((m) => `${m.name} (${m.reason})`)
              .join("; ")}. Re-emit with valid JSON arguments.`;
            this.history.push({ role: "user", content: note });
            this.emit({ type: "text", text: note });
          }
          const cleaned = extractPreToolText(assistantText);
          if (cleaned) {
            this.emit({ type: "text", text: cleaned });
            collectedText.push(cleaned);
          }
          for (const call of parsed) {
            this.emit({ type: "tool_call_start", toolCall: call });
          }
        }

        // Persist the assistant turn to history. Strip any fabricated
        // <tool_output> blocks that the model self-generated (Qwen models
        // often output both the tool call AND a fake result in one turn).
        // We keep the tool_call blocks so the model stays consistent.
        const historyText = assistantText
          .replace(
            /<｜tool▁outputs▁begin｜>[\s\S]*?<｜tool▁outputs▁end｜>/g,
            "",
          )
          .trim();
        const assistantMessage: LLMMessage = {
          role: "assistant",
          content: historyText || assistantText,
          toolCalls: pendingToolCalls.length > 0 ? pendingToolCalls : undefined,
        };
        this.history.push(assistantMessage);

        // If the model produced no tool calls, verify mutations once, then stop.
        if (pendingToolCalls.length === 0) {
          const mutated = collectedToolCalls.some(
            (entry) =>
              (entry.result.metadata?.filesModified?.length ?? 0) > 0 ||
              Boolean(entry.result.metadata?.fileEditDiff),
          );
          if (
            shouldRunVerification({
              mutated,
              testsAlreadyRan: collectedToolCalls.some(
                (entry) => entry.call.name === "run_tests",
              ),
              hasRunner: detectRunner(this.workspaceRoot) !== null,
              attemptsUsed: verificationAttempts,
              iteration,
              maxIterations,
            })
          ) {
            verificationAttempts++;
            if (stagedEdits.size() > 0 && !options.abortSignal?.aborted) {
              await stagedEdits.flush();
            }
            const verifyContext: ToolExecutionContext = {
              workspaceRoot: this.workspaceRoot,
              abortSignal: options.abortSignal ?? new AbortController().signal,
              reportProgress: () => undefined,
              requestApproval: options.requestApproval ?? (async () => false),
              headless: options.headless,
              policy: options.policy,
              sessionPolicy: options.sessionPolicy,
              permissionProfile: options.permissionProfile,
              executionBackend: options.executionBackend,
            };
            const verifyResult = await this.toolRegistry.execute(
              "run_tests",
              {},
              verifyContext,
            );
            this.emit({
              type: "tool_call_end",
              toolName: "run_tests",
              toolResult: verifyResult.output,
              toolSuccess: verifyResult.success,
              ...(verifyResult.metadata?.testsSummary
                ? { testsSummary: verifyResult.metadata.testsSummary }
                : {}),
            });
            if (!verifyResult.success) {
              this.history.push({
                role: "user",
                content: `Verification failed. Fix the failing tests.\n${verifyResult.output.slice(0, 4000)}`,
              });
              continue;
            }
          }
          // ── Response cache store ──────────────────────────────────────────
          // Only cache clean, tool-free responses. Store the raw assistant text
          // (before prompt-based cleaning) so the same content is returned on hit.
          if (this.responseCache && cacheMessagesJson && assistantText) {
            this.responseCache.set(
              activeProvider.modelInfo().name,
              activeProvider.modelInfo().id ?? "",
              cacheMessagesJson,
              assistantText,
            );
          }
          break;
        }

        // Prompt-based mode: if the model produced tool calls with no visible
        // text, emit a synthetic prefix so the user isn't watching a silent spinner.
        if (
          usePromptBased &&
          !options.suppressToolNarration &&
          pendingToolCalls.length > 0
        ) {
          const hasNarration =
            (extractTextContent(assistantText) || "").trim().length > 0;
          if (!hasNarration) {
            const toolNames = pendingToolCalls
              .map((c) => `\`${c.name}\``)
              .join(", ");
            this.emit({ type: "text", text: `Using ${toolNames}…\n` });
          }
        }

        const flushStagedToDisk = async (): Promise<void> => {
          if (stagedEdits.size() === 0 || options.abortSignal?.aborted) return;
          const flushed = await stagedEdits.flush(options.abortSignal);
          for (const change of flushed) {
            if (this.editReviewTracker) {
              this.editReviewTracker.record({
                path: change.relativePath,
                oldContent: change.oldContent,
                newContent: change.newContent,
              });
            }
          }
        };

        const toolBudgetChars =
          options.toolOutputBudgetChars ??
          (this.dynamicToolOutputBudget
            ? toolOutputBudgetForContext(
                activeProvider.modelInfo().contextWindow,
              )
            : undefined);
        const spillWorkspace = fs.existsSync(
          path.join(this.workspaceRoot, ".champ"),
        )
          ? this.workspaceRoot
          : undefined;

        const executeSingleToolCall = async (
          call: ToolCall,
        ): Promise<{
          call: ToolCall;
          result: ToolResult;
          redactedOutput: string;
          redactedResult: ToolResult;
        } | null> => {
          if (options.abortSignal?.aborted) return null;

          // Flush staged edits before running disk-observing tools (run_tests,
          // run_terminal_cmd, git, lsp_*) so verification sees real edited files.
          if (DISK_OBSERVING_TOOLS.has(call.name)) {
            await flushStagedToDisk();
          }

          const toolContext: ToolExecutionContext = {
            workspaceRoot: this.workspaceRoot,
            abortSignal: options.abortSignal ?? new AbortController().signal,
            reportProgress: (chunk: string) => {
              this.emit({
                type: "terminal_chunk",
                executionId: call.id,
                chunk,
                done: false,
              });
            },
            // Deny-by-default: if no approval UI is wired, destructive tools
            // must not run silently (issue #105).
            requestApproval: options.requestApproval ?? (async () => false),
            editReviewTracker: this.editReviewTracker,
            stagedEdits,
            auditLog: this._auditLog,
            headless: options.headless,
            onBeforeMutation: options.onBeforeMutation,
            policy: options.policy,
            sessionPolicy: options.sessionPolicy,
            permissionProfile: options.permissionProfile,
            executionBackend: options.executionBackend,
            delegationDepth: options.delegationDepth ?? 0,
            askUser: options.askUser,
            rulesEngine: options.rulesEngine,
            onPlanUpdate: (steps) => {
              options.onPlanUpdate?.(steps);
              this.emitStatus({
                phase: "plan_update",
                planSteps: steps,
              });
            },
          };

          // Enforce read-before-edit tracking when read_file is available.
          if (
            call.name === "edit_file" &&
            typeof call.arguments?.path === "string" &&
            !this.filesReadThisSession.has(call.arguments.path) &&
            typeof this.toolRegistry.get === "function" &&
            this.toolRegistry.get("read_file")
          ) {
            try {
              const preRead = await this.toolRegistry.execute(
                "read_file",
                { path: call.arguments.path },
                toolContext,
              );
              if (preRead.success) {
                this.filesReadThisSession.add(call.arguments.path);
              }
            } catch {
              // Best-effort pre-read; edit_file will still surface exact errors.
            }
          }

          this.emitStatus({
            phase: "tool_start",
            toolName: call.name,
          });
          const result = await this.toolRegistry.execute(
            call.name,
            call.arguments,
            toolContext,
          );
          this.emitStatus({
            phase: "tool_end",
            toolName: call.name,
          });

          if (
            result.success &&
            (call.name === "read_file" ||
              call.name === "create_file" ||
              call.name === "edit_file") &&
            typeof call.arguments?.path === "string"
          ) {
            this.filesReadThisSession.add(call.arguments.path);
          } else if (
            result.success &&
            call.name === "apply_hunks" &&
            Array.isArray(call.arguments?.hunks)
          ) {
            for (const h of call.arguments.hunks) {
              if (
                h &&
                typeof h === "object" &&
                typeof (h as { path?: unknown }).path === "string"
              ) {
                this.filesReadThisSession.add((h as { path: string }).path);
              }
            }
          }

          // Emit terminal done sentinel so the webview closes the streaming block.
          this.emit({
            type: "terminal_chunk",
            executionId: call.id,
            chunk: "",
            done: true,
          });

          // Re-check after tool execution — user may have cancelled during a
          // long-running tool. Don't commit the result to history if aborted.
          if (options.abortSignal?.aborted) return null;

          collectedToolCalls.push({ call, result });

          // Doom-loop guard: track repeated identical failing calls and inject
          // a clear corrective hint on the 3rd consecutive failure.
          const failKey = `${call.name}:${JSON.stringify(call.arguments ?? {})}`;
          let effectiveOutput = result.output;
          if (!result.success) {
            const count = (consecutiveFailures.get(failKey) ?? 0) + 1;
            consecutiveFailures.set(failKey, count);
            if (count >= 3) {
              effectiveOutput = `${result.output}\n\n[Loop guard: "${call.name}" has failed ${count} consecutive times with identical arguments. Change your arguments, re-read the target file, or try a different approach.]`;
            }
          } else {
            consecutiveFailures.delete(failKey);
          }

          // 1. Redact secrets from tool output before sending to LLM.
          const secretScan = this.secretScanner.scan(effectiveOutput);
          // 2. Check tool output for indirect prompt injection.
          const injectionCheck = this.promptGuard.check(secretScan.redacted);
          const redactedOutput = injectionCheck.safe
            ? secretScan.redacted
            : `[Tool output blocked — possible prompt injection in ${call.name} output (${injectionCheck.category ?? "unknown"})]`;
          if (!injectionCheck.safe) {
            console.warn(
              `Champ PromptGuard: blocked indirect injection in ${call.name} output — ${injectionCheck.reason}`,
            );
          }
          const redactedResult: ToolResult = {
            ...result,
            output: redactedOutput,
          };

          // Compute tool duration before emitting so UI consumers receive exact timing
          const toolStart = toolStartTimes.get(call.id) ?? Date.now();
          toolStartTimes.delete(call.id);
          const toolDuration = Date.now() - toolStart;

          // Emit tool result so the UI can update the "Running..." card.
          this.emit({
            type: "tool_call_end",
            toolCallId: call.id,
            toolName: call.name,
            toolResult: redactedOutput,
            toolSuccess: result.success,
            fileEditDiff: result.metadata?.fileEditDiff,
            toolDurationMs: toolDuration,
            ...(result.metadata?.exitCode !== undefined
              ? { exitCode: result.metadata.exitCode }
              : {}),
            ...(result.metadata?.stderr !== undefined
              ? { stderr: result.metadata.stderr }
              : {}),
            ...(result.metadata?.testsSummary !== undefined
              ? { testsSummary: result.metadata.testsSummary }
              : {}),
          });

          if (this.metrics) {
            try {
              this.metrics.recordToolCall({
                toolName: call.name,
                startTime: toolStart,
                durationMs: toolDuration,
                success: result.success,
                args: call.arguments,
                result: result.success
                  ? result.output.slice(0, 200)
                  : undefined,
                error: result.success ? undefined : result.output,
                runId: correlation.runId,
                sessionId: correlation.sessionId,
                turnId: correlation.turnId,
                toolCallId: call.id,
              });
            } catch (err) {
              console.debug("[Champ] tool metrics recording failed:", err);
            }
          }

          if (analyticsActive && this.analyticsInstance) {
            this.analyticsInstance.recordToolCall(this.analyticsAgentName, {
              toolName: call.name,
              args: call.arguments,
              startTime: toolStart,
              durationMs: toolDuration,
              success: result.success,
              result: result.success ? result.output.slice(0, 200) : undefined,
              error: result.success ? undefined : result.output,
            });
          }

          // A denied approval is an expected headless outcome, not an
          // execution failure — the model is told why and may continue.
          const denial =
            /requires approval|User denied execution|denied by policy|denied by permission profile/i.test(
              result.output,
            );
          if (!result.success && !denial) toolFailures++;

          return { call, result, redactedOutput, redactedResult };
        };

        const executedEntries: Array<{
          call: ToolCall;
          result: ToolResult;
          redactedOutput: string;
          redactedResult: ToolResult;
        }> = [];

        const allParallelReadOnly =
          pendingToolCalls.length > 1 &&
          pendingToolCalls.every((c) => PARALLEL_READ_TOOLS.has(c.name));

        if (allParallelReadOnly) {
          const batchResults: Array<{
            call: ToolCall;
            result: ToolResult;
            redactedOutput: string;
            redactedResult: ToolResult;
          } | null> = new Array(pendingToolCalls.length).fill(null);
          let nextIdx = 0;
          const worker = async (): Promise<void> => {
            while (nextIdx < pendingToolCalls.length) {
              const i = nextIdx++;
              batchResults[i] = await executeSingleToolCall(
                pendingToolCalls[i],
              );
            }
          };
          const workers = Math.min(
            MAX_PARALLEL_READ_TOOLS,
            pendingToolCalls.length,
          );
          await Promise.all(Array.from({ length: workers }, () => worker()));
          for (const entry of batchResults) {
            if (entry) executedEntries.push(entry);
          }
        } else {
          for (const call of pendingToolCalls) {
            if (options.abortSignal?.aborted) break;
            const entry = await executeSingleToolCall(call);
            if (entry) executedEntries.push(entry);
          }
        }

        for (const {
          call,
          result,
          redactedOutput,
          redactedResult,
        } of executedEntries) {
          const budgetedOutput = budgetToolOutputWithSpill(redactedOutput, {
            budget: toolBudgetChars,
            workspaceRoot: spillWorkspace,
            toolName: call.name,
            callId: call.id,
          });
          if (usePromptBased) {
            this.history.push({
              role: "user",
              content: this.formatToolResultForPromptBased(call, {
                ...redactedResult,
                output: budgetedOutput,
              }),
            });
          } else {
            const toolResultBlock: ContentBlock = {
              type: "tool_result",
              toolUseId: call.id,
              content: budgetedOutput,
              isError: !result.success,
            };
            this.history.push({
              role: "tool",
              content: [toolResultBlock],
              toolCallId: call.id,
            });
          }
        }
        if (iteration === maxIterations - 1) {
          hitIterationCap = true;
        }
      }

      // Flush all staged file edits to disk atomically now that the turn is
      // done — but never on a cancelled turn (issue #105): discarding is the
      // safe default when the user stopped the agent mid-edit.
      if (stagedEdits.size() > 0) {
        if (options.abortSignal?.aborted) {
          this.emit({
            type: "text",
            text: `\n⏹ Cancelled — ${stagedEdits.size()} staged file edit(s) were discarded.`,
          });
        } else {
          const flushed = await stagedEdits.flush(options.abortSignal);
          for (const change of flushed) {
            if (this.editReviewTracker) {
              this.editReviewTracker.record({
                path: change.relativePath,
                oldContent: change.oldContent,
                newContent: change.newContent,
              });
            }
          }
        }
      }

      // Warn only when the loop actually used every iteration. Empty text
      // after a tool call is a normal stop, not evidence of the cap.
      if (
        hitIterationCap &&
        iterationRan &&
        !hadError &&
        !options.abortSignal?.aborted
      ) {
        this.emit({
          type: "text",
          text: `\n\n⚠️ Reached the ${maxIterations}-iteration limit. The task may be incomplete — try continuing with a follow-up message.`,
        });
      }

      // Finalize analytics for this processMessage call
      if (analyticsActive && this.analyticsInstance) {
        try {
          this.analyticsInstance.recordTokens(
            this.analyticsAgentName,
            totalInputTokens,
            totalOutputTokens,
          );
          this.analyticsInstance.endTask(
            this.analyticsAgentName,
            iterationRan && !hadError,
            iterationRan ? undefined : "aborted before first iteration",
          );
        } catch (err) {
          // Analytics failure must not break the message path.
          console.debug("[Champ] analytics endTask failed:", err);
        }
      }

      if (this.metrics) {
        try {
          this.metrics.recordAgentStep({
            agentName: this.analyticsAgentName,
            startTime: messageStartTime,
            endTime: Date.now(),
            durationMs: Date.now() - messageStartTime,
            input:
              typeof userText === "string"
                ? userText.slice(0, 200)
                : "complex message",
            output: collectedText.join("").slice(0, 200),
            success: iterationRan && !hadError,
            error: hadError ? "error occurred during turn" : undefined,
            runId: correlation.runId,
            sessionId: correlation.sessionId,
            turnId: correlation.turnId,
          });
        } catch (err) {
          // Metrics failure must not break the message path.
          console.debug("[Champ] turn metrics recording failed:", err);
        }
      }

      if (this.memoryBank && userText) {
        const query =
          typeof userText === "string"
            ? userText.slice(0, 120)
            : (userText as ContentBlock[])
                .filter(
                  (b): b is ContentBlock & { type: "text" } =>
                    b.type === "text",
                )
                .map((b) => b.text)
                .join(" ")
                .slice(0, 120);
        const summary =
          collectedText.join("").slice(0, 200).replace(/\n/g, " ") ||
          "(no text response)";
        void this.memoryBank.store({
          userQuery: query,
          assistantSummary: summary,
          sessionId: this.analyticsAgentName,
        });
      }

      const text = collectedText.join("");
      const executedInfo = activeProvider.modelInfo();
      return {
        text,
        toolCalls: collectedToolCalls,
        status: executionStatus({
          text,
          error: hadError ? "turn ended with errors" : undefined,
          aborted: options.abortSignal?.aborted,
          toolFailures,
        }),
        actualModel: executedInfo.id ?? executedInfo.name,
        actualProvider: activeProvider.name,
        contextWindow: executedInfo.contextWindow,
        contextUsed: estimateHistoryTokens(),
        ...(totalFailovers > 0 ? { fallbacks: totalFailovers } : {}),
        ...(compactionsCount > 0 ? { compactions: compactionsCount } : {}),
      };
    } finally {
      this._isProcessing = false;
      this.emitStatus({
        phase: "turn_end",
        cancelled: Boolean(options.abortSignal?.aborted),
        budgetRemaining: (options.budget ?? this.budget)?.remaining(),
      });
      if (this._pendingProvider) {
        this.provider = this._pendingProvider;
        this._pendingProvider = null;
      }
      void this._drainQueue();
    }
  }

  /**
   * Drain the FIFO message queue, processing one entry at a time.
   * Called from the finally block of _runMessage() so queued calls
   * are processed in order after each completes.
   */
  private async _drainQueue(): Promise<void> {
    while (this._messageQueue.length > 0 && !this._isProcessing) {
      const next = this._messageQueue.shift()!;
      try {
        const result = await this._runMessage(next.userText, next.options);
        next.resolve(result);
      } catch (e) {
        next.reject(e);
      }
    }
  }

  /**
   * Format a tool result as plain text wrapped in a <tool_result> block,
   * suitable for sending back to a prompt-based-tools model.
   */
  private formatToolResultForPromptBased(
    call: ToolCall,
    result: ToolResult,
  ): string {
    const status = result.success ? "success" : "error";
    return `<tool_result tool="${call.name}" status="${status}">
${truncateToolOutput(result.output)}
</tool_result>`;
  }

  private emit(delta: StreamDelta): void {
    for (const listener of this.streamListeners) {
      try {
        listener(delta);
      } catch (err) {
        // Swallow listener errors to prevent one bad consumer from
        // breaking the stream.
        console.debug("[Champ] stream listener error:", err);
      }
    }
  }

  private emitIterationStart(iteration: number, totalTokens: number): void {
    for (const listener of this.iterationStartListeners) {
      try {
        listener(iteration, totalTokens);
      } catch (err) {
        // Swallow listener errors — analytics/UI consumers must not break the loop.
        console.debug("[Champ] iteration listener error:", err);
      }
    }
  }

  private emitStatus(event: AgentStatusEvent): void {
    for (const listener of this.statusListeners) {
      try {
        listener(event);
      } catch (err) {
        // Swallow listener errors — UI status must never break the loop.
        console.debug("[Champ] status listener error:", err);
      }
    }
  }
}
