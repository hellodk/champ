/**
 * Champ extension entry point.
 *
 * Activation philosophy: never crash. Even if the configured LLM
 * provider fails to load (missing API key, unreachable server, bad
 * config), the chat view, commands, and status bar are always
 * registered so the user has a working UI to fix the problem from.
 *
 * Provider failures are reported via:
 *   - the chat panel itself (red error bubble)
 *   - the status bar item (shows "Champ: error" with hover details)
 *   - a one-time toast on activation
 */
import * as vscode from "vscode";
import * as path from "path";
import * as os from "os";
import { ProviderRegistry } from "./providers/registry";
import { ProviderFactory } from "./providers/factory";
import { RulesEngine } from "./rules/rules-engine";
import {
  CheckpointManager,
  assertComplete,
} from "./checkpoints/checkpoint-manager";
import { ToolRegistry } from "./tools/registry";
import { readFileTool } from "./tools/read-file";
import { editFileTool } from "./tools/edit-file";
import { applyHunksTool } from "./tools/apply-hunks";
import { createFileTool } from "./tools/create-file";
import { deleteFileTool } from "./tools/delete-file";
import { listDirectoryTool } from "./tools/list-directory";
import { runTerminalTool } from "./tools/run-terminal";
import { grepSearchTool } from "./tools/grep-search";
import { fileSearchTool } from "./tools/file-search";
import { createFetchUrlTool } from "./tools/fetch-url";
import { runTestsTool } from "./tools/run-tests";
import { browserTool, closeBrowser } from "./tools/browser";
import { createWebSearchTool } from "./tools/web-search";
import { WebSourceRegistry } from "./tools/web-sources";
import { AgentController, type AgentMode } from "./agent/agent-controller";
import { ChatViewProvider } from "./ui/chat-view-provider";
import { ChampInlineCompletionProvider } from "./completion/inline-provider";
import { MetricsCollector } from "./observability/metrics-collector";
import { ChunkingService } from "./indexing/chunking-service";
import { RepoMapBuilder } from "./indexing/repo-map-builder";
import { ContextResolver } from "./agent/context-resolver";
import { buildProbeUrl } from "./utils/probe-url";
import { resilientFetch } from "./providers/http-resilience";
import { runWizard } from "./config/setup-wizard";
import { SharedCredentialStore } from "./config/credential-store";
import { EndpointRegistry } from "./config/endpoint-registry";
import { createCanonicalRouteSource } from "./config/canonical-route-source";
import {
  modelEvidenceSummary,
  runtimeStatusSummary,
} from "./config/model-display";
import { selectActiveModel } from "./config/active-model";
import { discoverModels, testEndpoint } from "./config/model-discovery";
import {
  ModelSelectionService,
  readWorkspaceProviderRef,
} from "./config/model-selection";
import {
  catalogEntry,
  legacySecretIdForProvider,
  PROVIDER_CATALOG,
} from "./config/provider-catalog";
import type { ModelTarget, ProviderKind } from "./config/provider-model";
import type { RouteTask } from "./config/model-router";
import { EndpointRepository } from "./config/provider-repository";
import {
  ConfigLoader,
  resolveLayered,
  type ChampConfig,
} from "./config/config-loader";
import { ConfigWatcher } from "./config/config-watcher";
import { SkillRegistry } from "./skills/skill-registry";
import { SkillLoader } from "./skills/skill-loader";
import { VariableResolver } from "./skills/variable-resolver";
import { BUILT_IN_SKILL_TEXTS } from "./skills/built-in";
import type { LLMProvider, StreamDelta } from "./providers/types";
import type { AvailableProviderModel, WorkflowHistoryRun } from "./ui/messages";
import { SAMPLE_CONFIGS } from "./config/sample-configs";
import { estimateCost } from "./config/token-cost";
import { BudgetEnforcer, quoteCost } from "./config/budget";
import { FileBudgetLedger } from "./config/budget-ledger";
import { createPolicyEngine } from "./policy/engine";
import { parseOptionalPermissionProfile } from "./policy/profiles";
import { normalizeConfiguredMaxIterations } from "./agent/max-iterations";
import {
  FIRST_RUN_COMPLETE_KEY,
  ONBOARDING_DISMISSED_KEY,
  isFirstRunRequired,
} from "./config/first-run-keys";
import { AgentManager } from "./agent-manager/agent-manager";
import { SessionStore } from "./agent-manager/session-store";
import { SmartRouter } from "./providers/smart-router";
import { ResponseCache } from "./providers/response-cache";
import { generateDiagramTool } from "./tools/generate-diagram";
import { generateDocTool } from "./tools/generate-doc";
import { remoteRunTerminalTool } from "./tools/remote-run-terminal";
import { createCodebaseSearchTool } from "./tools/codebase-search";
import { gitTool } from "./tools/git-tool";
import { createDelegateTaskTool } from "./tools/delegate-task";
// Lazy-loaded: IndexingService, MultiAgentRunner (dynamic import() in handlers)
import type { IndexingService } from "./indexing/indexing-service";
import { executeIndexWorkspaceCommand } from "./indexing/index-workspace-command";
import type { IWorkflowRunner } from "./agent/workflow-runner";
import { AgentLoader } from "./agent/agent-loader";
import {
  CustomAgent,
  type CustomAgentDefinition,
} from "./agent/agents/custom-agent";
import { AgentAnalytics } from "./observability/agent-analytics";
import type { AgentRunReport } from "./agent-manager/types";
import {
  AnalyticsExporter,
  type TelemetryEvent,
} from "./telemetry/analytics-exporter";
import { MCPClientManager } from "./mcp/mcp-client";
import { executeMcpSampling } from "./mcp/mcp-sampling";
import { McpRegistry } from "./mcp/mcp-registry";
import { McpAnalytics } from "./mcp/mcp-analytics";
import { TriggerManager } from "./agent/trigger-manager";
import { MemoryBank } from "./memory/memory-bank";
import { GlobalMemoryBank } from "./memory/global-memory-bank";
import { WorkflowStore, type WorkflowRun } from "./ui/workflow-store";
import { TeamRunStore, persistRejectedTeamRun } from "./ui/team-run-store";
import { WorkflowSession } from "./ui/workflow-session";
import { WorkflowPanel } from "./ui/workflow-panel";
import { applyHunks, splitIntoHunks } from "./utils/diff-utils";
import { TeamLoader } from "./agent/team-loader";
import { TeamRunner, type PauseSignal } from "./agent/team-runner";
import { TeamPanel } from "./ui/team-panel";
import { TeamBuilderPanel } from "./ui/team-builder-panel";
import { RulesEditorPanel } from "./ui/rules-editor-panel";
import {
  McpMarketplaceClient,
  buildMcpServerConfig,
  upsertMcpServer,
} from "./marketplace/mcp-marketplace-client";
import { DiffOverlayController } from "./ui/diff-overlay-controller";
import { CircuitBreaker } from "./providers/circuit-breaker";
import { FallbackProvider } from "./providers/fallback-provider";
import { RateLimitedProvider } from "./providers/rate-limited-provider";
import {
  resolveActiveRelativeFile,
  resolveActiveWorkspaceFolder,
} from "./extension-utils";
import { AuditLog } from "./observability/audit-log";
import { probeExecutionStatus } from "./observability/operational-status";
import { ChampServer } from "./server/champ-server";
import { ActivationContext } from "./application";

/**
 * Module-level singletons. Held so the deactivate() hook can dispose
 * them cleanly.
 */
let activationContext: ActivationContext | undefined;

export function getActivationContext(): ActivationContext | undefined {
  return activationContext;
}

let providerRegistry: ProviderRegistry | undefined;
let chatViewProvider: ChatViewProvider | undefined;
let metrics: MetricsCollector | undefined;
let statusBarItem: vscode.StatusBarItem | undefined;
let agentManager: AgentManager | undefined;
let sessionStore: SessionStore | undefined;
let auditLog: AuditLog | undefined;
let smartRouter: SmartRouter | undefined;
let cachedYamlConfig: import("./config/config-loader").ChampConfig | null =
  null;
let lastAnalyticsReport: AgentRunReport | null = null;
let analyticsExporter: AnalyticsExporter | undefined;
let sessionAnalytics: AgentAnalytics | undefined;
let analyticsChannel: vscode.OutputChannel | undefined;
let saveActiveTimeout: ReturnType<typeof setTimeout> | null = null;
let indexingService: IndexingService | undefined;
/** Generation counter to prevent orphaned IndexingService from stale onChange callbacks. */
let indexingGeneration = 0;
/** The incremental file watcher only needs to be registered once per session. */
let indexingFileWatcherRegistered = false;

/**
 * Watch the workspace for file changes and keep the semantic index fresh:
 * created/changed text files are re-chunked + re-embedded incrementally,
 * deleted files have their chunks removed. Events are debounced (500ms)
 * so save bursts and formatting tools coalesce into one update per file.
 * Registered once; reads the live `indexingService` so it survives router
 * rediscovery recreating the service.
 */
function registerIndexingFileWatcher(
  context: vscode.ExtensionContext,
  root: string,
  isIndexable: (filePath: string) => boolean,
): void {
  if (indexingFileWatcherRegistered) return;
  indexingFileWatcherRegistered = true;

  const pending = new Map<string, "reindex" | "delete">();
  let flushTimer: ReturnType<typeof setTimeout> | undefined;
  const flush = () => {
    flushTimer = undefined;
    const svc = indexingService;
    if (!svc) return;
    for (const [fsPath, op] of pending) {
      pending.delete(fsPath);
      try {
        if (op === "delete") void svc.deleteByFile(fsPath);
        else void svc.reindexFile(fsPath);
      } catch {
        // Index freshness is best-effort — never surface watcher errors.
      }
    }
  };
  const schedule = (fsPath: string, op: "reindex" | "delete") => {
    // Last op wins — a create followed by a delete before flush nets delete.
    pending.set(fsPath, op);
    if (flushTimer) clearTimeout(flushTimer);
    flushTimer = setTimeout(flush, 500);
  };

  const watcher = vscode.workspace.createFileSystemWatcher("**/*");
  const track = (uri: vscode.Uri, op: "reindex" | "delete") => {
    if (!uri.fsPath.startsWith(root)) return;
    if (!isIndexable(uri.fsPath)) return;
    schedule(uri.fsPath, op);
  };
  watcher.onDidCreate((uri) => track(uri, "reindex"));
  watcher.onDidChange((uri) => track(uri, "reindex"));
  watcher.onDidDelete((uri) => track(uri, "delete"));
  context.subscriptions.push(watcher);
}
/** Live reference to the agent controller, used by tools that delegate to sub-agents. */
const agentControllerRef: {
  current: import("./agent/agent-controller").AgentController | undefined;
} = {
  current: undefined,
};
let mcpRegistry: McpRegistry | undefined;
let mcpClientManager: MCPClientManager | undefined;
let persistentRunner: IWorkflowRunner | undefined;
let triggerManager: TriggerManager | undefined;
let activeWorkflowSession: WorkflowSession | undefined;
let teamRunner: TeamRunner | undefined;
let workflowStore: WorkflowStore | undefined;
let teamRunStore: TeamRunStore | undefined;
let teamLoader: TeamLoader | undefined;

// Track active run counts per team name for concurrent run titling.
const activeRunCounts = new Map<string, number>();

export function createTeamRunOptionsBuilder(
  policy: import("./policy/engine").PolicyEngine,
  audit: import("./observability/audit-log").AuditLog,
  onBeforeMutation?: (paths: string[]) => Promise<void>,
) {
  return function buildTeamRunOptions(
    base: Partial<import("./agent/team-runner").TeamRunOptions>,
  ): import("./agent/team-runner").TeamRunOptions {
    const cfg = vscode.workspace.getConfiguration("champ");
    const permissionProfile =
      cfg.get<import("./policy/profiles").PermissionProfile>(
        "permissionProfile",
      );

    const defaultApproval = async (
      description: string,
      agentId: string,
      preview?: { type: "diff" | "command"; content: string; label?: string },
    ): Promise<boolean> => {
      const yolo = cfg.get<boolean>("yoloMode", false);
      if (yolo) return true;
      const choice = await vscode.window.showInformationMessage(
        `[Team agent "${agentId}"] Approval required: ${description}`,
        preview?.content
          ? { modal: true, detail: preview.content.slice(0, 1500) }
          : { modal: true },
        "Approve",
        "Deny",
      );
      return choice === "Approve";
    };

    return {
      ...base,
      permissionProfile: base.permissionProfile ?? permissionProfile,
      requestApproval: base.requestApproval ?? defaultApproval,
      auditLog: base.auditLog ?? audit,
      executionContext: {
        policy,
        auditLog: base.auditLog ?? audit,
        onBeforeMutation,
        ...base.executionContext,
      },
    };
  };
}

export function estimateTeamCost(
  team: import("./agent/team-definition").TeamDefinition,
): {
  agentCount: number;
  estimatedTokens: number;
  estimatedCostUsd: string;
} {
  const AVG_INPUT_PER_AGENT = 2500;
  const AVG_OUTPUT_PER_AGENT = 500;
  const agentCount = team.agents.length;
  const estimatedTokens =
    agentCount * (AVG_INPUT_PER_AGENT + AVG_OUTPUT_PER_AGENT);

  let totalCost = 0;
  let hasUnknown = false;
  for (const agent of team.agents) {
    const rawModel = agent.model || team.defaults.model || "";
    const provider = rawModel.includes("/")
      ? rawModel.split("/")[0]
      : "anthropic";
    const model = rawModel.includes("/")
      ? rawModel.split("/").slice(1).join("/")
      : rawModel;
    const quote = quoteCost(
      provider,
      model,
      AVG_INPUT_PER_AGENT,
      AVG_OUTPUT_PER_AGENT,
    );
    if (quote.usd !== null && quote.known) {
      totalCost += quote.usd;
    } else {
      hasUnknown = true;
    }
  }
  const estimatedCostUsd = hasUnknown
    ? "unknown"
    : totalCost < 0.01
      ? "< $0.01"
      : `~$${totalCost.toFixed(2)}`;
  return { agentCount, estimatedTokens, estimatedCostUsd };
}

/**
 * Eagerly trigger the semantic index on extension activation so search is
 * ready before the user sends their first message.
 *
 * The function is intentionally fire-and-forget (called with `void`): a
 * failure here must never block the extension from activating.
 */
async function triggerAutoIndex(
  svc: IndexingService,
  config: import("./config/config-loader").ChampConfig,
  _context: vscode.ExtensionContext,
  bar: vscode.StatusBarItem | undefined,
  channel: vscode.OutputChannel | undefined,
): Promise<void> {
  try {
    bar?.tooltip && void 0; // no-op — we don't mutate the bar to keep UX clean
    channel?.appendLine("[Champ] Auto-indexing workspace on activation…");
    const stats = await svc.initialize();
    if (stats) {
      const msg =
        `[Champ] Auto-index complete: ${stats.chunksIndexed} chunks ` +
        `from ${stats.filesIndexed} files (${stats.embeddingModel})`;
      channel?.appendLine(msg);
      console.log(msg);
    }
  } catch (err) {
    const msg = `[Champ] Auto-index failed: ${err instanceof Error ? err.message : String(err)}`;
    channel?.appendLine(msg);
    console.warn(msg);
  }
  // suppress unused-variable warning — config reserved for future filtering
  void config;
}

export async function activate(
  context: vscode.ExtensionContext,
): Promise<void> {
  console.log("Champ extension activating...");

  const workspaceRoot =
    vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? process.cwd();

  activationContext = new ActivationContext({
    vsContext: context,
    workspaceRoot,
  });

  // ---- Singletons that don't depend on the provider ------------------
  providerRegistry = new ProviderRegistry();
  metrics = new MetricsCollector();
  teamRunner = new TeamRunner();
  activationContext.register("providerRegistry", providerRegistry);
  activationContext.register("metrics", metrics);
  activationContext.register("teamRunner", teamRunner);

  const factory = new ProviderFactory();
  const endpointRepository = new EndpointRepository();
  const endpointCredentials = new SharedCredentialStore(context.secrets);
  const endpointRegistry = new EndpointRegistry({
    repository: endpointRepository,
    credentials: endpointCredentials,
    discovery: { discoverModels, testEndpoint },
    now: () => new Date().toISOString(),
  });
  activationContext.register("endpointRegistry", endpointRegistry);

  const modelSelection = new ModelSelectionService(endpointRepository, (msg) =>
    console.warn(msg),
  );

  // ---- Tool registry --------------------------------------------------
  const toolRegistry = new ToolRegistry();
  activationContext.register("toolRegistry", toolRegistry);
  toolRegistry.register(readFileTool);
  toolRegistry.register(editFileTool);
  toolRegistry.register(applyHunksTool);
  toolRegistry.register(createFileTool);
  toolRegistry.register(deleteFileTool);
  toolRegistry.register(listDirectoryTool);
  toolRegistry.register(runTerminalTool);
  toolRegistry.register(grepSearchTool);
  toolRegistry.register(fileSearchTool);
  toolRegistry.register(generateDiagramTool);
  const webSources = new WebSourceRegistry();
  toolRegistry.register(createFetchUrlTool({ sources: webSources }));
  toolRegistry.register(runTestsTool);
  toolRegistry.register(generateDocTool);
  toolRegistry.register(browserTool);
  toolRegistry.register(
    createWebSearchTool(context.secrets, { sources: webSources }),
  );
  toolRegistry.register(remoteRunTerminalTool);
  // remoteEditFileTool is intentionally not registered until real SFTP
  // transport is implemented (currently a non-functional placeholder).
  toolRegistry.register(
    createCodebaseSearchTool(() => indexingService ?? null),
  );
  toolRegistry.register(gitTool);
  // delegate_task: spawn a scoped sub-agent via the live agent controller.
  const delegateMemoryStore = new Map<string, unknown>();
  const delegateMemory: import("./tools/delegate-task").SubAgentMemory = {
    set: (k, v) => delegateMemoryStore.set(k, v),
    get: (k) => delegateMemoryStore.get(k),
    subscribe: async () => ({ status: "timeout" as const }),
    hasChannel: () => false,
  };
  toolRegistry.register(
    createDelegateTaskTool(
      {
        processMessage: (messages, options) =>
          agentControllerRef.current!.processMessage(
            messages as string,
            options as never,
          ),
      },
      delegateMemory,
    ),
  );

  // ---- Tool execution middleware pipeline ---------------------------
  // Register audit logging as formal middleware in the tool execution pipeline
  // instead of runtime monkey-patching of toolRegistry.execute.
  toolRegistry.use(async (ctx, next) => {
    const details = `tool=${ctx.toolName} args=${JSON.stringify(ctx.args).slice(0, 200)}`;
    auditLog?.record(
      "tool_call",
      details,
      (ctx.context as { sessionId?: string }).sessionId,
    );
    return next();
  });

  // ---- Status bar item -----------------------------------------------
  statusBarItem = vscode.window.createStatusBarItem(
    vscode.StatusBarAlignment.Right,
    100,
  );
  statusBarItem.command = "champ.openSettings";
  statusBarItem.text = "$(loading~spin) Champ";
  statusBarItem.tooltip = "Champ — click to open settings";
  statusBarItem.show();
  context.subscriptions.push(statusBarItem);
  activationContext.register("statusBarItem", statusBarItem);

  analyticsChannel = vscode.window.createOutputChannel("Champ Analytics");
  context.subscriptions.push(analyticsChannel);
  const routingChannel = vscode.window.createOutputChannel("Champ Routing");
  context.subscriptions.push(routingChannel);

  // ---- Agent controller (created with a placeholder provider) --------
  // We use a stub provider until the real one loads. This way the chat
  // view, commands, and inline completion can register before any
  // network/SDK errors happen.
  // A malformed managed/user policy must stop activation, not silently
  // produce an empty policy layer. Project grants require workspace trust.
  const policyEngine = createPolicyEngine({
    workspace: workspaceRoot,
    workspaceTrusted: vscode.workspace.isTrusted,
  });

  // ---- Audit log (tamper-evident append-only log of all agent actions) ----
  auditLog = new AuditLog(workspaceRoot);
  activationContext.register("auditLog", auditLog);
  void auditLog.initialize().catch((err) => {
    console.warn("[Champ] AuditLog initialization failed:", err);
  });

  const rulesEngine = new RulesEngine(workspaceRoot ?? "");

  // Skip workspace-local memory bank if the workspace IS the home directory
  // — both banks would write to the same file and silently overwrite each other.
  const _homeDir = require("os").homedir() as string;
  const memoryBank =
    workspaceRoot && workspaceRoot !== _homeDir
      ? new MemoryBank(workspaceRoot)
      : null;

  const globalMemoryBank = new GlobalMemoryBank();

  const checkpointManager = workspaceRoot
    ? new CheckpointManager(
        workspaceRoot,
        path.join(workspaceRoot, ".champ", "checkpoints"),
      )
    : null;

  // Initialize checkpoint manager to load persisted checkpoints from disk
  void checkpointManager?.waitForLoad().catch((err: unknown) => {
    console.warn("[Champ] CheckpointManager initialization failed:", err);
  });

  const beforeTeamMutation = checkpointManager
    ? async (paths: string[]) => {
        const created = await checkpointManager.create(
          `auto: before team mutation (${new Date().toISOString()})`,
          paths,
        );
        assertComplete(created);
      }
    : undefined;

  const buildTeamRunOptions = createTeamRunOptionsBuilder(
    policyEngine,
    auditLog,
    beforeTeamMutation,
  );

  workflowStore = workspaceRoot ? new WorkflowStore(workspaceRoot) : undefined;
  teamRunStore = workspaceRoot ? new TeamRunStore(workspaceRoot) : undefined;
  teamLoader = workspaceRoot ? new TeamLoader(workspaceRoot) : undefined;
  if (workflowStore) activationContext.register("workflowStore", workflowStore);
  if (teamRunStore) activationContext.register("teamRunStore", teamRunStore);
  if (teamLoader) activationContext.register("teamLoader", teamLoader);

  const stubProvider = createStubProvider("not-configured");
  const inlineProviderRef: { current: LLMProvider } = { current: stubProvider };
  let lastProviderError: string | null = null; // Cache provider load error for webview-ready re-broadcast
  const agentController = new AgentController(
    stubProvider,
    toolRegistry,
    workspaceRoot,
  );
  agentControllerRef.current = agentController;

  const syncActiveRules = (target?: AgentController): void => {
    const currentFile = resolveActiveRelativeFile();
    const apply = (ctrl: AgentController): void => {
      const activeRules = rulesEngine.getActiveRules({
        mode: ctrl.getMode(),
        currentFile,
      });
      ctrl.setProjectRules(activeRules.map((r) => r.content).join("\n\n"));
    };
    if (target) {
      apply(target);
      return;
    }
    apply(agentController);
    agentManager?.listSessions(true).forEach((meta) => {
      const sess = agentManager!.getSession(meta.id);
      if (sess) apply(sess.controller);
    });
  };

  // ---- Response cache (TTL-based, opt-in per config) ------------------
  // 5-minute TTL; shared across the session. Cleared on new conversation.
  const responseCache = new ResponseCache(5);
  agentController.setResponseCache(responseCache);
  if (auditLog) agentController.setAuditLog(auditLog);

  // ---- Iteration progress reporting -----------------------------------
  // Update the status bar with live step count during long agent runs.
  // The listener is registered once and fires every time a new iteration
  // begins, allowing the user to see that the agent is still active.
  agentController.onIterationStart((iteration, totalTokens) => {
    // Update status bar with iteration info during long runs
    if (statusBarItem) {
      statusBarItem.text = `$(sync~spin) Champ: thinking (step ${iteration + 1})`;
    }
    void totalTokens; // available for future telemetry / cost display
  });

  // ---- Agent Manager (multi-session orchestrator) --------------------
  agentManager = new AgentManager(
    toolRegistry,
    workspaceRoot,
    () => inlineProviderRef?.current ?? stubProvider,
  );
  sessionStore = new SessionStore(
    path.join(workspaceRoot, ".champ", "sessions"),
  );
  activationContext.register("agentManager", agentManager);
  activationContext.register("sessionStore", sessionStore);

  // Session-scoped token accumulator and active budget ref — shared across
  // chat turns and MCP sampling so all LLM calls honor accounting & caps.
  let sessionInputTokens = 0;
  let sessionOutputTokens = 0;
  const activeBudgetRef: { current: BudgetEnforcer | undefined } = {
    current: undefined,
  };

  // ---- MCP (Model Context Protocol) server connections ----------------
  mcpClientManager = new MCPClientManager();
  mcpClientManager.analytics = new McpAnalytics();
  mcpRegistry = new McpRegistry(
    mcpClientManager,
    toolRegistry,
    context.secrets,
  );
  activationContext.register("mcpClientManager", mcpClientManager);
  activationContext.register("mcpRegistry", mcpRegistry);
  mcpRegistry.onStatusChange = () => broadcastMcpStatus();

  // Wire sampling support: MCP servers can request LLM completions from Champ.
  mcpClientManager.onSamplingRequest = async (
    serverName,
    messages,
    maxTokens,
  ) => {
    const provider = inlineProviderRef.current;
    return executeMcpSampling({
      provider,
      serverName,
      messages,
      maxTokens,
      budget: activeBudgetRef.current,
      metrics,
      auditLog,
      onUsage: (usage) => {
        sessionInputTokens += usage.inputTokens;
        sessionOutputTokens += usage.outputTokens;
        const activeProvider = provider?.name ?? "";
        const activeModel = provider?.config.model ?? "";
        const costUsd = estimateCost(
          activeProvider,
          activeModel,
          sessionInputTokens,
          sessionOutputTokens,
        );
        chatViewProvider?.broadcastSessionTokenUsage(
          sessionInputTokens,
          sessionOutputTokens,
          costUsd,
        );
        chatViewProvider?.syncBudgetOperationalStatus(
          sessionInputTokens,
          sessionOutputTokens,
          costUsd,
        );
      },
    });
  };

  // Tracks which cloud providers have an API key set. Updated by loadProvider()
  // so the model picker can show greyed-out entries for keyless providers.
  const cloudKeyStatus = new Map<string, boolean>([
    ["claude", false],
    ["openai", false],
    ["gemini", false],
  ]);
  const CLOUD_PROVIDERS = new Set(["claude", "openai", "gemini"]);

  /** Metadata for the exact endpoint/model targets shown in the picker. */
  type PickerModelMetadata = {
    contextWindow?: number;
    evidence?: string;
    status?: string;
    pinned?: boolean;
  };
  const modelMetadata = new Map<string, PickerModelMetadata>();

  async function refreshModelMetadata(): Promise<void> {
    const [doc, selection] = await Promise.all([
      endpointRegistry.readDocument(),
      endpointRegistry.getSelection().catch(() => undefined),
    ]);
    const next = new Map<string, PickerModelMetadata>();
    for (const endpoint of doc.endpoints) {
      for (const model of endpoint.models) {
        const target = { endpointId: endpoint.id, modelId: model.id };
        next.set(`${endpoint.name}/${model.id}`, {
          contextWindow:
            model.overrides?.contextWindow ??
            model.contextWindow ??
            endpoint.contextWindow,
          evidence: modelEvidenceSummary(model),
          status: runtimeStatusSummary(endpointRegistry.runtime, target),
          pinned:
            selection?.pinned?.endpointId === endpoint.id &&
            selection.pinned.modelId === model.id,
        });
      }
    }
    modelMetadata.clear();
    for (const [key, value] of next) modelMetadata.set(key, value);
  }

  void refreshModelMetadata();

  /** Build the model picker list, marking cloud models without keys as unavailable. */
  function buildModelList(
    discovered: import("./providers/smart-router").DiscoveredModel[],
  ): import("./ui/messages").AvailableProviderModel[] {
    return discovered
      .filter((m) => !m.capabilities.includes("embedding"))
      .map((m) => {
        const missingKey =
          CLOUD_PROVIDERS.has(m.providerName) &&
          !cloudKeyStatus.get(m.providerName);
        const detail = modelMetadata.get(`${m.providerName}/${m.id}`);
        return {
          providerName: m.providerName,
          modelName: m.id,
          label: [
            `${m.id} (${m.providerName})`,
            m.capabilities.join(","),
            detail?.pinned ? "pinned" : "smart",
            detail?.contextWindow
              ? `ctx=${detail.contextWindow}`
              : "ctx=unknown",
            `evidence=${detail?.evidence ?? "none"}`,
            `status=${detail?.status ?? "unknown"}`,
          ]
            .filter(Boolean)
            .join(" · "),
          evidence: detail?.evidence,
          contextWindow: detail?.contextWindow,
          status: detail?.status,
          pinned: detail?.pinned,
          unavailable: missingKey
            ? "API key not set — click to configure"
            : undefined,
        };
      });
  }

  // ---- Smart Router (multi-provider model discovery) ----------------
  smartRouter = new SmartRouter();
  activationContext.register("smartRouter", smartRouter);
  smartRouter.setTieBreak(cachedYamlConfig?.routing?.tieBreak ?? "model-id");
  // Register static catalogs for cloud providers that cannot be auto-discovered
  // via network scanning (they have no baseUrl to query). Without this the model
  // picker is empty for Claude/OpenAI/Gemini users and SmartRouter auto-routing
  // silently falls back to whatever local model happens to be available.
  smartRouter.registerStaticModels([
    // Claude (Anthropic) — updated when Anthropic releases new models
    {
      id: "claude-opus-4-7",
      providerName: "claude",
      providerType: "claude",
      capabilities: ["coding", "general", "instruct"],
      speed: "slow",
      contextWindow: 200000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
    {
      id: "claude-sonnet-4-6",
      providerName: "claude",
      providerType: "claude",
      capabilities: ["coding", "general", "instruct"],
      speed: "medium",
      contextWindow: 200000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
    {
      id: "claude-haiku-4-5",
      providerName: "claude",
      providerType: "claude",
      capabilities: ["general", "instruct"],
      speed: "fast",
      contextWindow: 200000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
    {
      id: "claude-sonnet-4-20250514",
      providerName: "claude",
      providerType: "claude",
      capabilities: ["coding", "general", "instruct"],
      speed: "medium",
      contextWindow: 200000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
    // OpenAI
    {
      id: "gpt-4o",
      providerName: "openai",
      providerType: "openai",
      capabilities: ["coding", "general", "instruct"],
      speed: "medium",
      contextWindow: 128000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
    {
      id: "gpt-4o-mini",
      providerName: "openai",
      providerType: "openai",
      capabilities: ["general", "instruct"],
      speed: "fast",
      contextWindow: 128000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
    {
      id: "o3-mini",
      providerName: "openai",
      providerType: "openai",
      capabilities: ["coding", "general", "instruct"],
      speed: "medium",
      contextWindow: 128000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
    {
      id: "o1",
      providerName: "openai",
      providerType: "openai",
      capabilities: ["coding", "general", "instruct"],
      speed: "slow",
      contextWindow: 200000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
    // Gemini (Google)
    {
      id: "gemini-2.5-pro",
      providerName: "gemini",
      providerType: "gemini",
      capabilities: ["coding", "general", "instruct"],
      speed: "medium",
      contextWindow: 1000000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
    {
      id: "gemini-2.0-flash",
      providerName: "gemini",
      providerType: "gemini",
      capabilities: ["general", "instruct"],
      speed: "fast",
      contextWindow: 1000000,
      sizeHint: "unknown",
      quantizationLevel: "",
      source: "static-cloud" as const,
    },
  ]);
  // Wire SmartRouter into AgentController and AgentManager for per-message
  // model selection (coding tasks → best coding model, ask/plan → chat model).
  agentController.setSmartRouter(smartRouter);
  agentController.setRoutingRuntime(endpointRegistry);
  agentController.setRoutingObserver({
    onDecision: (event) => {
      routingChannel.appendLine(
        JSON.stringify({ type: "route_decision", ...event }),
      );
    },
    onFailure: (event) => {
      routingChannel.appendLine(
        JSON.stringify({ type: "route_failure", ...event }),
      );
    },
    onFailover: (event) => {
      routingChannel.appendLine(
        JSON.stringify({ type: "route_failover", ...event }),
      );
    },
  });
  agentManager?.setSmartRouter(smartRouter);
  // When the router discovers models, (re-)initialize the indexing service
  // so it can pick up a newly available embedding model automatically.
  smartRouter.onChange(() => {
    void refreshModelMetadata();
    if (cachedYamlConfig?.indexing?.enabled !== false && smartRouter) {
      indexingService?.dispose();
      const gen = ++indexingGeneration;
      // Lazy-load IndexingService to reduce activation time
      void import("./indexing/indexing-service.js").then(
        ({ IndexingService: IS, isIndexableTextFile }) => {
          // Stale callback — a newer onChange already fired, skip
          if (gen !== indexingGeneration) return;
          if (!smartRouter) return;
          indexingService = new IS(
            workspaceRoot,
            smartRouter,
            cachedYamlConfig ?? {},
          );
          activationContext?.register("indexingService", indexingService);
          // Trigger auto-index immediately after IndexingService is ready.
          // triggerAutoIndex probes embedding provider reachability before calling initialize().
          if (indexingService) {
            chatViewProvider?.updateOperationalStatus({
              index: indexingService.getStatus(),
            });
            indexingService.onStatusChange((status) => {
              chatViewProvider?.updateOperationalStatus({ index: status });
            });
            void triggerAutoIndex(
              indexingService,
              cachedYamlConfig ?? {},
              context,
              statusBarItem,
              analyticsChannel,
            );
            // Keep the index fresh incrementally as files change.
            if (workspaceRoot) {
              registerIndexingFileWatcher(
                context,
                workspaceRoot,
                isIndexableTextFile,
              );
            }
          }
        },
      );
    }
    if (!chatViewProvider) return;
    const discovered = smartRouter!.getModels();
    const discoveredProviders = new Set(discovered.map((m) => m.providerName));

    // Build the available list via buildModelList() which marks cloud models
    // as unavailable when their API key is missing.
    const available: AvailableProviderModel[] = buildModelList(discovered);
    // Append config-defined but unreachable providers.
    // Cloud providers (no baseUrl) show normally — they just need an API key.
    // Local providers that are down show as [offline].
    if (cachedYamlConfig?.providers) {
      for (const [pName, pConf] of Object.entries(cachedYamlConfig.providers)) {
        if (!pConf || discoveredProviders.has(pName)) continue;
        const isCloud = ["claude", "openai", "gemini"].includes(pName);
        available.push({
          providerName: pName,
          modelName: pConf.model ?? "default",
          label: isCloud
            ? `${pConf.model ?? "default"} (${pName})`
            : `[offline] ${pConf.model ?? "default"} (${pName})`,
        });
      }
    }

    // Broadcast updated model list immediately after discovery so re-scan
    // results appear in the picker without waiting for a full loadProvider().
    const activeProvider = inlineProviderRef?.current;
    chatViewProvider.broadcastProviderStatus({
      state: "ready",
      providerName: activeProvider?.name ?? (discovered[0]?.providerName || ""),
      modelName: activeProvider?.config.model ?? (discovered[0]?.id || ""),
      available,
    });
  });

  // Stream metrics and session persistence are wired via
  // ChatViewProvider callbacks below (after chatViewProvider is created)
  // rather than on the standalone agentController, because the active
  // session's controller changes when the user switches sessions.

  // ---- Indexing services for grounding -------------------------------
  // Repo map: built lazily on first chat turn from the workspace's
  // top-level files. The cached result is invalidated when the user
  // starts a new chat. See docs/ARCHITECTURE.md#hallucination-mitigation.
  const chunkingService = new ChunkingService();
  const repoMapBuilder = new RepoMapBuilder(chunkingService);
  agentController.setRepoMapProvider({
    async getRepoMap(): Promise<string> {
      try {
        const uris = await vscode.workspace.findFiles(
          "**/*.{ts,tsx,js,jsx,mjs,cjs}",
          "**/{node_modules,dist,out,.git,test-reports}/**",
          200,
        );
        const files = await Promise.all(
          uris.map(async (uri) => ({
            path: vscode.workspace.asRelativePath(uri),
            content: new TextDecoder().decode(
              await vscode.workspace.fs.readFile(uri),
            ),
          })),
        );
        return repoMapBuilder.buildFromFiles(files);
      } catch {
        return "";
      }
    },
  });

  // ---- @-symbol context resolver -------------------------------------
  // Wire ContextResolver so chat input can use @Files, @Folders,
  // @Codebase, etc.
  const contextResolver = new ContextResolver(
    {
      workspaceRoot,
      indexingService: {
        search: async (query: string, topK?: number) => {
          if (!indexingService) return [];
          return indexingService.search(query, topK);
        },
      },
      webSearchTool: {
        execute: async (args: Record<string, unknown>) => {
          const query = String(args.query ?? "");
          if (!query) return { success: false, output: "No query provided." };

          const apiKey = await context.secrets?.get("brave_api_key");
          if (!apiKey) {
            return {
              success: false,
              output:
                "Web search requires a Brave Search API key. " +
                "Run 'Champ: Set Brave API Key' from the command palette " +
                "(free tier at https://brave.com/search/api/).",
            };
          }

          try {
            const url = `https://api.search.brave.com/res/v1/web/search?q=${encodeURIComponent(query)}&count=5`;
            const res = await fetch(url, {
              headers: {
                Accept: "application/json",
                "Accept-Encoding": "gzip",
                "X-Subscription-Token": apiKey,
              },
            });
            if (!res.ok) {
              if (res.status === 429) {
                return {
                  success: false,
                  output:
                    "Brave Search rate limit exceeded (free tier: 10 requests/min). Please wait a moment before searching again.",
                };
              }
              return {
                success: false,
                output: `Brave Search error: ${res.status} ${res.statusText}`,
              };
            }
            const data = (await res.json()) as {
              web?: {
                results?: Array<{
                  title?: string;
                  url?: string;
                  description?: string;
                }>;
              };
            };
            const results = data.web?.results ?? [];
            if (results.length === 0) {
              return { success: true, output: "No results found." };
            }
            const formatted = results
              .map(
                (r, i) =>
                  `${i + 1}. **${r.title ?? "Untitled"}**\n   ${r.url ?? ""}\n   ${r.description ?? ""}`,
              )
              .join("\n\n");
            return { success: true, output: formatted };
          } catch (err) {
            return {
              success: false,
              output: `Web search failed: ${err instanceof Error ? err.message : String(err)}`,
            };
          }
        },
      },
      fileReader: {
        readFile: async (absPath: string): Promise<string> => {
          const data = await Promise.resolve(
            vscode.workspace.fs.readFile(vscode.Uri.file(absPath)),
          );
          return new TextDecoder().decode(data);
        },
        readdir: async (
          absPath: string,
        ): Promise<Array<[string, "file" | "directory"]>> => {
          const entries = await Promise.resolve(
            vscode.workspace.fs.readDirectory(vscode.Uri.file(absPath)),
          );
          return entries.map(([name, type]) => [
            name,
            type === vscode.FileType.Directory ? "directory" : "file",
          ]);
        },
      },
      getEditorContext: () => {
        const editor = vscode.window.activeTextEditor;
        if (!editor) return undefined;
        const selectionText = editor.document.getText(editor.selection);
        return {
          selection:
            selectionText ||
            "(no text selected — place cursor in editor and select code before using @Code)",
          filePath: vscode.workspace.asRelativePath(editor.document.uri),
          language: editor.document.languageId,
        };
      },
      runShellCommand: (cmd: string, cwd: string): Promise<string> =>
        new Promise((resolve) => {
          // Safe: cmd is constructed internally by the resolver, not from user input.

          const { exec } =
            require("child_process") as typeof import("child_process");
          exec(cmd, { cwd, timeout: 5000 }, (err, stdout, stderr) => {
            if (err && !stdout) {
              resolve(`(git command failed: ${err.message})`);
            } else {
              resolve(stdout || stderr || "");
            }
          });
        }),
      workspaceSymbols: async (query: string) => {
        const symbols =
          (await vscode.commands.executeCommand<vscode.SymbolInformation[]>(
            "vscode.executeWorkspaceSymbolProvider",
            query,
          )) ?? [];
        return symbols.slice(0, 10).map((s) => ({
          name: s.name,
          filePath: vscode.workspace.asRelativePath(s.location.uri),
          kind: vscode.SymbolKind[s.kind] ?? String(s.kind),
          line: s.location.range.start.line + 1,
        }));
      },
      docsReader: {
        readPackageDocs: async (
          packageName: string,
        ): Promise<string | null> => {
          if (!workspaceRoot) return null;
          const nodeModules = path.join(
            workspaceRoot,
            "node_modules",
            packageName,
          );
          // Try README variants
          for (const readme of ["README.md", "readme.md", "Readme.md"]) {
            try {
              const uri = vscode.Uri.file(path.join(nodeModules, readme));
              const data = await vscode.workspace.fs.readFile(uri);
              const text = new TextDecoder().decode(data);
              return text.split("\n").slice(0, 200).join("\n");
            } catch {
              // try next
            }
          }
          // Fallback: package.json description + main file header
          try {
            const pkgUri = vscode.Uri.file(
              path.join(nodeModules, "package.json"),
            );
            const pkgData = await vscode.workspace.fs.readFile(pkgUri);
            const pkg = JSON.parse(new TextDecoder().decode(pkgData)) as {
              description?: string;
              main?: string;
              name?: string;
              version?: string;
            };
            const lines: string[] = [
              `# ${pkg.name ?? packageName} ${pkg.version ?? ""}`.trim(),
              pkg.description ?? "",
              "",
            ];
            if (pkg.main) {
              try {
                const mainUri = vscode.Uri.file(
                  path.join(nodeModules, pkg.main),
                );
                const mainData = await vscode.workspace.fs.readFile(mainUri);
                lines.push("## Entry point (first 30 lines)");
                lines.push(
                  ...new TextDecoder()
                    .decode(mainData)
                    .split("\n")
                    .slice(0, 30),
                );
              } catch {
                // main file not readable
              }
            }
            return lines.join("\n") || null;
          } catch {
            return null;
          }
        },
      },
    },
    mcpRegistry,
  );

  // ---- Skills registry ------------------------------------------------
  // Built-in skills are inlined as TS constants and registered first.
  // User and workspace skills are loaded from disk after — they have
  // higher precedence so the user can override any built-in.
  const skillRegistry = new SkillRegistry();
  const registerBuiltInSkills = (): void => {
    for (const { text } of BUILT_IN_SKILL_TEXTS) {
      try {
        skillRegistry.register(SkillLoader.parseFile(text, "built-in"));
      } catch (err) {
        console.error("Champ: failed to load built-in skill:", err);
      }
    }
  };
  registerBuiltInSkills();

  let skillReloadQueue: Promise<void> = Promise.resolve();
  const reloadAllSkills = (): Promise<void> => {
    skillReloadQueue = skillReloadQueue
      .then(async () => {
        const activeWorkspace = resolveActiveWorkspaceFolder() ?? workspaceRoot;
        const [userSkills, workspaceSkills] = await Promise.all([
          readSkillsFromDirectory(
            path.join(os.homedir(), ".champ", "skills"),
            "user",
          ),
          readSkillsFromDirectory(
            activeWorkspace
              ? path.join(activeWorkspace, ".champ", "skills")
              : null,
            "workspace",
          ),
        ]);
        skillRegistry.clear();
        registerBuiltInSkills();
        for (const skill of userSkills) skillRegistry.register(skill);
        for (const skill of workspaceSkills) skillRegistry.register(skill);
      })
      .catch((err) => {
        console.error("Champ: failed to reload skills:", err);
      });
    return skillReloadQueue;
  };
  // Initial disk skill load is fire-and-forget — built-ins are already registered.
  void reloadAllSkills();

  // Watch workspace skill and rule directories for live reload.
  if (workspaceRoot) {
    const wsSkillsWatcher = vscode.workspace.createFileSystemWatcher(
      new vscode.RelativePattern(workspaceRoot, ".champ/skills/*.md"),
    );
    wsSkillsWatcher.onDidChange(() => void reloadAllSkills());
    wsSkillsWatcher.onDidCreate(() => void reloadAllSkills());
    wsSkillsWatcher.onDidDelete(() => void reloadAllSkills());
    context.subscriptions.push(wsSkillsWatcher);

    const wsRulesWatcher = vscode.workspace.createFileSystemWatcher(
      new vscode.RelativePattern(workspaceRoot, ".champ/rules/*.md"),
    );
    const reloadWorkspaceRules = async (): Promise<void> => {
      const folder = resolveActiveWorkspaceFolder();
      rulesEngine.clearProjectRules();
      if (folder && vscode.workspace.isTrusted) {
        await rulesEngine
          .loadRulesFromDirectory(path.join(folder, ".champ", "rules"))
          .catch((err) => {
            console.warn("Champ: failed to reload workspace rules:", err);
          });
      }
      syncActiveRules();
    };
    wsRulesWatcher.onDidChange(() => void reloadWorkspaceRules());
    wsRulesWatcher.onDidCreate(() => void reloadWorkspaceRules());
    wsRulesWatcher.onDidDelete(() => void reloadWorkspaceRules());
    context.subscriptions.push(wsRulesWatcher);
  }

  // ---- Chat view ------------------------------------------------------
  chatViewProvider = new ChatViewProvider(
    context.extensionUri,
    agentController,
    context.extension.packageJSON.version as string,
    policyEngine,
  );
  activationContext.register("chatViewProvider", chatViewProvider);
  chatViewProvider.setContextResolver(contextResolver);
  if (checkpointManager) {
    chatViewProvider.setCheckpointManager(checkpointManager);
  }
  chatViewProvider.setSkillRegistry(skillRegistry);
  chatViewProvider.setSkillContext(
    {
      build: (userInput: string) => buildSkillContext(workspaceRoot, userInput),
    },
    (template, ctx) => VariableResolver.resolve(template, ctx),
  );
  // Resolve a provider's apiKey for the model-discovery probe (YAML config,
  // then SecretStorage/env fallback). Key-required endpoints (MLX,
  // openai-compatible, vLLM) would otherwise return 401 -> "0 models found".
  chatViewProvider.setApiKeyResolver(async (providerId) => {
    const cfg = await resolveConfig();
    const entry = (
      cfg?.providers as Record<string, { apiKey?: string }> | undefined
    )?.[providerId];
    if (entry?.apiKey) return entry.apiKey;
    const secretKeys: Record<string, string> = {
      claude: "champ.claude.apiKey",
      openai: "champ.openai.apiKey",
      gemini: "champ.gemini.apiKey",
      "openai-compatible": "champ.openaiCompatible.apiKey",
      vllm: "champ.vllm.apiKey",
    };
    const secretKey = secretKeys[providerId];
    if (secretKey) {
      return (await context.secrets.get(secretKey)) || undefined;
    }
    return undefined;
  });
  // Auto-label sessions + Smart Router model selection.
  chatViewProvider.onUserMessage((text) => {
    const active = agentManager?.getActive();
    if (active && active.metadata.label === "New chat") {
      agentManager?.autoLabelSession(active.metadata.id, text);
      broadcastSessionList();
    }

    // ── SmartRouter: swap provider before each message ──
    // Determine the task type from the current agent mode and route
    // to the best model. Only in Auto mode — manual overrides skip.
    if (smartRouter && smartRouter.getMode() === "smart") {
      const session = agentManager?.getActive();
      if (session) {
        const mode = session.controller.getMode();
        let taskType: import("./providers/smart-router").TaskType = "chat";
        if (mode === "agent" || mode === "composer") taskType = "coding";
        else if (mode === "plan") taskType = "chat";
        else if (mode === "ask") taskType = "chat";

        const route = smartRouter.select(
          taskType,
          undefined,
          session.metadata.id,
        );
        if (route) {
          // If SmartRouter picked a model whose ID differs from the
          // provider's configured model (e.g., Ollama has a different
          // model installed than what YAML specifies), clone the provider
          // for the selected model so the request uses the correct name.
          const routeProvider =
            route.model.id !== route.provider.config.model
              ? (route.provider.withModel?.(route.model.id) ?? route.provider)
              : route.provider;

          // Only swap if the selected model differs from the current one
          const currentModel = session.controller.getProvider().config.model;
          if (currentModel !== routeProvider.config.model) {
            session.controller.setProvider(routeProvider);
            console.log(
              `Champ SmartRouter: ${taskType} → ${route.model.id} (${route.model.providerName}) [${route.reason}]`,
            );
          }
        }
      }
    }
  });
  // Metrics + session persistence — fires on every LLM turn completion.
  chatViewProvider.onStreamCompleted((usage) => {
    if (usage) {
      metrics?.recordRequest({
        requestLatency: 0,
        totalLatency: 0,
        inputTokens: usage.inputTokens,
        outputTokens: usage.outputTokens,
      });
      sessionInputTokens += usage.inputTokens;
      sessionOutputTokens += usage.outputTokens;
      const activeProvider = inlineProviderRef.current?.name ?? "";
      const activeModel = inlineProviderRef.current?.config.model ?? "";
      const costUsd = estimateCost(
        activeProvider,
        activeModel,
        sessionInputTokens,
        sessionOutputTokens,
      );
      chatViewProvider?.broadcastSessionTokenUsage(
        sessionInputTokens,
        sessionOutputTokens,
        costUsd,
      );
      chatViewProvider?.syncBudgetOperationalStatus(
        sessionInputTokens,
        sessionOutputTokens,
        costUsd,
      );
    }
    broadcastMetrics();
    // Reset status bar from spinning "thinking" back to ready after every turn.
    if (statusBarItem && inlineProviderRef.current.name !== "not-configured") {
      setStatusReady(inlineProviderRef.current);
    }
    if (sessionAnalytics) {
      lastAnalyticsReport = sessionAnalytics.toReport();
    }
    if (analyticsExporter && lastAnalyticsReport) {
      const event: TelemetryEvent = {
        runId: lastAnalyticsReport.runId,
        timestamp: new Date(lastAnalyticsReport.startTime).toISOString(),
        userId: analyticsExporter.userId,
        sessionId: agentManager?.getActiveId() ?? "unknown",
        workspaceId: analyticsExporter.workspaceId,
        extensionVersion: context.extension.packageJSON.version as string,
        report: lastAnalyticsReport,
      };
      void analyticsExporter.export(event);
    }
    saveActiveSession();
  });
  chatViewProvider.onStreamError((error) => {
    metrics?.recordFailure(error);
    broadcastMetrics();
    // Reset status bar from spinning "thinking" back to ready on error too.
    if (statusBarItem && inlineProviderRef.current.name !== "not-configured") {
      setStatusReady(inlineProviderRef.current);
    }
    saveActiveSession();
  });
  // When the webview resolves, re-broadcast all state that may have
  // been sent before it was ready (provider status, session list).
  chatViewProvider.onWebviewReady(() => {
    sessionInputTokens = 0;
    sessionOutputTokens = 0;
    const provider = inlineProviderRef.current;
    if (provider.name !== "not-configured") {
      // Rebuild current available list from SmartRouter state + YAML static models.
      // Exclude embedding-only models; mark cloud models missing keys as unavailable.
      const discovered = smartRouter?.getModels() ?? [];
      const discoveredProviders = new Set(
        discovered.map((m) => m.providerName),
      );
      const available: AvailableProviderModel[] = buildModelList(discovered);
      if (cachedYamlConfig?.providers) {
        for (const [pName, pConf] of Object.entries(
          cachedYamlConfig.providers,
        )) {
          if (!pConf || discoveredProviders.has(pName)) continue;
          const isCloud = ["claude", "openai", "gemini"].includes(pName);
          available.push({
            providerName: pName,
            modelName: pConf.model ?? "default",
            label: isCloud
              ? `${pConf.model ?? "default"} (${pName})`
              : `[offline] ${pConf.model ?? "default"} (${pName})`,
          });
        }
      }
      if (available.length === 0) {
        available.push({
          providerName: provider.name,
          modelName: provider.config.model,
          label: `${provider.config.model} (${provider.name})`,
        });
      }
      chatViewProvider?.broadcastProviderStatus({
        state: "ready",
        providerName: provider.name,
        modelName: provider.config.model,
        available,
      });
    } else if (provider.name === "not-configured" && lastProviderError) {
      // Webview resolved after provider init failed. Broadcast the cached error.
      chatViewProvider?.broadcastProviderStatus({
        state: "error",
        errorMessage: lastProviderError,
        available: [],
      });
    } else {
      // Provider is still loading (not-configured, no error yet).
      // Broadcast loading so the header doesn't stay stuck.
      chatViewProvider?.broadcastProviderStatus({
        state: "loading",
        available: [],
      });
    }
    broadcastSessionList();
    broadcastMcpStatus();
    void broadcastWorkflowHistory();
    // On first install, the background init fires before the webview
    // resolves, so the firstRunWelcome message is dropped. Re-broadcast
    // here if first-run is still required and there is no config yet.
    if (isFirstRunRequired(context.globalState) && !cachedYamlConfig) {
      chatViewProvider?.broadcastFirstRunWelcome(
        SAMPLE_CONFIGS.map((c) => ({
          id: c.id,
          label: c.label,
          description: c.description,
        })),
      );
    }
  });
  context.subscriptions.push(
    vscode.window.registerWebviewViewProvider(
      ChatViewProvider.viewType,
      chatViewProvider,
      { webviewOptions: { retainContextWhenHidden: true } },
    ),
  );

  // ---- Inline hunk diff overlay (gutter decorations + CodeLens) ------
  const diffWorkspaceRoot = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  const diffPersistencePath = diffWorkspaceRoot
    ? path.join(diffWorkspaceRoot, ".champ", "diff-overlay-state.json")
    : undefined;
  const diffOverlayController = new DiffOverlayController(
    context,
    diffPersistencePath,
  );
  void diffOverlayController.loadPersistedDecisions();

  context.subscriptions.push(
    vscode.commands.registerCommand(
      "champ.acceptHunkAtLine",
      (filePath: string, line: number) => {
        diffOverlayController.acceptHunkAtLine(filePath, line);
      },
    ),
    vscode.commands.registerCommand(
      "champ.rejectHunkAtLine",
      (filePath: string, line: number) => {
        diffOverlayController.rejectHunkAtLine(filePath, line);
      },
    ),
    vscode.commands.registerCommand(
      "champ.acceptAllHunks",
      (filePath: string) => {
        diffOverlayController.acceptAllHunks(filePath);
      },
    ),
    vscode.commands.registerCommand(
      "champ.rejectAllHunks",
      (filePath: string) => {
        diffOverlayController.rejectAllHunks(filePath);
      },
    ),
    vscode.commands.registerCommand("champ.clearDiffOverlay", () => {
      diffOverlayController.clearAll();
    }),
    vscode.commands.registerCommand(
      "champ.openDiffEditor",
      (filePath: string) => {
        void diffOverlayController.openDiffEditor(filePath);
      },
    ),
  );

  chatViewProvider.setDiffOverlayController(diffOverlayController);
  if (memoryBank) chatViewProvider.setMemoryBank(memoryBank);

  // ---- Chat participant (VS Code native Chat view) -------------------
  // Registers Champ as @champ in VS Code's built-in Chat view using the stable
  // vscode.chat.createChatParticipant API (available since 1.93).
  try {
    const chatApi = (
      vscode as typeof vscode & {
        chat?: {
          createChatParticipant: (
            id: string,
            handler: vscode.ChatRequestHandler,
          ) => vscode.ChatParticipant;
        };
      }
    ).chat;
    if (chatApi && typeof chatApi.createChatParticipant === "function") {
      const participant = chatApi.createChatParticipant(
        "champ.default",
        async (request, _chatContext, stream, token) => {
          console.log("Champ chat participant invoked:", request.prompt);
          let activeSession = agentManager?.getActive();
          if (!activeSession && agentManager) {
            activeSession = agentManager.createSession();
            // Ensure new sessions inherit current active rules.
            syncActiveRules(activeSession.controller);
            if (sessionAnalytics) {
              activeSession.controller.setAnalytics(sessionAnalytics, "champ");
            }
            const guardEnabled =
              cachedYamlConfig?.agent?.promptGuard?.enabled !== false;
            activeSession.controller.setPromptGuardEnabled(guardEnabled);
            if (memoryBank) activeSession.controller.setMemoryBank(memoryBank);
            activeSession.controller.setGlobalMemoryBank(globalMemoryBank);
          }
          if (!activeSession) {
            stream.markdown("Champ: session unavailable.");
            return;
          }
          const controller = activeSession.controller;
          const abort = new AbortController();
          token.onCancellationRequested(() => abort.abort());
          const dispose = controller.onStreamDelta((delta) => {
            if (delta.type === "text" && delta.text) {
              stream.markdown(delta.text);
            } else if (delta.type === "error" && delta.error) {
              stream.markdown(`\n\n**Error:** ${delta.error}`);
            }
          });
          try {
            await controller.processMessage(request.prompt, {
              abortSignal: abort.signal,
              maxIterations: normalizeConfiguredMaxIterations(
                vscode.workspace
                  .getConfiguration("champ")
                  .get<number>("maxIterations"),
              ),
              permissionProfile: parseOptionalPermissionProfile(
                vscode.workspace
                  .getConfiguration("champ")
                  .get("permissionProfile"),
                "champ.permissionProfile",
              ),
              // yoloMode is the single kill-switch for destructive-tool
              // prompts. Without it, approval-required tools are denied in
              // the @champ participant — the sidebar chat view is where
              // interactive approval happens (issue #105).
              requestApproval: async (description) => {
                const yolo = vscode.workspace
                  .getConfiguration("champ")
                  .get<boolean>("yoloMode", false);
                if (yolo) {
                  return true;
                }
                stream.markdown(
                  `\n\n🔒 Approval required for: ${description} — run it from the Champ sidebar (or enable \`champ.yoloMode\`).\n`,
                );
                return false;
              },
            });
          } catch (err) {
            stream.markdown(
              `\n\n**Error:** ${err instanceof Error ? err.message : String(err)}`,
            );
          } finally {
            dispose();
          }
        },
      );
      participant.iconPath = vscode.Uri.joinPath(
        context.extensionUri,
        "media",
        "icon.png",
      );
      context.subscriptions.push(participant);
      console.log("Champ: chat participant registered as @champ");
    } else {
      console.warn("Champ: vscode.chat API unavailable (need VS Code 1.93+)");
    }
  } catch (err) {
    console.error("Champ: chat participant registration failed:", err);
  }

  // ---- Inline completion ----------------------------------------------
  // The inline provider holds a *reference* to the active provider, so
  // when we hot-swap below the same instance picks it up.
  const inlineProvider = new ChampInlineCompletionProvider(stubProvider);
  context.subscriptions.push(
    vscode.languages.registerInlineCompletionItemProvider(
      { pattern: "**" },
      {
        async provideInlineCompletionItems(
          document,
          position,
          _context,
          token,
        ) {
          if (!isProviderReady()) return [];
          // Respect autocomplete.enabled from YAML config or VS Code settings.
          const acEnabledYaml = cachedYamlConfig?.autocomplete?.enabled;
          const acEnabledVsCode = vscode.workspace
            .getConfiguration("champ")
            .get<boolean>("autocomplete.enabled", true);
          if ((acEnabledYaml ?? acEnabledVsCode) === false) return [];
          const prefix = document.getText(
            new vscode.Range(new vscode.Position(0, 0), position),
          );
          const suffix = document.getText(
            new vscode.Range(
              position,
              document.lineAt(document.lineCount - 1).range.end,
            ),
          );
          const abort = new AbortController();
          token.onCancellationRequested(() => abort.abort());

          try {
            if (statusBarItem)
              statusBarItem.text = `$(loading~spin) Champ: completing…`;
            // Pass the first 60 lines of the file as import/type context so
            // the model can see what symbols are in scope at the cursor.
            const headerEnd = Math.min(60, document.lineCount);
            const fileHeader = document
              .getText(
                new vscode.Range(
                  new vscode.Position(0, 0),
                  new vscode.Position(headerEnd, 0),
                ),
              )
              .split("\n")
              .filter((l) => {
                const t = l.trim();
                // Keep imports, exports, type/interface/class/const declarations
                return (
                  t.startsWith("import ") ||
                  t.startsWith("export ") ||
                  t.startsWith("type ") ||
                  t.startsWith("interface ") ||
                  t.startsWith("class ") ||
                  t.startsWith("const ") ||
                  t.startsWith("from ") ||
                  t.startsWith("use ") || // Rust
                  t.startsWith("def ") || // Python
                  t.startsWith("class ") ||
                  t.startsWith("pub ") // Rust
                );
              })
              .slice(0, 30) // max 30 lines of header context
              .join("\n");
            const completions = await inlineProvider.provideCompletions(
              prefix,
              {
                filePath: vscode.workspace.asRelativePath(document.uri),
                language: document.languageId,
                lineNumber: position.line + 1,
                suffix,
                fileHeader: fileHeader || undefined,
              },
              abort.signal,
            );

            return completions.map((c) => {
              const item = new vscode.InlineCompletionItem(
                c.text,
                new vscode.Range(position, position),
              );
              // Telemetry: when the user accepts this completion, record it
              // so SmartRouter can use acceptance rate as a quality signal.
              item.command = {
                command: "champ.recordCompletionAccepted",
                title: "Record completion acceptance",
                arguments: [
                  {
                    model:
                      inlineProviderRef.current?.modelInfo?.().id ?? "unknown",
                    length: c.text.length,
                  },
                ],
              };
              return item;
            });
          } finally {
            setStatusReady(inlineProviderRef.current);
          }
        },
      },
    ),
  );

  // ---- Commands -------------------------------------------------------
  context.subscriptions.push(
    vscode.commands.registerCommand(
      "champ.recordCompletionAccepted",
      (data: { model: string; length: number }) => {
        metrics?.recordCompletionAccepted(data.model, data.length);
      },
    ),
    vscode.commands.registerCommand("champ.reloadProvider", async () => {
      await loadProvider();
    }),
  );

  context.subscriptions.push(
    vscode.commands.registerCommand("champ.newChat", () => {
      if (agentManager) {
        const session = agentManager.createSession();
        if (sessionAnalytics)
          session.controller.setAnalytics(sessionAnalytics, "champ");
        // Ensure new sessions inherit current active rules.
        syncActiveRules(session.controller);
        if (memoryBank) session.controller.setMemoryBank(memoryBank);
        session.controller.setGlobalMemoryBank(globalMemoryBank);
        chatViewProvider?.setAgent(session.controller);
        void saveSession(session.metadata.id);
        broadcastSessionList();
      } else {
        agentController.reset();
      }
      // Reset session token accumulators for the new chat.
      sessionInputTokens = 0;
      sessionOutputTokens = 0;
      chatViewProvider?.broadcastSessionTokenUsage(0, 0, 0);
      chatViewProvider?.syncBudgetOperationalStatus(0, 0, 0);
      chatViewProvider?.postMessage({
        type: "conversationHistory",
        messages: [],
      });
    }),
    vscode.commands.registerCommand("champ.toggleMode", async () => {
      const pick = await vscode.window.showQuickPick(
        ["agent", "ask", "manual", "plan", "composer"],
        { placeHolder: "Select agent mode" },
      );
      if (pick) {
        agentController.setMode(pick as AgentMode);
        chatViewProvider?.postMessage({
          type: "modeChanged",
          mode: pick as never,
        });
      }
    }),
    vscode.commands.registerCommand("champ.saveCheckpoint", async () => {
      if (!checkpointManager) {
        void vscode.window.showWarningMessage("Champ: no workspace open.");
        return;
      }
      const label = await vscode.window.showInputBox({
        prompt: "Checkpoint label",
        placeHolder: "e.g. before refactor",
        value: `checkpoint-${new Date().toISOString().slice(0, 16).replace("T", " ")}`,
      });
      if (!label) return;
      const openFiles = vscode.workspace.textDocuments
        .filter((d) => !d.isUntitled)
        .map((d) => vscode.workspace.asRelativePath(d.uri));
      const created = await checkpointManager.create(label, openFiles);
      assertComplete(created);
      void vscode.window.showInformationMessage(
        `Champ: checkpoint "${label}" saved (${created.snapshots.length} of ${openFiles.length} saved file(s) — untitled files excluded).`,
      );
    }),
    vscode.commands.registerCommand("champ.indexWorkspace", async () => {
      await executeIndexWorkspaceCommand({
        getService: () => indexingService,
        ensureService: async () => {
          if (indexingService) return indexingService;
          if (!workspaceRoot || !smartRouter) return undefined;
          const { IndexingService: IS } =
            await import("./indexing/indexing-service.js");
          indexingService = new IS(
            workspaceRoot,
            smartRouter,
            cachedYamlConfig ?? {},
          );
          activationContext?.register("indexingService", indexingService);
          return indexingService;
        },
        withProgress: async (options, task) => {
          await vscode.window.withProgress(
            {
              ...options,
              location: vscode.ProgressLocation.Notification,
              cancellable: options.cancellable ?? true,
            },
            (progress, token) => {
              void token.onCancellationRequested(() => {
                vscode.window.showWarningMessage(
                  "Champ: indexing cancellation requested; the current embed batch will stop at the next checkpoint.",
                );
              });
              return Promise.resolve(task(progress));
            },
          );
        },
        showInformation: async (message) => {
          await vscode.window.showInformationMessage(message);
        },
        showWarning: async (message) => {
          await vscode.window.showWarningMessage(message);
        },
        showError: async (message) => {
          await vscode.window.showErrorMessage(message);
        },
        refreshStatus: (stats) => {
          if (!statusBarItem) return;
          if (!stats) {
            statusBarItem.text = "$(database) Champ: index unavailable";
            statusBarItem.tooltip = "Champ — no working embedding model";
          } else {
            statusBarItem.text = `$(database) Champ: ${stats.filesIndexed} files indexed`;
            statusBarItem.tooltip = `Champ v${String(context.extension.packageJSON.version ?? "")} — ${stats.chunksIndexed} chunks indexed with ${stats.embeddingModel}`;
          }
          chatViewProvider?.postMessage({
            type: "indexingStatus",
            stats,
          } as never);
        },
        chooseRebuild: async () => {
          const pick = await vscode.window.showQuickPick(
            ["Build / update index", "Rebuild from scratch"],
            { placeHolder: "Choose Champ indexing action" },
          );
          if (pick === undefined) return null;
          return pick === "Rebuild from scratch";
        },
      });
    }),
    vscode.commands.registerCommand("champ.restoreCheckpoint", async () => {
      if (!checkpointManager) {
        void vscode.window.showWarningMessage("Champ: no workspace open.");
        return;
      }
      const checkpoints = checkpointManager.list();
      if (checkpoints.length === 0) {
        void vscode.window.showInformationMessage(
          "Champ: no checkpoints saved. Use 'Champ: Save Checkpoint' first.",
        );
        return;
      }
      const picked = await vscode.window.showQuickPick(
        checkpoints
          .slice()
          .reverse()
          .map((c) => ({
            label: c.label,
            description: new Date(c.timestamp).toLocaleString(),
            detail: `${c.snapshots.length} file(s) snapshotted`,
            id: c.id,
          })),
        { placeHolder: "Select checkpoint to restore" },
      );
      if (!picked) return;
      try {
        const restored = await checkpointManager.restore(picked.id);
        assertComplete(restored);
        void vscode.window.showInformationMessage(
          `Champ: restored to "${picked.label}".`,
        );
      } catch (err) {
        void vscode.window.showErrorMessage(
          `Champ: restore failed — ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }),
    vscode.commands.registerCommand("champ.openSettings", () => {
      void vscode.commands.executeCommand(
        "workbench.action.openSettings",
        "champ",
      );
    }),
    vscode.commands.registerCommand("champ.setApiKey", async () => {
      const provider = await vscode.window.showQuickPick(
        ["claude", "openai", "gemini", "openai-compatible", "vllm"],
        { placeHolder: "Which provider's API key are you setting?" },
      );
      if (!provider) return;
      const key = await vscode.window.showInputBox({
        prompt: `Enter API key for ${provider}`,
        password: true,
        ignoreFocusOut: true,
      });
      if (!key) return;
      const settingMap: Record<string, string> = {
        claude: "champ.claude.apiKey",
        openai: "champ.openai.apiKey",
        gemini: "champ.gemini.apiKey",
        "openai-compatible": "champ.openaiCompatible.apiKey",
        vllm: "champ.vllm.apiKey",
      };
      await context.secrets.store(settingMap[provider], key);
      void vscode.window.showInformationMessage(
        `Champ: ${provider} API key saved. Reloading provider...`,
      );
      await loadProvider();
    }),
    vscode.commands.registerCommand("champ.setBraveApiKey", async () => {
      const key = await vscode.window.showInputBox({
        prompt: "Paste your Brave Search API key",
        password: true,
        ignoreFocusOut: true,
        placeHolder: "BSA...",
      });
      if (!key) return;
      await context.secrets.store("brave_api_key", key);
      void vscode.window.showInformationMessage(
        "Champ: Brave API key saved. @Web search is now enabled.",
      );
    }),
    vscode.commands.registerCommand("champ.generateConfig", async () => {
      const targetUri = vscode.Uri.file(
        path.join(os.homedir(), ".champ", "config.yaml"),
      );
      // If file exists, just open it (don't prompt to overwrite).
      try {
        await vscode.workspace.fs.stat(targetUri);
        const doc = await vscode.workspace.openTextDocument(targetUri);
        await vscode.window.showTextDocument(doc);
        return;
      } catch {
        // File doesn't exist — create it below.
      }
      const template = generateDefaultConfigYaml();
      try {
        await vscode.workspace.fs.createDirectory(
          vscode.Uri.file(path.join(os.homedir(), ".champ")),
        );
      } catch {
        // Directory may already exist.
      }
      await vscode.workspace.fs.writeFile(
        targetUri,
        new TextEncoder().encode(template),
      );
      const doc = await vscode.workspace.openTextDocument(targetUri);
      await vscode.window.showTextDocument(doc);
      void vscode.window.showInformationMessage(
        "Champ: created ~/.champ/config.yaml. Edit it and save to apply.",
      );
    }),
    // Guided provider setup wizard (#118). Collects provider → endpoint →
    // (401? API key) → live model discovery via the shared EndpointRegistry
    // and model-discovery pipeline, storing endpoint-specific credentials.
    vscode.commands.registerCommand("champ.configureProvider", async () => {
      const wizardProviders = PROVIDER_CATALOG.map((entry) => ({
        id: entry.kind,
        cloud: entry.cloud,
      }));

      let capturedApiKey: string | undefined;
      let existingSecretIdForKind: string | undefined;

      const resolveWizardSecret = async (
        providerId: string,
      ): Promise<string | undefined> => {
        if (capturedApiKey) return capturedApiKey;
        const kind = providerId as ProviderKind;
        const legacyId = legacySecretIdForProvider(kind);
        const existingEndpoints = await endpointRegistry.list().catch(() => []);
        const existingMatch = existingEndpoints.find(
          (ep) => ep.provider === kind,
        );
        if (existingMatch?.credential) {
          const fromEndpoint = await endpointCredentials.get(
            existingMatch.credential,
          );
          if (fromEndpoint) return fromEndpoint;
        }
        return endpointCredentials.get({ kind: "keyring", id: legacyId });
      };

      const outcome = await runWizard({
        providers: wizardProviders,
        pickProvider: async (options) => {
          const picked = await vscode.window.showQuickPick(
            options.map((p) => {
              const entry = catalogEntry(p.id as ProviderKind);
              return {
                label: entry.kind,
                description: entry.label,
              };
            }),
            { placeHolder: "Choose a provider to configure" },
          );
          return picked?.label;
        },
        inputBaseUrl: async (providerId) => {
          const entry = catalogEntry(providerId as ProviderKind);
          const value = await vscode.window.showInputBox({
            prompt: `Base URL for ${entry.label}`,
            value: entry.defaultBaseUrl ?? "",
            ignoreFocusOut: true,
          });
          return value?.trim() || entry.defaultBaseUrl;
        },
        probeEndpoint: async (providerId, baseUrl) => {
          const kind = providerId as ProviderKind;
          const entry = catalogEntry(kind);
          if (entry.cloud) {
            const secret = await resolveWizardSecret(providerId);
            return secret ? { status: 200 } : { status: 401 };
          }
          const secret = await resolveWizardSecret(providerId);
          const headers: Record<string, string> = secret
            ? { Authorization: `Bearer ${secret}` }
            : {};
          try {
            const res = await resilientFetch(
              buildProbeUrl(baseUrl, providerId),
              { method: "GET", headers },
              { timeoutMs: 6000, maxRetries: 1 },
            );
            return { status: res.status };
          } catch {
            return { status: undefined, ok: false };
          }
        },
        hasStoredApiKey: async (providerId) =>
          Boolean(await resolveWizardSecret(providerId)),
        promptForApiKey: async (providerId) => {
          const key = await vscode.window.showInputBox({
            prompt: `${providerId} requires an API key. Paste it now (stored securely in OS keyring / VS Code SecretStorage):`,
            password: true,
            ignoreFocusOut: true,
          });
          return key?.trim() || undefined;
        },
        storeKey: async (providerId, apiKey) => {
          capturedApiKey = apiKey;
          existingSecretIdForKind = legacySecretIdForProvider(
            providerId as ProviderKind,
          );
        },
        fetchModels: async (providerId, baseUrl) => {
          const kind = providerId as ProviderKind;
          const secret = await resolveWizardSecret(providerId);
          const discovered = await discoverModels(
            {
              id: "ep_probe",
              name: providerId,
              provider: kind,
              baseUrl,
              credential: null,
              enabled: true,
              isDefault: false,
              models: [],
            },
            secret,
            { fetch, now: () => new Date().toISOString() },
          );
          return discovered.map((m) => m.id);
        },
        pickModel: async (models) => {
          const picked = await vscode.window.showQuickPick(models, {
            placeHolder: "Choose a model",
            ignoreFocusOut: true,
          });
          return picked ?? undefined;
        },
      });

      if (outcome.status === "cancelled") return;

      const kind = outcome.providerId as ProviderKind;
      const entry = catalogEntry(kind);
      let chosenModel = outcome.model;
      if (!chosenModel) {
        const enteredModel = await vscode.window.showInputBox({
          prompt: `Model ID for ${entry.label}`,
          value: entry.defaultModel ?? "",
          ignoreFocusOut: true,
        });
        chosenModel = enteredModel?.trim() || entry.defaultModel;
      }

      const existing = await endpointRegistry.list().catch(() => []);
      const match = existing.find(
        (ep) =>
          ep.provider === kind &&
          (ep.baseUrl ?? "") === (outcome.baseUrl ?? ""),
      );

      if (match) {
        await endpointRegistry.update(match.id, {
          baseUrl: outcome.baseUrl,
          enabled: true,
          isDefault: true,
          ...(match.credential === null && !capturedApiKey
            ? {}
            : capturedApiKey
              ? { credential: { kind: "keyring", id: match.id } }
              : {}),
        });
        if (capturedApiKey) {
          await endpointRegistry.setCredential(match.id, capturedApiKey);
        } else if (match.credential === null && existingSecretIdForKind) {
          const legacyKey = await endpointCredentials.get({
            kind: "keyring",
            id: existingSecretIdForKind,
          });
          if (legacyKey) {
            await endpointRegistry.setCredential(match.id, legacyKey);
          }
        }
        if (chosenModel) {
          await endpointRegistry.setAssignment(
            "default",
            match.id,
            chosenModel,
          );
        }
      } else {
        const nameTaken = (candidate: string) =>
          existing.some(
            (ep) => ep.name.toLowerCase() === candidate.toLowerCase(),
          );
        let endpointName: string = outcome.providerId;
        if (nameTaken(endpointName)) {
          let n = 2;
          while (nameTaken(`${outcome.providerId}-${n}`)) n++;
          endpointName = `${outcome.providerId}-${n}`;
        }
        const created = await endpointRegistry.add({
          name: endpointName,
          provider: kind,
          baseUrl: outcome.baseUrl,
          enabled: true,
          isDefault: true,
          models: chosenModel ? [{ id: chosenModel }] : [],
        });
        if (capturedApiKey) {
          await endpointRegistry.setCredential(created.id, capturedApiKey);
        } else if (entry.auth === "required") {
          const legacyKey = await endpointCredentials.get({
            kind: "keyring",
            id: legacySecretIdForProvider(kind),
          });
          if (legacyKey) {
            await endpointRegistry.setCredential(created.id, legacyKey);
          }
        }
        if (chosenModel) {
          await endpointRegistry.setAssignment(
            "default",
            created.id,
            chosenModel,
          );
        }
      }

      await loadProvider();
      void vscode.window.showInformationMessage(
        `Champ: ${outcome.providerId} configured and active.`,
      );
    }),
    vscode.commands.registerCommand("champ.about", () => {
      const version = context.extension.packageJSON.version as string;
      const provider = inlineProviderRef.current;
      const providerInfo =
        provider.name === "not-configured"
          ? "No provider configured"
          : `${provider.name} (${provider.config.model})`;
      void vscode.window
        .showInformationMessage(
          `Champ v${version} — ${providerInfo}`,
          "Open Settings",
          "View Changelog",
        )
        .then((choice) => {
          if (choice === "Open Settings") {
            void vscode.commands.executeCommand("champ.openSettings");
          }
        });
    }),
    vscode.commands.registerCommand("champ.showHelp", async () => {
      // Open the bundled USER_GUIDE.md as an editor tab. The doc ships
      // with the extension so the URI lives under extensionUri.
      const helpUri = vscode.Uri.joinPath(
        context.extensionUri,
        "docs",
        "USER_GUIDE.md",
      );
      try {
        const doc = await vscode.workspace.openTextDocument(helpUri);
        await vscode.window.showTextDocument(doc, { preview: false });
      } catch {
        void vscode.window.showErrorMessage(
          "Champ: USER_GUIDE.md is not bundled with this extension build.",
        );
      }
    }),
    vscode.commands.registerCommand(
      "champ.setActiveModel",
      async (providerName: string, modelName?: string) => {
        // Guard: if the user picks a cloud model without a key, offer to set it
        // instead of silently switching to a broken provider.
        if (
          CLOUD_PROVIDERS.has(providerName) &&
          !cloudKeyStatus.get(providerName)
        ) {
          const providerLabels: Record<string, string> = {
            claude: "Anthropic (Claude)",
            openai: "OpenAI",
            gemini: "Google (Gemini)",
          };
          const action = await vscode.window.showWarningMessage(
            `${providerLabels[providerName] ?? providerName} requires an API key. Set it now to use ${modelName ?? providerName}.`,
            "Set API Key",
            "Cancel",
          );
          if (action === "Set API Key") {
            await vscode.commands.executeCommand("champ.setApiKey");
          }
          return; // Don't switch to the provider — key is required first
        }

        // Tell SmartRouter to switch to manual mode for this specific model.
        // modelName is the exact model ID from the UI picker; fall back to
        // first-discovered only when it's absent (shouldn't happen in practice).
        let selectedModelId: string | null = null;
        if (smartRouter) {
          const models = smartRouter.getModels();
          const match = modelName
            ? (models.find(
                (m) => m.id === modelName && m.providerName === providerName,
              ) ?? models.find((m) => m.id === modelName))
            : null;
          if (match) {
            selectedModelId = match.id;
            smartRouter.setManualModel(match.id);
            console.log(
              `Champ: manual model selection → ${match.id} (${providerName})`,
            );
          }
        }
        // Persist the choice in the endpoint registry — the single source of
        // truth shared with the CLI. The registry change listener refreshes
        // the chat footer status.
        const selected = await selectActiveModel(
          endpointRegistry,
          providerName,
          selectedModelId,
        );
        if (!selected.ok) {
          void vscode.window.showWarningMessage(
            `Champ: ${selected.reason}. Run "Champ: Configure Provider" first.`,
          );
          return;
        }
        const previousSelection = await endpointRegistry.getSelection();
        await endpointRegistry.setSelection({
          scope: { kind: "endpoint", endpointId: selected.endpointId! },
          preference: previousSelection?.preference ?? "balanced",
          pinned: {
            endpointId: selected.endpointId!,
            modelId: selected.model!,
          },
          ...(previousSelection?.failover
            ? { failover: previousSelection.failover }
            : {}),
        });
      },
    ),
    vscode.commands.registerCommand(
      "champ.firstRunSelect",
      async (templateId: string) => {
        const template = SAMPLE_CONFIGS.find((c) => c.id === templateId);
        if (!template) {
          void vscode.window.showErrorMessage(
            `Champ: unknown onboarding template "${templateId}".`,
          );
          return;
        }
        const targetDir = vscode.Uri.file(path.join(os.homedir(), ".champ"));
        const targetUri = vscode.Uri.file(
          path.join(os.homedir(), ".champ", "config.yaml"),
        );
        try {
          await vscode.workspace.fs.createDirectory(targetDir);
        } catch {
          // Directory may already exist.
        }
        await vscode.workspace.fs.writeFile(
          targetUri,
          new TextEncoder().encode(template.yaml),
        );
        const doc = await vscode.workspace.openTextDocument(targetUri);
        await vscode.window.showTextDocument(doc);
        void vscode.window.showInformationMessage(
          `Champ: created ~/.champ/config.yaml from "${template.label}". Edit and save to customize.`,
        );
        void context.globalState.update(FIRST_RUN_COMPLETE_KEY, true);
        // The file watcher fires loadProvider() automatically.
      },
    ),
    vscode.commands.registerCommand("champ.firstRunDismiss", () => {
      void context.globalState.update(ONBOARDING_DISMISSED_KEY, true);
      void context.globalState.update(FIRST_RUN_COMPLETE_KEY, true);
    }),
    vscode.commands.registerCommand("champ.showOnboarding", () => {
      chatViewProvider?.broadcastFirstRunWelcome(
        SAMPLE_CONFIGS.map((c) => ({
          id: c.id,
          label: c.label,
          description: c.description,
        })),
      );
    }),
    // ---- Session management commands ------------------------------------
    vscode.commands.registerCommand(
      "champ.switchSession",
      (sessionId: string) => {
        if (!agentManager) return;
        try {
          // Save the outgoing session's history before switching.
          const outgoingId = agentManager.getActiveId();
          if (outgoingId) void saveSession(outgoingId);
          agentManager.setActive(sessionId);
          sessionInputTokens = 0;
          sessionOutputTokens = 0;
          chatViewProvider?.broadcastSessionTokenUsage(0, 0, 0);
          chatViewProvider?.syncBudgetOperationalStatus(0, 0, 0);
          const session = agentManager.getActive();
          if (session) {
            // Swap the chat view's agent to the new session's controller.
            chatViewProvider?.setAgent(session.controller);
            chatViewProvider?.postMessage({
              type: "conversationHistory",
              messages: session.controller.getHistory(),
            });
          }
          broadcastSessionList();
        } catch {
          void vscode.window.showErrorMessage(
            "Champ: failed to switch session.",
          );
        }
      },
    ),
    vscode.commands.registerCommand("champ.newSession", (label?: string) => {
      if (!agentManager) return;
      const session = agentManager.createSession(label);
      if (sessionAnalytics) {
        session.controller.setAnalytics(sessionAnalytics, "champ");
      }
      // Ensure new sessions inherit current active rules.
      syncActiveRules(session.controller);
      if (memoryBank) session.controller.setMemoryBank(memoryBank);
      session.controller.setGlobalMemoryBank(globalMemoryBank);
      // Swap the chat view to the new session's controller.
      chatViewProvider?.setAgent(session.controller);
      void saveSession(session.metadata.id);
      // Reset token accumulators for the new session.
      sessionInputTokens = 0;
      sessionOutputTokens = 0;
      chatViewProvider?.broadcastSessionTokenUsage(0, 0, 0);
      chatViewProvider?.syncBudgetOperationalStatus(0, 0, 0);
      chatViewProvider?.postMessage({
        type: "conversationHistory",
        messages: [],
      });
      broadcastSessionList();
    }),
    vscode.commands.registerCommand(
      "champ.deleteSession",
      async (sessionId: string) => {
        if (!agentManager || !sessionStore) return;
        agentManager.deleteSession(sessionId);
        await sessionStore.delete(sessionId);
        const active = agentManager.getActive();
        if (active) {
          chatViewProvider?.setAgent(active.controller);
          chatViewProvider?.postMessage({
            type: "conversationHistory",
            messages: active.controller.getHistory(),
          });
        } else {
          // No sessions left — create a fresh one.
          const fresh = agentManager.createSession();
          if (sessionAnalytics)
            fresh.controller.setAnalytics(sessionAnalytics, "champ");
          // Ensure new sessions inherit current active rules.
          syncActiveRules(fresh.controller);
          if (memoryBank) fresh.controller.setMemoryBank(memoryBank);
          fresh.controller.setGlobalMemoryBank(globalMemoryBank);
          chatViewProvider?.setAgent(fresh.controller);
          chatViewProvider?.postMessage({
            type: "conversationHistory",
            messages: [],
          });
        }
        broadcastSessionList();
      },
    ),
    vscode.commands.registerCommand(
      "champ.renameSession",
      (sessionId: string, newLabel: string) => {
        if (!agentManager) return;
        agentManager.renameSession(sessionId, newLabel);
        void saveSession(sessionId);
        broadcastSessionList();
      },
    ),
    vscode.commands.registerCommand("champ.cleanupSessions", async () => {
      if (!sessionStore) return;
      const pruned = await sessionStore.pruneOlderThan(30);
      void vscode.window.showInformationMessage(
        `Champ: cleaned up ${pruned} session(s) older than 30 days.`,
      );
    }),
    vscode.commands.registerCommand("champ.showEffectiveConfig", () => {
      const channel = vscode.window.createOutputChannel("Champ Config");
      channel.appendLine("Champ effective configuration (#115)");
      if (!lastLayeredInfo) {
        channel.appendLine(
          "No YAML config active — VS Code settings (champ.*) are the source.",
        );
      } else {
        const { result, userPath } = lastLayeredInfo;
        channel.appendLine(`Source used : ${result.usedSource}`);
        channel.appendLine(`  user      : ${userPath}`);
        channel.appendLine("");
        channel.appendLine("Final merged config:");
        channel.appendLine(
          JSON.stringify(result.config, null, 2)
            .split("\n")
            .map((l) => "  " + l)
            .join("\n"),
        );
        channel.appendLine("");
        channel.appendLine("Per-key origin:");
        for (const key of Object.keys(result.origins).sort()) {
          channel.appendLine(`  ${key.padEnd(20)} ${result.origins[key]}`);
        }
      }
      channel.appendLine(
        `\nAPI keys live in SecretStorage ('Champ: Set API Key'), never here.`,
      );
      channel.show(true);
    }),
    vscode.commands.registerCommand("champ.rescanModels", () => {
      if (smartRouter) {
        // Reset any open circuit breakers before rescanning so a previously
        // unreachable server gets a fresh chance.
        const current = inlineProviderRef.current;
        if (
          current &&
          "reset" in current &&
          typeof (current as { reset?: unknown }).reset === "function"
        ) {
          (current as { reset: () => void }).reset();
        }
        void smartRouter.discover();
        void vscode.window.showInformationMessage(
          "Champ: re-scanning all providers for models...",
        );
      }
    }),
    vscode.commands.registerCommand("champ.explainRoute", () => {
      const decision = smartRouter?.getLastRouteDecision?.() ?? null;
      routingChannel.appendLine(
        JSON.stringify(
          decision
            ? { type: "route_explanation", decision }
            : { type: "route_explanation", reason: "no routing decision yet" },
        ),
      );
      routingChannel.show(true);
    }),
    vscode.commands.registerCommand("champ.createEndpointPool", async () => {
      const value = await vscode.window.showInputBox({
        prompt: "Create a pool as <name>:<endpoint-id,endpoint-id>",
        placeHolder: "local:ep_a,ep_b",
      });
      if (!value) return;
      const separator = value.indexOf(":");
      const name = (separator < 0 ? value : value.slice(0, separator)).trim();
      const endpointIds = (separator < 0 ? "" : value.slice(separator + 1))
        .split(",")
        .map((id) => id.trim())
        .filter(Boolean);
      if (!name || endpointIds.length === 0) {
        void vscode.window.showErrorMessage(
          "Champ: use <name>:<endpoint-id,...> to create a pool.",
        );
        return;
      }
      try {
        const pool = await endpointRegistry.addPool({ name, endpointIds });
        routingChannel.appendLine(
          JSON.stringify({ type: "pool_created", pool }),
        );
        void vscode.window.showInformationMessage(
          `Champ: pool ${pool.name} (${pool.id}) created with ${pool.endpointIds.length} endpoint(s).`,
        );
      } catch (err) {
        void vscode.window.showErrorMessage(
          `Champ: failed to create pool — ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }),
    vscode.commands.registerCommand("champ.selectRoutingPool", async () => {
      try {
        const pools = await endpointRegistry.listPools();
        if (pools.length === 0) {
          void vscode.window.showInformationMessage(
            "Champ: no endpoint pools configured.",
          );
          return;
        }
        const picked = await vscode.window.showQuickPick(
          pools.map((pool) => ({
            label: pool.name,
            description: pool.id,
            detail: `endpoints: ${pool.endpointIds.join(", ") || "none"}`,
            pool,
          })),
          { placeHolder: "Select the routing pool scope" },
        );
        if (!picked) return;
        const previous = await endpointRegistry.getSelection();
        await endpointRegistry.setSelection({
          scope: { kind: "pool", poolId: picked.pool.id },
          preference: previous?.preference ?? "balanced",
          pinned: null,
          ...(previous?.failover ? { failover: previous.failover } : {}),
        });
        routingChannel.appendLine(
          JSON.stringify({
            type: "pool_scope",
            poolId: picked.pool.id,
            name: picked.pool.name,
          }),
        );
        void vscode.window.showInformationMessage(
          `Champ: routing scope set to pool ${picked.pool.name}.`,
        );
      } catch (err) {
        void vscode.window.showErrorMessage(
          `Champ: failed to set pool scope — ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }),
    vscode.commands.registerCommand("champ.resetToAuto", () => {
      if (smartRouter) {
        smartRouter.resetToAuto();
        void loadProvider();
      }
    }),
    vscode.commands.registerCommand(
      "champ.reloadMcpServer",
      async (serverName?: string) => {
        if (!mcpRegistry) return;
        if (serverName) {
          try {
            await mcpRegistry.reconnect(serverName);
            broadcastMcpStatus();
          } catch {
            // targeted reconnect failed — fall back to full reload
            if (cachedYamlConfig?.mcp?.servers) {
              void mcpRegistry
                .loadServers(cachedYamlConfig.mcp.servers)
                .then(() => broadcastMcpStatus());
            }
          }
        } else if (cachedYamlConfig?.mcp?.servers) {
          void mcpRegistry
            .loadServers(cachedYamlConfig.mcp.servers)
            .then(() => broadcastMcpStatus());
        }
      },
    ),
    vscode.commands.registerCommand(
      "champ.saveMcpConfig",
      async (
        server: {
          name: string;
          transport: string;
          command?: string;
          args?: string[];
          url?: string;
          env?: Record<string, string>;
        },
        action: "add" | "delete",
      ) => {
        const configPath = path.join(os.homedir(), ".champ", "config.yaml");
        let rawConfig = "";
        try {
          rawConfig = new TextDecoder().decode(
            await vscode.workspace.fs.readFile(vscode.Uri.file(configPath)),
          );
        } catch {
          rawConfig = "provider: ollama\n";
        }

        const yaml = require("js-yaml") as typeof import("js-yaml");
        const doc = (yaml.load(rawConfig) as Record<string, unknown>) ?? {};
        if (!doc.mcp) doc.mcp = { servers: [] };
        const mcp = doc.mcp as { servers: unknown[] };
        if (!Array.isArray(mcp.servers)) mcp.servers = [];

        if (action === "add") {
          // Remove existing entry with same name (update case)
          mcp.servers = mcp.servers.filter(
            (s) => (s as { name?: string }).name !== server.name,
          );
          mcp.servers.push(server);
          void vscode.window.showInformationMessage(
            `Champ MCP: server "${server.name}" saved. Reloading…`,
          );
        } else {
          mcp.servers = mcp.servers.filter(
            (s) => (s as { name?: string }).name !== server.name,
          );
          void vscode.window.showInformationMessage(
            `Champ MCP: server "${server.name}" removed.`,
          );
        }

        await vscode.workspace.fs.writeFile(
          vscode.Uri.file(configPath),
          new TextEncoder().encode(yaml.dump(doc)),
        );
        // Hot-reload picks up the change via file watcher automatically
      },
    ),
    vscode.commands.registerCommand(
      "champ.browseMcpServers",
      async (
        preSelectedEntry?: import("./marketplace/mcp-marketplace-client").McpMarketplaceEntry,
      ) => {
        const client = new McpMarketplaceClient();
        void vscode.window.withProgress(
          {
            location: vscode.ProgressLocation.Notification,
            title: "Champ: fetching MCP server catalogue…",
            cancellable: false,
          },
          async () => {
            // When called from the webview marketplace UI with a pre-selected
            // entry, skip the QuickPick and go straight to install.
            let entry: import("./marketplace/mcp-marketplace-client").McpMarketplaceEntry;
            if (preSelectedEntry) {
              entry = preSelectedEntry;
            } else {
              const entries = await client.fetchManifest();
              if (entries.length === 0) {
                void vscode.window.showWarningMessage(
                  "Champ MCP Marketplace: no servers found (check network).",
                );
                return;
              }

              const picks = entries.map((e) => ({
                label: e.name,
                description: e.tags.join(", "),
                detail: e.description,
                entry: e,
              }));

              const selected = await vscode.window.showQuickPick(picks, {
                placeHolder: "Select an MCP server to install",
                matchOnDescription: true,
                matchOnDetail: true,
              });
              if (!selected) return;
              entry = selected.entry;
            }

            // Collect env values from the user if the entry defines env vars.
            const resolvedEnv: Record<string, string> = {};
            for (const [key, hint] of Object.entries(entry.env ?? {})) {
              const value = await vscode.window.showInputBox({
                prompt: `${key}: ${hint}`,
                placeHolder: key,
                ignoreFocusOut: true,
              });
              if (value === undefined) return; // user cancelled
              resolvedEnv[key] = value;
            }

            const newServer = buildMcpServerConfig(entry, resolvedEnv);

            const configPath = path.join(os.homedir(), ".champ", "config.yaml");
            let rawConfig = "";
            try {
              rawConfig = new TextDecoder().decode(
                await vscode.workspace.fs.readFile(vscode.Uri.file(configPath)),
              );
            } catch {
              rawConfig = "provider: ollama\n";
            }

            const yaml = require("js-yaml") as typeof import("js-yaml");
            const doc = (yaml.load(rawConfig) as Record<string, unknown>) ?? {};
            if (!doc.mcp) doc.mcp = { servers: [] };
            const mcp = doc.mcp as { servers: unknown[] };
            if (!Array.isArray(mcp.servers)) mcp.servers = [];

            const { wasUpdate } = upsertMcpServer(
              mcp.servers as import("./mcp/mcp-client").MCPServerConfig[],
              newServer,
            );
            mcp.servers = (
              mcp.servers as import("./mcp/mcp-client").MCPServerConfig[]
            ).map((s) => s);

            await vscode.workspace.fs.writeFile(
              vscode.Uri.file(configPath),
              new TextEncoder().encode(yaml.dump(doc)),
            );

            void vscode.window.showInformationMessage(
              `Champ MCP: server "${entry.name}" ${wasUpdate ? "updated" : "added"}. Reloading…`,
            );
            void vscode.commands.executeCommand(
              "champ.reloadMcpServer",
              entry.name,
            );
          },
        );
      },
    ), // end champ.browseMcpServers
    vscode.commands.registerCommand(
      "champ.runMultiAgent",
      async (prefilledRequest?: string) => {
        if (activeWorkflowSession) {
          void vscode.window.showWarningMessage(
            "Champ: a workflow is already running. Stop it before starting a new one.",
          );
          return;
        }
        const userRequest =
          prefilledRequest ??
          (await vscode.window.showInputBox({
            prompt: "Describe the feature or task for the multi-agent workflow",
            placeHolder:
              "e.g. Add JWT authentication with refresh tokens and tests",
            ignoreFocusOut: true,
          }));
        if (!userRequest) return;

        const provider = inlineProviderRef.current;
        if (provider.name === "not-configured") {
          void vscode.window.showErrorMessage(
            "Champ: configure a provider first.",
          );
          return;
        }
        if (!workflowStore) {
          void vscode.window.showErrorMessage("Champ: no workspace open.");
          return;
        }

        const mode = (context.globalState.get<string>("champ.workflowMode") ??
          "safe") as import("./ui/workflow-store").WorkflowMode;
        const runId = `wf-${Date.now().toString(36)}-${Math.random()
          .toString(36)
          .slice(2, 6)}`;
        const runName = userRequest.slice(0, 60);

        // Lazy-load MultiAgentRunner to reduce activation time
        const { MultiAgentRunner: MAR } =
          await import("./agent/multi-agent-runner.js");
        const runner =
          persistentRunner ??
          MAR.buildDefaultPipeline(
            provider,
            toolRegistry,
            workspaceRoot ?? "",
            indexingService ?? undefined,
          );

        const session = new WorkflowSession(
          workflowStore,
          runner,
          runId,
          runName,
          mode,
        );
        activeWorkflowSession = session;

        const panel = new WorkflowPanel(context.extensionUri);
        panel.setTitle(runName);
        panel.update(session.getSnapshot());

        // Track per-file hunk acceptance for hunk-level apply.
        const acceptedHunks = new Map<string, Set<number>>();

        // Forward panel user-actions to the session.
        panel.onMessage((msg) => {
          if (msg.type === "stop") {
            session.stop();
          } else if (msg.type === "approve") {
            void session.approve();
          } else if (msg.type === "skipAgent") {
            void session.skipAgent();
          } else if (msg.type === "acceptFile") {
            const change = session
              .getSnapshot()
              .filesChanged.find((f) => f.filePath === msg.filePath);
            if (change) {
              session.acceptFile(msg.filePath);
              // Apply the file change to disk.
              void (async () => {
                try {
                  const uri = workspaceRoot
                    ? vscode.Uri.file(path.join(workspaceRoot, msg.filePath))
                    : null;
                  if (uri) {
                    const existing = await Promise.resolve(
                      vscode.workspace.fs.readFile(uri),
                    )
                      .then((d) => new TextDecoder().decode(d))
                      .catch(() => "");
                    let updated: string;
                    const hunksForFile = acceptedHunks.get(msg.filePath);
                    if (
                      hunksForFile !== undefined &&
                      change.oldContent &&
                      change.newContent
                    ) {
                      const hunks = splitIntoHunks(
                        change.oldContent,
                        change.newContent,
                      );
                      updated = applyHunks(change.oldContent, hunks, [
                        ...hunksForFile,
                      ]);
                    } else {
                      updated = existing
                        ? existing.replace(change.oldContent, change.newContent)
                        : change.newContent;
                    }
                    await vscode.workspace.fs.writeFile(
                      uri,
                      new TextEncoder().encode(updated),
                    );
                  }
                } catch (err) {
                  console.warn(
                    `Champ: failed to apply diff to ${msg.filePath}:`,
                    err,
                  );
                }
              })();
            }
          } else if (msg.type === "rejectFile") {
            session.rejectFile(msg.filePath);
          } else if (msg.type === "acceptAll") {
            for (const fc of session
              .getSnapshot()
              .filesChanged.filter((f) => f.status === "pending")) {
              session.acceptFile(fc.filePath);
              acceptedHunks.delete(fc.filePath); // clear per-hunk state on bulk accept
              // Apply to disk
              void (async () => {
                try {
                  const uri = workspaceRoot
                    ? vscode.Uri.file(path.join(workspaceRoot, fc.filePath))
                    : null;
                  if (uri) {
                    const existing = await Promise.resolve(
                      vscode.workspace.fs.readFile(uri),
                    )
                      .then((d) => new TextDecoder().decode(d))
                      .catch(() => "");
                    const updated = existing
                      ? existing.replace(fc.oldContent, fc.newContent)
                      : fc.newContent;
                    await vscode.workspace.fs.writeFile(
                      uri,
                      new TextEncoder().encode(updated),
                    );
                  }
                } catch (err) {
                  console.warn(
                    `Champ: failed to apply diff to ${fc.filePath}:`,
                    err,
                  );
                }
              })();
            }
          } else if (msg.type === "rejectAll") {
            for (const fc of session
              .getSnapshot()
              .filesChanged.filter((f) => f.status === "pending")) {
              session.rejectFile(fc.filePath);
            }
          } else if (msg.type === "acceptHunk") {
            if (!acceptedHunks.has(msg.filePath))
              acceptedHunks.set(msg.filePath, new Set());
            acceptedHunks.get(msg.filePath)!.add(msg.hunkIndex);
          } else if (msg.type === "rejectHunk") {
            if (!acceptedHunks.has(msg.filePath))
              acceptedHunks.set(msg.filePath, new Set());
            acceptedHunks.get(msg.filePath)!.delete(msg.hunkIndex);
          } else if (msg.type === "modeChange") {
            void context.globalState.update("champ.workflowMode", msg.mode);
          }
        });

        // Forward session status changes to the panel.
        session.onStatusChange((run) => {
          panel.update(run);
          void broadcastWorkflowHistory();
          if (
            run.status === "completed" ||
            run.status === "failed" ||
            run.status === "stopped"
          ) {
            activeWorkflowSession = undefined;
          }
        });

        panel.onDidDispose(() => {
          if (activeWorkflowSession === session) {
            session.stop();
            activeWorkflowSession = undefined;
          }
        });

        // Show streamStart in chat. Only include userText when the request
        // came from the ⚡ button (no prefilledRequest) — in Composer mode
        // the chat webview already rendered the user bubble when the message
        // was sent, so adding userText here would duplicate it.
        chatViewProvider?.postMessage({
          type: "streamStart" as never,
          ...(prefilledRequest === undefined ? { userText: userRequest } : {}),
        } as never);

        void session.start(userRequest).then(() => {
          chatViewProvider?.postMessage({ type: "streamEnd" } as never);
        });
      },
    ),
    vscode.commands.registerCommand(
      "champ.openWorkflowRun",
      async (runId: string) => {
        if (!workflowStore) return;
        const runs = await workflowStore.loadAll();
        const run = runs.find((r) => r.id === runId);
        if (!run) {
          void vscode.window.showWarningMessage(
            `Champ: workflow run not found.`,
          );
          return;
        }
        const panel = new WorkflowPanel(context.extensionUri);
        panel.setTitle(run.name);
        panel.update(run);
      },
    ),

    vscode.commands.registerCommand("champ.rerunWorkflow", (_runId: string) => {
      // Re-open the input box so the user can re-run with the same or different request.
      void vscode.commands.executeCommand("champ.runMultiAgent");
    }),

    vscode.commands.registerCommand(
      "champ.runTeam",
      async (teamName?: string) => {
        if (!teamLoader || !workspaceRoot) {
          void vscode.window.showErrorMessage(
            "Champ: open a workspace to use agent teams.",
          );
          return;
        }
        const provider = inlineProviderRef.current;
        if (provider.name === "not-configured") {
          void vscode.window.showErrorMessage(
            "Champ: configure a provider first.",
          );
          return;
        }

        let teams = await teamLoader.loadAll();

        if (teams.length === 0) {
          const choice = await vscode.window.showInformationMessage(
            "No agent teams found in .champ/teams/. Create one from a built-in template?",
            "Create from template",
            "Cancel",
          );
          if (choice === "Create from template") {
            await vscode.commands.executeCommand(
              "champ.createTeamFromTemplate",
            );
            teams = await teamLoader.loadAll();
            if (teams.length === 0) return;
          } else {
            return;
          }
        }

        let selectedTeam = teams.find((t) => t.name === teamName);
        if (!selectedTeam) {
          const pick = await vscode.window.showQuickPick(
            teams.map((t) => ({
              label: t.name,
              description: t.description,
              team: t,
            })),
            { placeHolder: "Select an agent team", title: "Run Agent Team" },
          );
          if (!pick) return;
          selectedTeam = pick.team;
        }

        const userRequest = await vscode.window.showInputBox({
          prompt: `Describe the task for "${selectedTeam.name}"`,
          placeHolder: selectedTeam.description,
          ignoreFocusOut: true,
        });
        if (!userRequest) return;

        const runCount = (activeRunCounts.get(selectedTeam.name) ?? 0) + 1;
        activeRunCounts.set(selectedTeam.name, runCount);
        const panelTitle =
          runCount > 1
            ? `${selectedTeam.name} [${runCount}]`
            : selectedTeam.name;
        const panel = new TeamPanel(context.extensionUri, panelTitle);
        const runner = teamRunner!;
        const abortController = new AbortController();

        const blockedResolvers = new Map<
          string,
          (r: { action: "skip" | "retry"; context?: string }) => void
        >();

        let _isPaused = false;
        let _resumeResolve: (() => void) | null = null;
        const pauseSignal: PauseSignal = {
          get isPaused() {
            return _isPaused;
          },
          waitForResume() {
            return new Promise<void>((resolve) => {
              _resumeResolve = resolve;
              // Unblock immediately if the run is aborted while paused
              abortController.signal.addEventListener(
                "abort",
                () => {
                  _resumeResolve = null;
                  resolve();
                },
                { once: true },
              );
            });
          },
          requestPause() {
            _isPaused = true;
          },
        };

        panel.onMessage((msg) => {
          if (msg.type === "teamStop") {
            abortController.abort();
          } else if (msg.type === "teamSkipAgent") {
            blockedResolvers.get(msg.agentId)?.({ action: "skip" });
            blockedResolvers.delete(msg.agentId);
          } else if (msg.type === "teamRetryAgent") {
            void vscode.window
              .showInputBox({
                prompt: `Additional context for "${msg.agentId}" retry (optional):`,
                placeHolder:
                  "e.g. The database schema is: users(id, email, name)",
                ignoreFocusOut: true,
              })
              .then((ctx) => {
                blockedResolvers.get(msg.agentId)?.({
                  action: "retry",
                  context: ctx || undefined,
                });
                blockedResolvers.delete(msg.agentId);
              });
          } else if (msg.type === "teamPause") {
            pauseSignal.requestPause();
          } else if (msg.type === "teamResume") {
            _isPaused = false;
            const res = _resumeResolve;
            _resumeResolve = null;
            res?.();
          }
        });

        void runner.run(
          selectedTeam,
          userRequest,
          provider,
          toolRegistry,
          buildTeamRunOptions({
            workspaceRoot,
            abortSignal: abortController.signal,
            pauseSignal,
            teamRunStore,
            onBlocked: (agentId, _reason) =>
              new Promise((resolve) => {
                blockedResolvers.set(agentId, resolve);
              }),
            onApprovalRequired: async (agentName: string) => {
              if (selectedTeam!.execution.mode === "auto") return true;
              const choice = await vscode.window.showInformationMessage(
                `Agent Teams: approve "${agentName}" to run?`,
                { modal: false },
                "Approve",
                "Skip",
              );
              return choice === "Approve";
            },
            onEvent: (event) => {
              if (event.type === "state_update" || event.type === "complete") {
                panel.update(event.state);
              } else if (event.type === "agent_stream") {
                panel.streamChunk(event.agentId, event.chunk);
              } else if (event.type === "error") {
                void vscode.window.showErrorMessage(
                  `Team run failed: ${event.message}`,
                );
                panel.update(event.state);
              }
              if (event.type === "complete" || event.type === "error") {
                const currentCount =
                  activeRunCounts.get(selectedTeam!.name) ?? 1;
                if (currentCount <= 1) {
                  activeRunCounts.delete(selectedTeam!.name);
                } else {
                  activeRunCounts.set(selectedTeam!.name, currentCount - 1);
                }
              }
            },
          }),
        );
      },
    ),
    vscode.commands.registerCommand("champ.listTeams", async () => {
      if (!teamLoader) {
        void vscode.window.showErrorMessage("Champ: open a workspace first.");
        return;
      }
      const teams = await teamLoader.loadAll();
      if (teams.length === 0) {
        void vscode.window.showInformationMessage(
          "No agent teams found. Create .champ/teams/*.yaml files to define teams, or run 'Champ: Create Team from Template'.",
        );
        return;
      }
      await vscode.window.showQuickPick(
        teams.map((t) => ({
          label: t.name,
          description: t.description,
          detail: `${t.agents.length} agents • ${t.sourcePath}`,
        })),
        { placeHolder: "Agent teams (read-only)" },
      );
    }),
    vscode.commands.registerCommand("champ.browseTeams", async () => {
      const wsRoot = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
      if (!wsRoot) {
        void vscode.window.showErrorMessage("Champ: No workspace folder open.");
        return;
      }
      // Lazy-load TeamMarketplaceClient to reduce activation time
      const { TeamMarketplaceClient } =
        await import("./marketplace/team-marketplace-client.js");
      const client = new TeamMarketplaceClient();
      let entries: import("./marketplace/team-marketplace-client").MarketplaceEntry[] =
        [];
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: "Fetching team marketplace…",
          cancellable: false,
        },
        async () => {
          entries = await client.fetchManifest();
        },
      );
      if (entries.length === 0) {
        void vscode.window.showWarningMessage(
          "Champ: Marketplace manifest is empty or unreachable.",
        );
        return;
      }
      const picks = entries.map((e) => ({
        label: e.name,
        description: e.tags.join(", "),
        detail: `${e.description}  (by ${e.author})`,
        entry: e,
      }));
      const selected = await vscode.window.showQuickPick(picks, {
        placeHolder: "Select a team to download",
        matchOnDescription: true,
        matchOnDetail: true,
      });
      if (!selected) return;
      const destDir = path.join(wsRoot, ".champ", "teams");
      try {
        const savedPath = await client.downloadTeam(selected.entry, destDir);
        void vscode.window.showInformationMessage(
          `Champ: Downloaded team "${selected.entry.name}" to ${savedPath}`,
        );
      } catch (err) {
        void vscode.window.showErrorMessage(
          `Champ: Failed to download team — ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }),
    vscode.commands.registerCommand("champ.listTeamRuns", async () => {
      if (!teamRunStore) {
        void vscode.window.showErrorMessage("Champ: open a workspace first.");
        return;
      }
      const records = await teamRunStore.loadAll();
      if (records.length === 0) {
        void vscode.window.showInformationMessage(
          "No team run history found. Run a team first with Champ: Run Agent Team.",
        );
        return;
      }
      const pick = await vscode.window.showQuickPick(
        records.map((r) => ({
          label: `${r.state.teamName} — ${r.state.userRequest.slice(0, 50)}`,
          description: new Date(r.state.startTime).toLocaleString(),
          detail: `${r.state.status} · ${r.state.agents.filter((a) => a.status === "done").length}/${r.state.agents.length} agents done`,
          record: r,
        })),
        {
          placeHolder: "Select a team run to review",
          title: "Team Run History",
        },
      );
      if (!pick) return;
      const panel = new TeamPanel(
        context.extensionUri,
        pick.record.state.teamName,
      );
      panel.update(pick.record.state);
    }),
    vscode.commands.registerCommand("champ.quickOpenTeamRun", async () => {
      if (!teamRunStore) {
        void vscode.window.showErrorMessage("Champ: open a workspace first.");
        return;
      }
      const records = await teamRunStore.loadAll();
      if (records.length === 0) {
        void vscode.window.showInformationMessage("No team run history.");
        return;
      }
      const items = records.slice(0, 10).map((r) => ({
        label: r.state.teamName,
        description: `${r.state.status} · ${new Date(r.state.startTime).toLocaleString()}`,
        detail: `${r.state.agents.length} agents · ${(r.state.totalTokens ?? 0).toLocaleString()} tokens`,
        runId: r.state.runId,
        state: r.state,
      }));
      const picked = await vscode.window.showQuickPick(items, {
        title: "Recent Team Runs",
        placeHolder: "Select a run to open",
      });
      if (!picked) return;
      const viewPanel = new TeamPanel(context.extensionUri, picked.label);
      viewPanel.update(picked.state);
    }),
    vscode.commands.registerCommand(
      "champ.resumeTeamRun",
      async (runId?: string) => {
        if (!teamLoader || !workspaceRoot || !teamRunStore) {
          void vscode.window.showErrorMessage("Champ: open a workspace first.");
          return;
        }
        const provider = inlineProviderRef.current;
        if (provider.name === "not-configured") {
          void vscode.window.showErrorMessage(
            "Champ: configure a provider first.",
          );
          return;
        }

        let targetRunId = runId;
        if (!targetRunId) {
          const records = await teamRunStore.loadAll();
          const incomplete = records.filter(
            (r) => r.state.status === "failed" || r.state.status === "paused",
          );
          if (incomplete.length === 0) {
            void vscode.window.showInformationMessage(
              "Champ: no incomplete team runs to resume.",
            );
            return;
          }
          const pick = await vscode.window.showQuickPick(
            incomplete.map((r) => ({
              label: `${r.state.teamName} — ${r.state.userRequest.slice(0, 50)}`,
              description: `${r.state.status} · ${new Date(r.state.startTime).toLocaleString()}`,
              runId: r.state.runId,
            })),
            { placeHolder: "Select a run to resume", title: "Resume Team Run" },
          );
          if (!pick) return;
          targetRunId = pick.runId;
        }

        const record = await teamRunStore.load(targetRunId);
        if (!record) {
          void vscode.window.showErrorMessage(
            `Champ: run ${targetRunId} not found.`,
          );
          return;
        }

        const teams = await teamLoader.loadAll();
        const team = teams.find((t) => t.name === record.state.teamName);
        if (!team) {
          void vscode.window.showErrorMessage(
            `Champ: team "${record.state.teamName}" not found. Ensure the YAML file exists.`,
          );
          return;
        }

        const panel = new TeamPanel(context.extensionUri, team.name);
        const runner = teamRunner!;
        const abortController = new AbortController();
        const resumeBlockedResolvers = new Map<
          string,
          (r: { action: "skip" | "retry"; context?: string }) => void
        >();

        panel.onMessage((msg: import("./ui/team-panel").TeamPanelMessage) => {
          if (msg.type === "teamStop") {
            abortController.abort();
          } else if (msg.type === "teamSkipAgent") {
            resumeBlockedResolvers.get(msg.agentId)?.({ action: "skip" });
            resumeBlockedResolvers.delete(msg.agentId);
          } else if (msg.type === "teamRetryAgent") {
            void vscode.window
              .showInputBox({
                prompt: `Additional context for "${msg.agentId}" retry (optional):`,
                placeHolder:
                  "e.g. The database schema is: users(id, email, name)",
                ignoreFocusOut: true,
              })
              .then((ctx) => {
                resumeBlockedResolvers.get(msg.agentId)?.({
                  action: "retry",
                  context: ctx || undefined,
                });
                resumeBlockedResolvers.delete(msg.agentId);
              });
          }
        });

        void runner
          .resumeFromCheckpoint(
            team,
            targetRunId,
            workspaceRoot,
            provider,
            toolRegistry,
            buildTeamRunOptions({
              workspaceRoot,
              abortSignal: abortController.signal,
              teamRunStore,
              onBlocked: (agentId, _reason) =>
                new Promise((resolve) => {
                  resumeBlockedResolvers.set(agentId, resolve);
                }),
              onEvent: (event) => {
                if (
                  event.type === "state_update" ||
                  event.type === "complete"
                ) {
                  panel.update(event.state);
                }
              },
            }),
          )
          .catch((err: Error) => {
            void vscode.window.showErrorMessage(
              `Champ: resume failed — ${err.message}`,
            );
          });
      },
    ),
    vscode.commands.registerCommand(
      "champ.rerunTeam",
      async (runId?: string) => {
        if (!teamRunStore || !teamLoader || !workspaceRoot) {
          void vscode.window.showErrorMessage("Champ: open a workspace first.");
          return;
        }
        const provider = inlineProviderRef.current;
        if (provider.name === "not-configured") {
          void vscode.window.showErrorMessage(
            "Champ: configure a provider first.",
          );
          return;
        }
        let targetRunId = runId;
        if (!targetRunId) {
          const records = await teamRunStore.loadAll();
          if (records.length === 0) {
            void vscode.window.showInformationMessage(
              "Champ: no team run history.",
            );
            return;
          }
          const pick = await vscode.window.showQuickPick(
            records.map((r) => ({
              label: `${r.state.teamName} — ${r.state.userRequest.slice(0, 50)}`,
              description: `${r.state.status} · ${new Date(r.state.startTime).toLocaleString()}`,
              runId: r.state.runId,
            })),
            { placeHolder: "Select a run to re-run", title: "Re-run Team" },
          );
          if (!pick) return;
          targetRunId = pick.runId;
        }
        const record = await teamRunStore.load(targetRunId);
        if (!record) {
          void vscode.window.showErrorMessage(
            `Champ: run ${targetRunId} not found.`,
          );
          return;
        }
        const teams = await teamLoader.loadAll();
        const team = teams.find((t) => t.name === record.state.teamName);
        if (!team) {
          void vscode.window.showErrorMessage(
            `Champ: team "${record.state.teamName}" not found.`,
          );
          return;
        }
        const rerunEstimate = estimateTeamCost(team);
        const rerunConfirmLabel = `Re-run (${rerunEstimate.estimatedCostUsd} est.)`;
        const ok = await vscode.window.showInformationMessage(
          `Re-run "${team.name}" with: "${record.state.userRequest.slice(0, 80)}"\nEst: ${rerunEstimate.estimatedCostUsd}`,
          { modal: false },
          rerunConfirmLabel,
          "Cancel",
        );
        if (ok !== rerunConfirmLabel) return;

        const rerunPanel = new TeamPanel(context.extensionUri, team.name);
        rerunPanel.showCostEstimate({ ...rerunEstimate, teamName: team.name });
        const rerunRunner = teamRunner!;
        const rerunAbortController = new AbortController();
        rerunPanel.onMessage(
          (msg: import("./ui/team-panel").TeamPanelMessage) => {
            if (msg.type === "teamStop") rerunAbortController.abort();
          },
        );
        void rerunRunner.run(
          team,
          record.state.userRequest,
          provider,
          toolRegistry,
          buildTeamRunOptions({
            workspaceRoot,
            abortSignal: rerunAbortController.signal,
            teamRunStore,
            onEvent: (event) => {
              if (event.type === "state_update" || event.type === "complete") {
                rerunPanel.update(event.state);
                if (event.type === "complete")
                  rerunPanel.setRunId(event.state.runId);
              } else if (event.type === "agent_stream") {
                rerunPanel.streamChunk(event.agentId, event.chunk);
              } else if (event.type === "error") {
                void vscode.window.showErrorMessage(
                  `Re-run failed: ${event.message}`,
                );
                rerunPanel.update(event.state);
              }
            },
          }),
        );
      },
    ),
    vscode.commands.registerCommand(
      "champ.createTeamFromTemplate",
      async () => {
        if (!workspaceRoot) {
          void vscode.window.showErrorMessage("Champ: open a workspace first.");
          return;
        }
        const templates = [
          {
            label: "DevOps Platform Team",
            description:
              "Infrastructure, CI/CD, security, monitoring specialists",
            file: "devops-platform",
          },
          {
            label: "Fullstack Feature Team",
            description: "Backend, frontend, tests, and docs specialists",
            file: "fullstack-feature",
          },
          {
            label: "Code Review Team",
            description:
              "Security, performance, and style reviewers — analysis only",
            file: "code-review",
          },
          {
            label: "SRE Incident Response",
            description:
              "Root cause analysis, mitigation, and postmortem writing",
            file: "incident-response",
          },
        ];
        const pick = await vscode.window.showQuickPick(templates, {
          placeHolder: "Choose a team template",
          title: "Create Agent Team from Template",
        });
        if (!pick) return;

        const srcPath = vscode.Uri.joinPath(
          context.extensionUri,
          ".champ",
          "templates",
          "teams",
          `${pick.file}.yaml`,
        );
        const destDir = vscode.Uri.file(
          path.join(workspaceRoot, ".champ", "teams"),
        );
        const destPath = vscode.Uri.joinPath(destDir, `${pick.file}.yaml`);
        try {
          await vscode.workspace.fs.createDirectory(destDir);
          await vscode.workspace.fs.copy(srcPath, destPath, {
            overwrite: false,
          });
          const doc = await vscode.workspace.openTextDocument(destPath);
          await vscode.window.showTextDocument(doc);
          void vscode.window.showInformationMessage(
            `Team "${pick.label}" created at .champ/teams/${pick.file}.yaml — customise it then run Champ: Run Agent Team.`,
          );
        } catch (err) {
          void vscode.window.showErrorMessage(
            `Failed to create team: ${err instanceof Error ? err.message : String(err)}`,
          );
        }
      },
    ),

    vscode.commands.registerCommand("champ.showAnalytics", () => {
      if (!lastAnalyticsReport) {
        void vscode.window.showInformationMessage(
          "Champ: no analytics data yet — send a message first.",
        );
        return;
      }
      const channel = analyticsChannel!;
      channel.clear();
      channel.appendLine("# Champ Analytics Report");
      channel.appendLine("");
      channel.appendLine(`Run ID:     ${lastAnalyticsReport.runId}`);
      channel.appendLine(
        `Start:      ${new Date(lastAnalyticsReport.startTime).toLocaleTimeString()}`,
      );
      channel.appendLine(
        `Duration:   ${(lastAnalyticsReport.totalDurationMs / 1000).toFixed(1)}s`,
      );
      channel.appendLine(`Tokens in:  ${lastAnalyticsReport.totalInputTokens}`);
      channel.appendLine(
        `Tokens out: ${lastAnalyticsReport.totalOutputTokens}`,
      );
      channel.appendLine(`Success:    ${lastAnalyticsReport.success}`);
      channel.appendLine("");
      channel.appendLine("## Per-agent tasks");
      for (const a of lastAnalyticsReport.agents) {
        channel.appendLine(
          `  ${a.success ? "✓" : "✗"} ${a.agentName.padEnd(14)} ${(a.durationMs / 1000).toFixed(1)}s  in=${a.inputTokens}  out=${a.outputTokens}  tools=${a.toolCalls.length}`,
        );
        for (const t of a.toolCalls) {
          channel.appendLine(
            `      [${t.success ? "ok" : "fail"}] ${t.toolName.padEnd(20)} ${t.durationMs}ms`,
          );
        }
      }
      channel.show(true);
    }),

    vscode.commands.registerCommand("champ.inlineEdit", async () => {
      const editor = vscode.window.activeTextEditor;
      if (!editor) {
        void vscode.window.showErrorMessage(
          "Champ: open a file to use inline edit.",
        );
        return;
      }

      const provider = inlineProviderRef.current;
      if (provider.name === "not-configured") {
        void vscode.window.showErrorMessage(
          "Champ: configure a provider first.",
        );
        return;
      }

      const selection = editor.selection;
      const hasSelection = !selection.isEmpty;
      const targetRange = hasSelection
        ? selection
        : editor.document.lineAt(selection.active.line).range;
      const targetText = editor.document.getText(targetRange);

      if (targetText.split("\n").length > 500) {
        void vscode.window.showWarningMessage(
          "Champ: selection too large for inline edit (max 500 lines). Please select a smaller range.",
        );
        return;
      }

      // 3 lines of surrounding context
      const startLine = Math.max(0, targetRange.start.line - 3);
      const endLine = Math.min(
        editor.document.lineCount - 1,
        targetRange.end.line + 3,
      );
      const contextRange = new vscode.Range(
        startLine,
        0,
        endLine,
        editor.document.lineAt(endLine).text.length,
      );
      const contextText = editor.document.getText(contextRange);

      const instruction = await vscode.window.showInputBox({
        prompt: "What should I do with this code?",
        placeHolder: "e.g. add error handling, convert to async/await",
        ignoreFocusOut: true,
      });
      if (!instruction) return;

      const lang = editor.document.languageId;
      const systemPrompt = `You are an inline code editor for ${lang}. Return ONLY the replacement code. No explanations, no markdown fences, no surrounding text. Preserve indentation.`;
      const userMessage = `Context:\n\`\`\`${lang}\n${contextText}\n\`\`\`\n\nCode to edit:\n\`\`\`${lang}\n${targetText}\n\`\`\`\n\nInstruction: ${instruction}`;

      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: "Champ: generating edit…",
          cancellable: true,
        },
        async (_, token) => {
          const abort = new AbortController();
          token.onCancellationRequested(() => abort.abort());

          let replacement = "";
          try {
            for await (const delta of provider.chat(
              [
                { role: "system", content: systemPrompt },
                { role: "user", content: userMessage },
              ],
              { abortSignal: abort.signal },
            )) {
              if (delta.type === "text" && delta.text)
                replacement += delta.text;
              if (delta.type === "done") break;
            }
          } catch (err) {
            if ((err as Error).name !== "AbortError") {
              void vscode.window.showErrorMessage(
                `Champ inline edit failed: ${err instanceof Error ? err.message : String(err)}`,
              );
            }
            return;
          }

          // Strip accidental markdown fences
          replacement = replacement
            .replace(/^```[\w]*\n?/, "")
            .replace(/\n?```$/, "")
            .trim();

          // Register content provider for diff "after" side
          const originalUri = editor.document.uri;
          const diffScheme = "champ-inline-edit";
          const diffUri = originalUri.with({ scheme: diffScheme });

          const fullText = editor.document.getText();
          const selStart = editor.document.offsetAt(targetRange.start);
          const selEnd = editor.document.offsetAt(targetRange.end);
          const previewContent =
            fullText.slice(0, selStart) + replacement + fullText.slice(selEnd);

          const disposable =
            vscode.workspace.registerTextDocumentContentProvider(diffScheme, {
              provideTextDocumentContent: () => previewContent,
            });

          await vscode.commands.executeCommand(
            "vscode.diff",
            originalUri,
            diffUri,
            `Champ: ${instruction.slice(0, 40)}`,
            { preview: true },
          );

          const choice = await vscode.window.showInformationMessage(
            "Apply this edit?",
            { modal: false },
            "Apply",
            "Discard",
          );

          disposable.dispose();

          if (choice === "Apply") {
            const editSuccess = await editor.edit((editBuilder) => {
              editBuilder.replace(targetRange, replacement);
            });
            if (editSuccess) {
              void vscode.window.showInformationMessage(
                "Champ: inline edit applied.",
              );
            }
          }
        },
      );
    }),
  );

  // ---- Config loader (YAML-only since #118; single user config since #126) -
  /**
   * Resolve the effective ChampConfig from `~/.champ/config.yaml`. This is
   * the single source of configuration — no workspace-level file is read.
   *
   * Returns null when no usable config exists — the loader path is then
   * skipped and loadProvider surfaces the "run Champ: Configure Provider"
   * hint. Errors during YAML parsing are surfaced to the user but do not
   * crash activation.
   */
  // Last resolution outcome, for Show Effective Config (#115).
  let lastLayeredInfo: {
    result: import("./config/config-loader").LayeredResult;
    userPath: string;
  } | null = null;

  const resolveConfig = async (): Promise<ChampConfig | null> => {
    const userPath = path.join(os.homedir(), ".champ", "config.yaml");

    // Read raw bytes only — parse errors are surfaced to the user.
    let raw: string | null;
    try {
      raw = new TextDecoder().decode(
        await vscode.workspace.fs.readFile(vscode.Uri.file(userPath)),
      );
    } catch {
      return null; // missing file — no config yet
    }

    let result: import("./config/config-loader").LayeredResult;
    try {
      result = resolveLayered({ userText: raw, source: "auto" });
    } catch (err) {
      void vscode.window.showErrorMessage(
        `Champ: ${err instanceof Error ? err.message : String(err)}`,
      );
      return null;
    }

    lastLayeredInfo = { result, userPath };

    if (!result.config) return null;
    return ConfigLoader.withDefaults(ConfigLoader.substituteEnv(result.config));
  };

  // ---- Provider loader (callable on demand) ---------------------------
  /** Mutex: prevents concurrent loadProvider() calls from racing. */
  let providerLoadInFlight: Promise<void> | null = null;
  /**
   * Try to (re)load the active provider. On success, hot-swaps it into
   * the agent controller, inline completion provider, and status bar.
   * On failure, leaves the stub in place and surfaces the error in the
   * chat panel + status bar.
   *
   * YAML config (.champ/config.yaml, then ~/.champ/config.yaml) is
   * the only source since #118. If none is present, surfaces the
   * "Run Champ: Configure Provider" hint.
   *
   * Concurrent calls are deduplicated — the second caller receives
   * the same promise as the first, preventing config/race corruption.
   */
  const loadProvider = async (): Promise<void> => {
    if (providerLoadInFlight) return providerLoadInFlight;
    providerLoadInFlight = loadProviderInner();
    try {
      await providerLoadInFlight;
    } finally {
      providerLoadInFlight = null;
    }
  };

  const loadProviderInner = async (): Promise<void> => {
    setStatusLoading();
    // Preserve the last known model list during reload — don't wipe available[]
    // to empty, which causes the picker to appear blank for up to 5 seconds
    // (discovery duration) while the user tries to select another model.
    // Include config-fallback models so the picker is never empty during reload.
    // Previously this excluded config-fallback, causing blank picker for users
    // whose models only came from config (not live discovery).
    const lastAvailable =
      smartRouter
        ?.getModels()
        .filter((m) => !m.capabilities.includes("embedding"))
        .map((m) => ({
          providerName: m.providerName,
          modelName: m.id,
          label: `${m.id} (${m.providerName})`,
        })) ?? [];
    chatViewProvider?.broadcastProviderStatus({
      state: "loading",
      available: lastAvailable,
    });
    let yamlConfig: ChampConfig | null = null;
    // Cache for onWebviewReady re-broadcast.
    try {
      yamlConfig = await resolveConfig();
      cachedYamlConfig = yamlConfig;
      smartRouter?.setTieBreak(yamlConfig?.routing?.tieBreak ?? "model-id");
      if (lastLayeredInfo?.result) {
        const { result } = lastLayeredInfo;
        const activeName = yamlConfig?.provider;
        const activeModel = activeName
          ? yamlConfig?.providers?.[activeName]?.model
          : undefined;
        console.log(
          `Champ config: source=${result.usedSource} provider=${activeName ?? "(none)"} model=${activeModel ?? "(none)"}`,
        );
      }
      // Load project rules from .champ/rules/*.md (trusted workspaces only)
      const activeRulesFolder = resolveActiveWorkspaceFolder();
      rulesEngine.clearProjectRules();
      if (activeRulesFolder && vscode.workspace.isTrusted) {
        const rulesDir = path.join(activeRulesFolder, ".champ", "rules");
        await rulesEngine.loadRulesFromDirectory(rulesDir).catch((err) => {
          console.warn(`Champ: failed to load rules from ${rulesDir}:`, err);
        });
      }
      rulesEngine.setUserRules(cachedYamlConfig?.userRules ?? "");
      // Wire active rules (including auto-attached rules for the active file)
      // into the main controller and every session controller.
      syncActiveRules();
      if (memoryBank) agentController.setMemoryBank(memoryBank);
      agentController.setGlobalMemoryBank(globalMemoryBank);
      agentManager?.listSessions(true).forEach((meta) => {
        const sess = agentManager!.getSession(meta.id);
        if (sess) {
          if (memoryBank) sess.controller.setMemoryBank(memoryBank);
          sess.controller.setGlobalMemoryBank(globalMemoryBank);
        }
      });
      const registryDoc = await endpointRegistry
        .readDocument()
        .catch(() => null);
      const resolvedSelection = registryDoc
        ? modelSelection.resolveFromDocument(registryDoc, {
            task: "default",
            workspaceDir: workspaceRoot,
            routingRules: yamlConfig?.routing?.rules,
            tieBreak: yamlConfig?.routing?.tieBreak,
          })
        : null;
      const registryEndpoints = registryDoc?.endpoints ?? [];

      const rawProvider = resolvedSelection
        ? await factory.createFromEndpoint(resolvedSelection.endpoint, {
            model:
              resolvedSelection.model ||
              yamlConfig?.providers?.[resolvedSelection.endpoint.provider]
                ?.model ||
              catalogEntry(resolvedSelection.endpoint.provider).defaultModel ||
              "default",
            secretProvider: {
              get: (key) =>
                endpointCredentials.get({ kind: "keyring", id: key }),
            },
          })
        : yamlConfig
          ? await factory.createFromChampConfig(yamlConfig, context.secrets)
          : (() => {
              throw new Error(
                "No Champ configuration found. Run 'Champ: Configure Provider' or create ~/.champ/config.yaml.",
              );
            })();
      // Wrap primary provider in a CircuitBreaker so repeated failures stop
      // hammering a known-bad endpoint.
      const wrappedPrimary = new CircuitBreaker(rawProvider);
      // If fallback providers are configured, build a FallbackProvider chain
      // where each provider is individually wrapped in its own CircuitBreaker.
      let newProvider: LLMProvider;
      if (yamlConfig?.fallback?.providers?.length) {
        const fallbackProviders: LLMProvider[] = [wrappedPrimary];
        for (const fallbackName of yamlConfig.fallback.providers) {
          try {
            const fallbackBase = await factory.createFromChampConfig(
              {
                ...yamlConfig,
                provider:
                  fallbackName as import("./config/config-loader").ProviderName,
              },
              context.secrets,
            );
            fallbackProviders.push(new CircuitBreaker(fallbackBase));
          } catch (err) {
            console.warn(
              `Champ: failed to create fallback provider "${fallbackName}":`,
              err,
            );
          }
        }
        newProvider =
          fallbackProviders.length > 1
            ? new FallbackProvider(
                fallbackProviders,
                yamlConfig.fallback.maxRetries ?? 1,
              )
            : wrappedPrimary;
      } else {
        newProvider = wrappedPrimary;
      }
      // Wrap in RateLimitedProvider if a requestsPerMinute limit is configured.
      if (yamlConfig?.rateLimit?.requestsPerMinute) {
        const rateLimited = new RateLimitedProvider(
          newProvider,
          yamlConfig.rateLimit,
        );
        rateLimited.setWarningCallback((used, limit) => {
          void vscode.window.showWarningMessage(
            `Champ: ${used}/${limit} API requests used in the last 60 seconds. Approaching rate limit.`,
          );
        });
        newProvider = rateLimited;
      }

      // Probe connectivity for local providers (ollama, llamacpp, vllm).
      // This surfaces connectivity errors during init, not on first chat message.
      const probeLocalProvider = async (): Promise<void> => {
        // Unwrap all provider wrappers to get the actual underlying provider.
        let providerToProbe: LLMProvider = newProvider;

        // Unwrap RateLimitedProvider
        if (providerToProbe instanceof RateLimitedProvider) {
          providerToProbe = (providerToProbe as any).inner;
        }

        // Unwrap FallbackProvider to get the first provider in the chain
        if (providerToProbe instanceof FallbackProvider) {
          providerToProbe = (providerToProbe as any).providers[0];
        }

        const providerName = providerToProbe.name.toLowerCase();
        if (
          !["ollama", "llamacpp", "vllm", "openai-compatible"].includes(
            providerName,
          )
        )
          return;

        // Extract baseUrl from the resolved registry endpoint or YAML config.
        const providerConfig =
          yamlConfig?.providers?.[
            providerName as keyof typeof yamlConfig.providers
          ];
        const baseUrl =
          resolvedSelection?.endpoint.baseUrl ??
          (providerConfig as any)?.baseUrl;
        if (!baseUrl) return;

        // Normalised URL (no double /v1) + auth from the registry/YAML entry: the
        // old probe sent no Authorization header, so any server requiring
        // a key returned 401 and the provider was declared unreachable
        // even though chat itself would have worked.
        const url = buildProbeUrl(baseUrl, providerName);
        const headers: Record<string, string> = {};
        const probeKey =
          (resolvedSelection?.endpoint.credential
            ? await endpointCredentials.get(
                resolvedSelection.endpoint.credential,
              )
            : undefined) ?? (providerConfig as any)?.apiKey;
        if (probeKey) {
          headers.Authorization = `Bearer ${probeKey}`;
        }

        try {
          const controller = new AbortController();
          const timeoutId = setTimeout(() => controller.abort(), 3_000);
          const response = await fetch(url, {
            signal: controller.signal,
            method: "GET",
            headers,
          });
          clearTimeout(timeoutId);
          if (!response.ok) {
            throw new Error(`HTTP ${response.status}`);
          }
        } catch (err) {
          const errMsg = err instanceof Error ? err.message : String(err);
          throw new Error(`Cannot reach ${providerName} at ${url} — ${errMsg}`);
        }
      };

      await probeLocalProvider();

      // Apply mode and userRules from YAML if present.
      if (yamlConfig?.agent?.defaultMode) {
        agentController.setMode(yamlConfig.agent.defaultMode);
      }
      const guardEnabled = yamlConfig?.agent?.promptGuard?.enabled !== false;
      agentController.setPromptGuardEnabled(guardEnabled);
      agentManager?.listSessions(true).forEach((meta) => {
        agentManager!
          .getSession(meta.id)
          ?.controller.setPromptGuardEnabled(guardEnabled);
      });

      // One shared budget across the main controller and every session so
      // per-day limits cannot be bypassed by opening a new chat tab.
      const budget = yamlConfig?.agent?.budget
        ? new BudgetEnforcer(yamlConfig.agent.budget, {
            ledger: new FileBudgetLedger(
              path.join(context.globalStorageUri.fsPath, "budget-ledger.json"),
            ),
            project: workspaceRoot,
          })
        : undefined;
      activeBudgetRef.current = budget;
      agentController.setBudget(budget);
      agentManager?.setBudget(budget);
      const budgetRemaining = budget?.remaining();
      const modelInfo = newProvider.modelInfo();
      const routingMode =
        yamlConfig?.routing?.mode === "manual" ? "manual" : "auto";
      chatViewProvider?.updateOperationalStatus({
        routing: {
          mode: routingMode,
          reason:
            routingMode === "manual"
              ? "manual selection"
              : "smart routing active",
        },
        context: {
          limitTokens: modelInfo.contextWindow,
          remainingTokens: Math.max(
            0,
            modelInfo.contextWindow -
              (chatViewProvider?.getOperationalStatus().context.usedTokens ??
                0),
          ),
        },
        execution: probeExecutionStatus(),
        ...(budgetRemaining
          ? {
              budget: {
                consumedTokens: budgetRemaining.consumedTokens,
                remainingTokens: budgetRemaining.remainingTokens,
                consumedUsd: budgetRemaining.consumedUsd,
                remainingUsd: budgetRemaining.remainingUsd,
                limitLabel: budgetRemaining.limitLabel,
              },
            }
          : {}),
      });
      // Replace any prior real provider in the registry.
      try {
        providerRegistry?.unregister(inlineProviderRef.current.name);
      } catch {
        // First load — nothing to unregister.
      }
      providerRegistry?.register(newProvider);
      agentController.setProvider(newProvider);
      // Push the new provider into all session controllers too.
      agentManager?.swapProvider(newProvider);
      // Wire a fresh AgentAnalytics instance into every session's controller.
      sessionAnalytics = new AgentAnalytics();
      agentManager?.listSessions(true).forEach((meta) => {
        const sess = agentManager!.getSession(meta.id);
        sess?.controller.setAnalytics(sessionAnalytics!, "champ");
      });
      // Refresh cloud key status so the model picker reflects current key state.
      // Parallelize — 3 independent SecretStorage reads.
      const [claudeKey, openaiKey, geminiKey] = await Promise.all([
        context.secrets.get("champ.claude.apiKey"),
        context.secrets.get("champ.openai.apiKey"),
        context.secrets.get("champ.gemini.apiKey"),
      ]);
      cloudKeyStatus.set("claude", !!claudeKey);
      cloudKeyStatus.set("openai", !!openaiKey);
      cloudKeyStatus.set("gemini", !!geminiKey);

      inlineProvider.setProvider(newProvider);
      inlineProviderRef.current = newProvider;
      lastProviderError = null; // Clear cached error on successful load
      // If YAML or EndpointRegistry configures a separate completion model, wire it.
      const completionSelection = registryDoc
        ? modelSelection.resolveFromDocument(registryDoc, {
            task: "completion",
            workspaceDir: workspaceRoot,
            routingRules: yamlConfig?.routing?.rules,
            tieBreak: yamlConfig?.routing?.tieBreak,
          })
        : null;
      if (
        yamlConfig?.autocomplete?.provider &&
        yamlConfig.autocomplete.provider !== newProvider.name
      ) {
        try {
          const acProvider = await factory.createFromChampConfig(
            {
              ...yamlConfig,
              provider: yamlConfig.autocomplete
                .provider as import("./config/config-loader").ProviderName,
            },
            context.secrets,
          );
          const acModel = yamlConfig.autocomplete.model;
          inlineProvider.setProvider(
            acModel && acProvider.withModel
              ? acProvider.withModel(acModel)
              : acProvider,
          );
        } catch {
          // Autocomplete provider unavailable — keep main provider.
        }
      } else if (
        yamlConfig?.autocomplete?.model &&
        yamlConfig.autocomplete.model !== newProvider.config.model
      ) {
        const acProvider = newProvider.withModel?.(
          yamlConfig.autocomplete.model,
        );
        if (acProvider) inlineProvider.setProvider(acProvider);
      } else if (
        completionSelection &&
        (completionSelection.endpoint.id !== resolvedSelection?.endpoint.id ||
          completionSelection.model !== newProvider.config.model)
      ) {
        try {
          const acProvider = await factory.createFromEndpoint(
            completionSelection.endpoint,
            {
              model: completionSelection.model,
              secretProvider: {
                get: (key) =>
                  endpointCredentials.get({ kind: "keyring", id: key }),
              },
            },
          );
          inlineProvider.setProvider(acProvider);
        } catch {
          // Autocomplete endpoint unavailable — keep main provider.
        }
      } else if (!yamlConfig) {
        // No YAML config: apply the VS Code setting champ.autocomplete.model
        // (default: "qwen2.5-coder:1.5b"). This was defined in package.json
        // but never read — meaning users without YAML got the main chat model
        // (Claude/GPT-4) doing FIM completions with garbage output.
        const vsAcModel = vscode.workspace
          .getConfiguration("champ")
          .get<string>("autocomplete.model", "");
        if (vsAcModel && vsAcModel !== newProvider.config.model) {
          const acProvider = newProvider.withModel?.(vsAcModel);
          if (acProvider) inlineProvider.setProvider(acProvider);
        }
      }
      setStatusReady(newProvider);
      // Broadcast a minimal status immediately (SmartRouter's onChange
      // will replace the model list once discovery completes with only
      // the models from reachable providers).
      chatViewProvider?.broadcastProviderStatus({
        state: "ready",
        providerName: newProvider.name,
        modelName: newProvider.config.model,
        available: [],
      });
      // Only replay history if the active session already has messages —
      // don't broadcast an empty history and wipe the UI mid-conversation.
      const activeHistory =
        agentManager?.getActive()?.controller.getHistory() ?? [];
      chatViewProvider?.postMessage({
        type: "conversationHistory",
        messages: activeHistory,
      });
      // Register all configured providers with SmartRouter — each gets
      // its OWN provider instance so routing actually switches backends.
      if (smartRouter) {
        const endpointProviders = new Map<
          string,
          { provider: LLMProvider; name: string; type: string }
        >();
        if (resolvedSelection) {
          endpointProviders.set(resolvedSelection.endpoint.id, {
            provider: newProvider,
            name: newProvider.name,
            type: resolvedSelection.endpoint.provider,
          });
        }
        smartRouter.registerProvider(
          newProvider.name,
          newProvider,
          newProvider.name,
          resolvedSelection?.endpoint.baseUrl ??
            yamlConfig?.providers?.[
              newProvider.name as keyof typeof yamlConfig.providers
            ]?.baseUrl ??
            (newProvider.config as { baseUrl?: string }).baseUrl,
        );
        for (const ep of registryEndpoints) {
          if (
            !ep.enabled ||
            !ep.baseUrl ||
            ep.id === resolvedSelection?.endpoint.id
          ) {
            continue;
          }
          try {
            const epProvider = await factory.createFromEndpoint(ep, {
              model:
                ep.models[0]?.id ||
                catalogEntry(ep.provider).defaultModel ||
                "default",
              secretProvider: {
                get: (key) =>
                  endpointCredentials.get({ kind: "keyring", id: key }),
              },
            });
            smartRouter.registerProvider(
              ep.name,
              epProvider,
              ep.provider,
              ep.baseUrl,
            );
            endpointProviders.set(ep.id, {
              provider: epProvider,
              name: ep.name,
              type: ep.provider,
            });
          } catch {
            // Endpoint construction failed — skip.
          }
        }
        if (yamlConfig?.providers) {
          for (const [pName, pConf] of Object.entries(yamlConfig.providers)) {
            if (!pConf?.baseUrl || pName === newProvider.name) continue;
            // Create a dedicated provider instance for this backend.
            try {
              const otherProvider = await factory.createFromChampConfig(
                {
                  ...yamlConfig,
                  provider:
                    pName as import("./config/config-loader").ProviderName,
                },
                context.secrets,
              );
              smartRouter.registerProvider(
                pName,
                otherProvider,
                pName,
                pConf.baseUrl,
              );
            } catch {
              // Provider creation failed — skip (will show as offline).
            }
          }
        }
        // Apply routing mode & task overrides from shared registry + YAML.
        const activeWsRef = workspaceRoot
          ? readWorkspaceProviderRef(workspaceRoot)
          : null;
        if (activeWsRef?.endpoint) {
          smartRouter.setMode("manual");
          smartRouter.setActiveProvider(
            resolvedSelection?.endpoint.provider ?? null,
          );
        } else if (resolvedSelection?.routingMode === "manual") {
          smartRouter.setMode("manual");
          smartRouter.setActiveProvider(
            resolvedSelection?.endpoint.provider ??
              yamlConfig?.provider ??
              null,
          );
        } else {
          smartRouter.setActiveProvider(
            registryDoc?.endpoints.length
              ? null
              : (yamlConfig?.provider ?? null),
          );
        }
        if (registryDoc?.assignments) {
          for (const taskKey of [
            "coding",
            "chat",
            "completion",
            "embedding",
          ] as const) {
            const assign = registryDoc.assignments[taskKey];
            if (assign?.model) {
              smartRouter.setTaskModel(taskKey, assign.model);
            }
          }
        }
        if (yamlConfig?.routing) {
          // routing.mode: smart unlocks full cross-provider routing.
          if (yamlConfig.routing.mode === "smart")
            smartRouter.setActiveProvider(null);
          const { mode, coding, chat, completion, embedding, rules } =
            yamlConfig.routing;
          if (mode) smartRouter.setMode(mode);
          if (coding !== undefined)
            smartRouter.setTaskModel("coding", coding ?? null);
          if (chat !== undefined)
            smartRouter.setTaskModel("chat", chat ?? null);
          if (completion !== undefined)
            smartRouter.setTaskModel("completion", completion ?? null);
          if (embedding !== undefined)
            smartRouter.setTaskModel("embedding", embedding ?? null);
          smartRouter.setRoutingRules(rules ?? []);
        }
        // After discovery completes, register configured model as static fallback
        // for any provider that returned 0 models (server offline/slow at startup).
        const unsubFallback = smartRouter.onChange(() => {
          unsubFallback();
          if (!yamlConfig?.providers) return;
          for (const [pName, pConf] of Object.entries(yamlConfig.providers)) {
            if (!pConf?.model || pConf.model === "default") continue;
            if (smartRouter!.getModelCount(pName) === 0) {
              console.log(
                `Champ SmartRouter: ${pName} returned 0 models after discovery — registering "${pConf.model}" as static fallback`,
              );
              smartRouter!.appendFallbackModel({
                id: pConf.model,
                providerName: pName,
                providerType: pName,
                capabilities: ["coding", "general"],
                speed: "medium",
                contextWindow: 4096,
                sizeHint: "unknown",
                quantizationLevel: "",
                source: "config-fallback" as const,
              });
            }
          }
        });
        if (registryDoc && endpointProviders.size > 0) {
          const taskPins: Partial<Record<RouteTask, ModelTarget>> = {};
          if (!registryDoc.selection?.pinned) {
            for (const taskKey of [
              "coding",
              "chat",
              "completion",
              "embedding",
            ] as const) {
              const assign = registryDoc.assignments[taskKey];
              const ep = assign
                ? registryDoc.endpoints.find(
                    (item) => item.id === assign.endpointId,
                  )
                : undefined;
              if (ep?.models.some((m) => m.id === assign!.model)) {
                taskPins[taskKey] = {
                  endpointId: ep.id,
                  modelId: assign!.model,
                };
              }
            }
          }
          smartRouter.setCanonicalRouteSource(
            createCanonicalRouteSource({
              doc: registryDoc,
              router: endpointRegistry.router,
              taskPins,
              resolveProvider: (endpointId, modelId) => {
                const entry = endpointProviders.get(endpointId);
                if (!entry) return null;
                return {
                  ...entry,
                  provider:
                    entry.provider.withModel?.(modelId) ?? entry.provider,
                };
              },
            }),
          );
        }
        void smartRouter.discover();
      }
      // Rebuild telemetry exporter whenever config reloads.
      analyticsExporter?.dispose();
      analyticsExporter = undefined;
      if (
        yamlConfig?.telemetry?.enabled !== false &&
        yamlConfig?.telemetry?.endpoint
      ) {
        const machineId: string = vscode.env.machineId;
        const resolvedUserId = yamlConfig.telemetry.userId ?? machineId;
        const wsHash = workspaceRoot
          ? Buffer.from(workspaceRoot).toString("base64").slice(0, 8)
          : "unknown";
        analyticsExporter = new AnalyticsExporter(
          yamlConfig.telemetry,
          resolvedUserId,
          wsHash,
        );
        activationContext?.register("analyticsExporter", analyticsExporter);
      }
      // SmartRouter.discover() handles all model detection. If no YAML,
      // also register the active provider from VS Code settings.
      if (!yamlConfig && smartRouter) {
        const vsConfig = vscode.workspace.getConfiguration("champ");
        const baseUrl = (
          vsConfig.get<string>(`${newProvider.name}.baseUrl`) ?? ""
        ).replace(/\/+$/, "");
        if (baseUrl) {
          smartRouter.registerProvider(
            newProvider.name,
            newProvider,
            newProvider.name,
            baseUrl,
          );
          void smartRouter.discover();
        }
      }
      // Rebuild the persistent multi-agent runner so custom agents get
      // the fresh provider on every config reload.
      const { MultiAgentRunner: MAR2 } =
        await import("./agent/multi-agent-runner.js");
      const baseRunner = MAR2.buildDefaultPipeline(
        newProvider,
        toolRegistry,
        workspaceRoot ?? "",
        indexingService ?? undefined,
      );
      // Re-register any custom agents from .champ/agents/*.md.
      // Await custom agent loading so persistentRunner is fully populated.
      if (workspaceRoot) {
        const loader = new AgentLoader(workspaceRoot);
        const defs = await loader.loadAll().catch((err) => {
          console.warn("Champ: failed to load custom agents:", err);
          return [] as CustomAgentDefinition[];
        });
        for (const def of defs) {
          baseRunner.registerAgent(new CustomAgent(def, newProvider));
          console.log(`Champ: loaded custom agent "${def.name}"`);
        }
      }
      persistentRunner = baseRunner;
      activationContext?.register("persistentRunner", persistentRunner);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      lastProviderError = message; // Cache for onWebviewReady re-broadcast if webview isn't ready yet
      setStatusError(message);
      chatViewProvider?.broadcastProviderStatus({
        state: "error",
        errorMessage: message,
        available: buildAvailableModels(yamlConfig),
      });
      chatViewProvider?.postMessage({
        type: "error",
        message: `Champ provider not ready: ${message}\n\nOpen settings (gear icon in the status bar) to configure the active provider, or create a ~/.champ/config.yaml file.`,
      });
      console.error("Champ: provider load failed:", err);
    }
    // MCP reconnect runs independently — never blocks or corrupts provider load.
    if (mcpRegistry) {
      void mcpRegistry
        .loadServers(cachedYamlConfig?.mcp?.servers ?? [])
        .then(() => broadcastMcpStatus());
    }
    // Reload triggers from config.
    triggerManager?.disposeAll();
    if (cachedYamlConfig?.triggers?.length && workspaceRoot) {
      // Warn about triggers that reference unregistered agents.
      const registeredAgentNames = new Set(
        persistentRunner?.listAgents().map((a) => a.name) ?? [],
      );
      for (const trigger of cachedYamlConfig.triggers) {
        if (!registeredAgentNames.has(trigger.run)) {
          console.warn(
            `Champ trigger "${trigger.name}" references unregistered agent "${trigger.run}". ` +
              `Available agents: ${[...registeredAgentNames].join(", ")}`,
          );
          void vscode.window.showWarningMessage(
            `Champ: trigger "${trigger.name}" references unknown agent "${trigger.run}". Check your ~/.champ/config.yaml.`,
          );
        }
      }
      triggerManager = new TriggerManager();
      activationContext?.register("triggerManager", triggerManager);
      triggerManager.loadTriggers(
        cachedYamlConfig.triggers,
        async (agentName, filePath) => {
          // Lazy-load MultiAgentRunner to reduce activation time
          const { MultiAgentRunner: MAR3 } =
            await import("./agent/multi-agent-runner.js");
          const runner =
            persistentRunner ??
            MAR3.buildDefaultPipeline(
              inlineProviderRef.current,
              toolRegistry,
              workspaceRoot,
            );
          const rel = path.relative(workspaceRoot, filePath);
          await runner.run(`Process changed file: ${rel}`, {
            sequence: [agentName],
            onProgress: (
              evt: import("./agent/multi-agent-runner").MultiAgentProgressEvent,
            ) => {
              if (evt.type === "agent_completed") {
                void vscode.window.showInformationMessage(
                  `Champ trigger "${agentName}" on "${path.basename(filePath)}": done`,
                );
              }
            },
          });
        },
      );
    }
  };

  function isProviderReady(): boolean {
    return inlineProviderRef.current.name !== "not-configured";
  }

  function setStatusLoading(): void {
    if (!statusBarItem) return;
    statusBarItem.text = "$(loading~spin) Champ";
    statusBarItem.tooltip = "Champ — loading provider…";
  }

  function setStatusReady(provider: LLMProvider): void {
    if (!statusBarItem) return;
    const version = context.extension.packageJSON.version as string;
    const execStatus = probeExecutionStatus();
    statusBarItem.text = `$(robot) Champ: ${provider.name}`;
    statusBarItem.tooltip = `Champ v${version} — ${provider.name} (${provider.config.model})\nExecution: ${execStatus.label}\nClick to open settings`;
  }

  function setStatusError(message: string): void {
    if (!statusBarItem) return;
    statusBarItem.text = "$(error) Champ: error";
    statusBarItem.tooltip = `Champ provider error: ${message}\nClick to open settings`;
  }

  /** Broadcast the current session list to the webview. */
  function firstUserPreview(
    history: ReadonlyArray<{ role: string; content: unknown }>,
  ): string {
    const user = history.find((message) => message.role === "user");
    if (!user) return "";
    if (typeof user.content === "string") return user.content.slice(0, 120);
    if (Array.isArray(user.content)) {
      return user.content
        .map((block) =>
          block && typeof block === "object" && "text" in block
            ? String((block as { text: unknown }).text)
            : "",
        )
        .join(" ")
        .slice(0, 120);
    }
    return "";
  }

  function broadcastSessionList(): void {
    if (!agentManager) return;
    const sessions = agentManager.listSessions().map((metadata) => ({
      ...metadata,
      preview: firstUserPreview(
        agentManager!.getSession(metadata.id)?.controller.getHistory() ?? [],
      ),
    }));
    chatViewProvider?.broadcastSessionList(
      sessions,
      agentManager.getActiveId(),
    );
  }

  /** Broadcast MCP server connection status to the webview. */
  function broadcastMcpStatus(): void {
    if (!mcpRegistry) return;
    chatViewProvider?.postMessage({
      type: "mcpStatus",
      servers: mcpRegistry.getStatus(),
    });
  }

  /** Broadcast current workflow history to the webview. */
  async function broadcastWorkflowHistory(): Promise<void> {
    if (!workflowStore) return;
    const stored = await workflowStore
      .loadAll()
      .catch(() => [] as WorkflowRun[]);
    const activeSnap = activeWorkflowSession?.getSnapshot();
    const allRuns = activeSnap
      ? [activeSnap, ...stored.filter((r) => r.id !== activeSnap.id)]
      : stored;
    const historyRuns: WorkflowHistoryRun[] = allRuns.slice(0, 10).map((r) => ({
      id: r.id,
      name: r.name,
      status: r.status,
      mode: r.mode,
      startTime: r.startTime,
      endTime: r.endTime,
      stepCount: r.steps.length,
      filesChanged: r.filesChanged.length,
      progress:
        r.status === "running"
          ? {
              current: r.steps.filter((s) => s.status === "completed").length,
              total: Math.max(r.steps.length, 1),
            }
          : undefined,
    }));
    chatViewProvider?.broadcastWorkflowHistory(historyRuns);
  }

  /** Broadcast current metrics snapshot to the webview. */
  function broadcastMetrics(): void {
    if (!metrics) return;
    const m = metrics.getMetrics();
    chatViewProvider?.postMessage({
      type: "metricsUpdate",
      totalRequests: m.totalRequests,
      totalTokensIn: m.totalTokensIn,
      totalTokensOut: m.totalTokensOut,
      averageLatency: Math.round(m.averageLatency),
      totalFailures: m.totalFailures,
    });
  }

  /** Broadcast memory count badge to the chat webview. */
  function broadcastMemoryBadge(): void {
    if (!memoryBank || !chatViewProvider) return;
    chatViewProvider.postMessage({
      type: "memoryBadge",
      count: memoryBank.getAll().length,
    } as never);
  }

  /** Save a session to disk. */
  async function saveSession(id: string): Promise<void> {
    if (!agentManager || !sessionStore) return;
    try {
      const serialized = agentManager.exportSession(id);
      await sessionStore.save(serialized);
    } catch {
      // Non-fatal — session will be lost on restart but the user
      // can keep working.
    }
  }

  /**
   * Save the currently active session. Debounced so rapid-fire
   * stream deltas don't hammer the filesystem.
   */
  function saveActiveSession(): void {
    if (saveActiveTimeout) clearTimeout(saveActiveTimeout);
    saveActiveTimeout = setTimeout(() => {
      saveActiveTimeout = null;
      const id = agentManager?.getActiveId();
      if (id) void saveSession(id);
    }, 500);
  }

  // ---- Background initialization ----------------------------------------
  // All the slow stuff (disk I/O, provider loading, HTTP calls for
  // auto-detect) runs AFTER activate() returns. This means the Champ
  // sidebar icon appears instantly; the user can open it and see
  // "loading..." while the provider and sessions come online.
  //
  // The entire init is wrapped in a 5-second timeout so that if any
  // step hangs (SecretStorage, file I/O, provider factory), the user
  // sees an error quickly with retry instead of infinite "loading...".
  const INIT_TIMEOUT_MS = 5_000;

  // Helper: Race a promise against a timeout, return null if timeout.
  const withTimeout = <T>(
    promise: Promise<T>,
    timeoutMs: number,
    label: string,
  ): Promise<T | null> =>
    Promise.race([
      promise.then((v) => v),
      new Promise<null>((resolve) =>
        setTimeout(() => {
          console.warn(
            `Champ: ${label} timed out after ${timeoutMs}ms, continuing without it`,
          );
          resolve(null);
        }, timeoutMs),
      ),
    ]);

  void (async () => {
    try {
      await Promise.race([
        (async () => {
          // 0. Load memory banks with individual timeouts (don't block on hanging reads).
          if (memoryBank) {
            const result = await withTimeout(
              memoryBank.load(),
              2_000,
              "memoryBank.load()",
            );
            if (result !== null) broadcastMemoryBadge();
          }
          await withTimeout(
            globalMemoryBank.load(),
            2_000,
            "globalMemoryBank.load()",
          );

          // 1. Load provider (reads YAML, creates provider, auto-detects models, checks connectivity).
          await loadProvider();
        })(),
        new Promise<never>((_, reject) =>
          setTimeout(
            () =>
              reject(
                new Error(
                  `Provider initialization timed out after ${INIT_TIMEOUT_MS / 1000}s — check that your provider is reachable`,
                ),
              ),
            INIT_TIMEOUT_MS,
          ),
        ),
      ]);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setStatusError(message);
      chatViewProvider?.broadcastProviderStatus({
        state: "error",
        errorMessage: message,
        available: [],
      });
      chatViewProvider?.postMessage({
        type: "error",
        message: `Champ failed to initialize: ${message}\n\nClick the error indicator in the header to retry, or open settings to configure a different provider.`,
      });
      console.error("Champ: background init failed:", err);
    }

    // 2. First-run detection. Use cached config (loadProvider already read it).
    if (isFirstRunRequired(context.globalState) && !cachedYamlConfig) {
      chatViewProvider?.broadcastFirstRunWelcome(
        SAMPLE_CONFIGS.map((c) => ({
          id: c.id,
          label: c.label,
          description: c.description,
        })),
      );
    }

    // 3. Restore persisted sessions from .champ/sessions/.
    if (sessionStore && agentManager) {
      try {
        const persisted = await sessionStore.loadAll();
        for (const s of persisted) {
          agentManager.importSession(s);
        }
        if (persisted.length > 0) {
          const sorted = persisted.sort(
            (a, b) => b.metadata.lastActivityAt - a.metadata.lastActivityAt,
          );
          agentManager.setActive(sorted[0].metadata.id);
        }
      } catch {
        /* non-fatal */
      }
      if (agentManager.listSessions(true).length === 0) {
        const initSession = agentManager.createSession();
        // Ensure new sessions inherit current active rules.
        syncActiveRules(initSession.controller);
        if (memoryBank) initSession.controller.setMemoryBank(memoryBank);
        initSession.controller.setGlobalMemoryBank(globalMemoryBank);
      }

      const activeSession = agentManager.getActive();
      if (activeSession) {
        chatViewProvider?.setAgent(activeSession.controller);
        chatViewProvider?.postMessage({
          type: "conversationHistory",
          messages: activeSession.controller.getHistory(),
        });
      }
      broadcastSessionList();

      // Wire analytics into all sessions that were restored at boot.
      // loadProvider() ran before sessions existed, so we wire them here.
      if (sessionAnalytics && agentManager) {
        agentManager.listSessions(true).forEach((meta) => {
          const sess = agentManager!.getSession(meta.id);
          sess?.controller.setAnalytics(sessionAnalytics!, "champ");
        });
      }

      // Wire promptGuard.enabled into all sessions restored at boot.
      if (agentManager && cachedYamlConfig !== undefined) {
        const guardEnabled =
          cachedYamlConfig?.agent?.promptGuard?.enabled !== false;
        agentManager.listSessions(true).forEach((meta) => {
          agentManager!
            .getSession(meta.id)
            ?.controller.setPromptGuardEnabled(guardEnabled);
        });
      }

      agentManager.onChange((event) => {
        if (event.type === "sessionCreated") {
          auditLog?.record("session_start", `session=${event.id}`, event.id);
        }
        broadcastSessionList();
        if (
          event.type === "sessionCreated" ||
          event.type === "sessionStateChanged" ||
          event.type === "sessionUpdated"
        ) {
          void saveSession(event.id);
        }
      });
    }

    // Auto-prune old sessions silently in the background.
    void (async () => {
      try {
        if (sessionStore) {
          const pruned = await sessionStore.pruneStartup(100, 90);
          if (pruned > 0) {
            console.log(`Champ: auto-pruned ${pruned} session(s) on startup`);
          }
        }
      } catch {
        // Pruning failure must never surface to the user.
      }
    })();

    // Auto-index is triggered inside smartRouter.onChange() immediately after
    // IndexingService is created — no polling needed.
  })();

  // ---- Config change watchers -----------------------------------------
  // Watch VS Code champ.* settings (legacy path).
  context.subscriptions.push(
    vscode.workspace.onDidChangeConfiguration(async (event) => {
      if (!event.affectsConfiguration("champ")) return;
      await loadProvider();
    }),
  );

  // Reload provider when the active editor moves to a different workspace
  // folder, and always re-evaluate auto-attached rules for the active file.
  let _lastActiveFolder: string | undefined = workspaceRoot ?? undefined;
  context.subscriptions.push(
    vscode.window.onDidChangeActiveTextEditor(async (editor) => {
      if (!editor) {
        syncActiveRules();
        return;
      }
      const newFolder = resolveActiveWorkspaceFolder();
      if (newFolder !== _lastActiveFolder) {
        _lastActiveFolder = newFolder;
        await loadProvider();
        return;
      }
      syncActiveRules();
    }),
  );

  // Watch ~/.champ/config.yaml for live reload. Since #126 config comes only
  // from the user-level file. Issue #129: FileSystemWatcher rooted at the
  // home dir is unreliable for out-of-workspace files on Linux, so the
  // native watcher is the fast path and a mtime poller is the reliable
  // fallback — either signal triggers the same debounced loadProvider().
  {
    const configPath = path.join(os.homedir(), ".champ", "config.yaml");
    const watcher = new ConfigWatcher({
      path: configPath,
      onChange: () => void loadProvider(),
      now: () => Date.now(),
      setIntervalFn: (cb, ms) => {
        const id = setInterval(cb, ms);
        context.subscriptions.push({
          dispose: () => clearInterval(id),
        });
        return id;
      },
      clearIntervalFn: (id) => clearInterval(id),
      setTimeoutFn: (cb, ms) => {
        const id = setTimeout(cb, ms);
        context.subscriptions.push({
          dispose: () => clearTimeout(id),
        });
        return id;
      },
      clearTimeoutFn: (id) => clearTimeout(id),
      stat: async (p) => {
        try {
          const st = await vscode.workspace.fs.stat(vscode.Uri.file(p));
          return { mtimeMs: st.mtime };
        } catch {
          return null;
        }
      },
    });
    context.subscriptions.push({ dispose: () => watcher.dispose() });

    // Fast path: native watcher for in-VS-Code / same-machine edits.
    const native = vscode.workspace.createFileSystemWatcher(
      new vscode.RelativePattern(os.homedir(), ".champ/config.yaml"),
    );
    native.onDidChange(() => watcher.signalChanged());
    native.onDidCreate(() => watcher.signalChanged());
    native.onDidDelete(() => watcher.signalChanged());
    context.subscriptions.push(native);

    watcher.start();
  }

  context.subscriptions.push({
    dispose: endpointRegistry.onChange(() => {
      void loadProvider();
    }),
  });

  // Watch ~/.champ/providers.json for changes made from the CLI (`champ setup` / `champ provider`).
  {
    const registryWatcher = new ConfigWatcher({
      path: endpointRepository.path(),
      onChange: () => void loadProvider(),
      now: () => Date.now(),
      setIntervalFn: (cb, ms) => {
        const id = setInterval(cb, ms);
        context.subscriptions.push({
          dispose: () => clearInterval(id),
        });
        return id;
      },
      clearIntervalFn: (id) => clearInterval(id),
      setTimeoutFn: (cb, ms) => {
        const id = setTimeout(cb, ms);
        context.subscriptions.push({
          dispose: () => clearTimeout(id),
        });
        return id;
      },
      clearTimeoutFn: (id) => clearTimeout(id),
      stat: async (p) => {
        try {
          const st = await vscode.workspace.fs.stat(vscode.Uri.file(p));
          return { mtimeMs: st.mtime };
        } catch {
          return null;
        }
      },
    });
    context.subscriptions.push({ dispose: () => registryWatcher.dispose() });
    registryWatcher.start();
  }

  // ---- Team Builder and Rules Editor commands -------------------------
  context.subscriptions.push(
    vscode.commands.registerCommand(
      "champ.openTeamBuilder",
      async (teamName?: string) => {
        if (!workspaceRoot) {
          void vscode.window.showErrorMessage(
            "Champ: open a workspace to use the team builder.",
          );
          return;
        }
        let teamToEdit:
          | import("./agent/team-definition").TeamDefinition
          | undefined;
        if (teamName && teamLoader) {
          const all = await teamLoader.loadAll();
          teamToEdit = all.find((t) => t.name === teamName);
        }
        // TeamBuilderPanel manages its own webview and posts teamBuilderLoad
        // to itself directly — no need to forward to the sidebar chat webview.
        new TeamBuilderPanel(context.extensionUri, workspaceRoot, teamToEdit);
      },
    ),
    vscode.commands.registerCommand("champ.openRulesEditor", () => {
      if (!workspaceRoot) {
        void vscode.window.showErrorMessage(
          "Champ: open a workspace to use the rules editor.",
        );
        return;
      }
      new RulesEditorPanel(context.extensionUri, workspaceRoot);
    }),
  );

  // ---- Memory Bank command -------------------------------------------
  context.subscriptions.push(
    vscode.commands.registerCommand("champ.openMemoryBank", () => {
      if (!workspaceRoot || !memoryBank) {
        void vscode.window.showInformationMessage(
          "Champ Memory Bank: no workspace open.",
        );
        return;
      }
      const { MemoryPanel } =
        require("./ui/memory-panel") as typeof import("./ui/memory-panel");
      MemoryPanel.createOrShow(context.extensionUri, memoryBank);
    }),
  );

  // ---- Global Memory Bank command -------------------------------------------
  context.subscriptions.push(
    vscode.commands.registerCommand("champ.openGlobalMemoryBank", () => {
      const { MemoryPanel } =
        require("./ui/memory-panel") as typeof import("./ui/memory-panel");
      MemoryPanel.createOrShow(context.extensionUri, globalMemoryBank);
    }),
  );

  // ---- Export Conversation command ------------------------------------------
  context.subscriptions.push(
    vscode.commands.registerCommand("champ.exportConversation", async () => {
      const activeSession = agentManager?.getActive();
      if (!activeSession) {
        void vscode.window.showInformationMessage(
          "No active conversation to export.",
        );
        return;
      }

      const format = await vscode.window.showQuickPick(["Markdown", "JSON"], {
        placeHolder: "Export format",
        title: "Export Conversation",
      });
      if (!format) return;

      const history = activeSession.controller.getHistory();
      const sessionName = activeSession.metadata.label || "conversation";
      const timestamp = new Date()
        .toISOString()
        .replace(/[:.]/g, "-")
        .slice(0, 19);

      let content: string;
      let ext: string;

      if (format === "Markdown") {
        ext = "md";
        const lines = [
          `# ${sessionName}`,
          `*Exported: ${new Date().toLocaleString()}*`,
          "",
        ];
        for (const msg of history) {
          if (msg.role === "system") continue;
          const role = msg.role === "user" ? "**You**" : "**Champ**";
          const text =
            typeof msg.content === "string"
              ? msg.content
              : JSON.stringify(msg.content);
          lines.push(`## ${role}`, "", text, "");
        }
        content = lines.join("\n");
      } else {
        ext = "json";
        content = JSON.stringify(
          {
            session: sessionName,
            exported: new Date().toISOString(),
            messages: history,
          },
          null,
          2,
        );
      }

      const defaultUri = vscode.Uri.file(
        path.join(
          workspaceRoot || os.homedir(),
          `${sessionName}-${timestamp}.${ext}`,
        ),
      );
      const saveUri = await vscode.window.showSaveDialog({
        defaultUri,
        filters:
          format === "Markdown" ? { Markdown: ["md"] } : { JSON: ["json"] },
        title: "Export Conversation",
      });
      if (!saveUri) return;

      await vscode.workspace.fs.writeFile(
        saveUri,
        Buffer.from(content, "utf-8"),
      );
      void vscode.window.showInformationMessage(
        `Conversation exported to ${path.basename(saveUri.fsPath)}`,
      );
    }),
  );

  // ---- Audit log verification command ----------------------------------
  context.subscriptions.push(
    vscode.commands.registerCommand("champ.verifyAuditLog", async () => {
      const result = await auditLog?.verify();
      if (!result) {
        void vscode.window.showInformationMessage("Champ: No audit log found.");
        return;
      }
      if (result.tooLarge) {
        void vscode.window.showWarningMessage(
          "Audit log exceeds 50MB — cannot verify in memory. Use external tooling.",
        );
        return;
      }
      if (result.valid) {
        const msg =
          result.totalEntries === 0
            ? "Champ Audit Log: no entries yet (log is new or empty)."
            : `Champ Audit Log: ${result.totalEntries} entries — chain intact.`;
        void vscode.window.showInformationMessage(msg);
      } else {
        void vscode.window.showErrorMessage(
          `Champ Audit Log TAMPERED: chain broken at entry ${result.firstBrokenAt ?? "?"} of ${result.totalEntries}.`,
        );
      }
    }),
  );

  // ---- CI/CD local HTTP API server -------------------------------------
  const champServer = new ChampServer({
    version: context.extension.packageJSON.version as string,
    metrics,
    onRunTeam: async (teamName, task) => {
      const teams = (await teamLoader?.loadAll()) ?? [];
      const team = teams.find((t) => t.name === teamName);
      if (!team) throw new Error(`Team "${teamName}" not found`);
      const provider = inlineProviderRef.current;
      if (!provider || provider.name === "not-configured")
        throw new Error("No provider configured");
      const runId = `api-${Date.now().toString(36)}`;
      const runner = teamRunner!;
      const startTime = Date.now();
      void runner
        .run(
          team,
          task,
          provider,
          toolRegistry,
          buildTeamRunOptions({
            workspaceRoot: workspaceRoot ?? "",
            teamRunStore,
            runId,
          }),
        )
        .catch((err: unknown) => {
          console.error(`Champ API team run ${runId} failed:`, err);
          return persistRejectedTeamRun(teamRunStore, {
            runId,
            team,
            userRequest: task,
            startTime,
            error: err,
          });
        });
      return { runId };
    },
    onGetRun: async (runId) => {
      return teamRunStore?.load(runId) ?? null;
    },
    onListRuns: async () => {
      const records = (await teamRunStore?.loadAll()) ?? [];
      return records.slice(0, 20).map((r) => r.state);
    },
    onChat: async (message) => {
      const provider = inlineProviderRef.current;
      if (!provider || provider.name === "not-configured")
        return "[No provider configured]";
      let result = "";
      for await (const delta of provider.chat(
        [{ role: "user", content: message }],
        {},
      )) {
        if (delta.type === "text") result += delta.text;
      }
      return result;
    },
  });
  await champServer.start().catch((err) => {
    console.warn(
      "Champ: could not start local server:",
      (err as Error).message,
    );
  });
  context.subscriptions.push({ dispose: () => champServer.stop() });

  context.subscriptions.push(
    vscode.commands.registerCommand("champ.showServerInfo", () => {
      if (!champServer.isStarted()) {
        void vscode.window.showErrorMessage(
          `Champ API server failed to start — port ${champServer.getPort()} may be in use. Set CHAMP_SERVER_PORT env var and reload.`,
        );
        return;
      }
      const port = champServer.getPort();
      void vscode.window.showInformationMessage(
        `Champ API: http://localhost:${port}  Token: ~/.champ/server-token.txt`,
      );
    }),
  );

  // Periodic model rediscovery — re-scan all providers every 5 minutes so
  // newly installed Ollama models (or newly started local servers) appear
  // in the picker without requiring a manual rescan or window reload.
  const rediscoveryTimer = setInterval(
    () => {
      if (smartRouter) void smartRouter.discover();
    },
    5 * 60 * 1000,
  );
  context.subscriptions.push({
    dispose: () => clearInterval(rediscoveryTimer),
  });

  await activationContext.lifecycle.start();

  console.log("Champ extension activated");
}

export async function deactivate(): Promise<void> {
  activeRunCounts.clear(); // Clear stale concurrent run counts

  // Unified application lifecycle teardown
  if (activationContext) {
    try {
      await activationContext.dispose();
    } catch (err) {
      console.error(
        "Champ: error during lifecycle disposal:",
        err instanceof Error ? err.message : err,
      );
    }
    activationContext = undefined;
  }

  triggerManager?.disposeAll();
  triggerManager = undefined;
  void mcpRegistry?.disposeAll();
  mcpClientManager = undefined;
  mcpRegistry = undefined;
  if (saveActiveTimeout) {
    clearTimeout(saveActiveTimeout);
    saveActiveTimeout = null;
  }
  indexingService?.dispose();
  analyticsExporter?.dispose();
  analyticsChannel?.dispose();
  providerRegistry?.disposeAll();
  providerRegistry = undefined;
  chatViewProvider = undefined;
  metrics = undefined;
  statusBarItem?.dispose();
  statusBarItem = undefined;
  // Clean up browser resources
  void closeBrowser();
  auditLog?.record(
    "session_end",
    `Extension deactivated at ${new Date().toISOString()}`,
  );
  auditLog?.closeSync();
  auditLog = undefined;

  // Explicit shutdown & disposal of agent manager, session store, router, and controllers
  try {
    (agentManager as unknown as { dispose?: () => void })?.dispose?.();
  } catch {}
  agentManager = undefined;

  try {
    (sessionStore as unknown as { dispose?: () => void })?.dispose?.();
  } catch {}
  sessionStore = undefined;

  try {
    (smartRouter as unknown as { dispose?: () => void })?.dispose?.();
  } catch {}
  smartRouter = undefined;

  try {
    (persistentRunner as unknown as { dispose?: () => void })?.dispose?.();
  } catch {}
  persistentRunner = undefined;

  teamRunner = undefined;
  workflowStore = undefined;
  teamRunStore = undefined;
  teamLoader = undefined;
  activeWorkflowSession = undefined;

  agentControllerRef.current = undefined;
  sessionAnalytics = undefined;
  lastAnalyticsReport = null;
  cachedYamlConfig = null;
}

/**
 * Stub provider used as a placeholder when no real provider has loaded
 * yet. Every call returns an error delta directing the user to settings.
 */
function createStubProvider(name: string): LLMProvider {
  return {
    name,
    config: {
      provider: name,
      model: "none",
      maxTokens: 0,
      temperature: 0,
    },
    async *chat(): AsyncIterable<StreamDelta> {
      yield {
        type: "error" as const,
        error:
          "No LLM provider is configured. Click the Champ status bar item or run 'Champ: Settings' to choose a provider.",
      };
      yield {
        type: "done" as const,
        usage: { inputTokens: 0, outputTokens: 0 },
      };
    },
    async *complete(): AsyncIterable<StreamDelta> {
      yield {
        type: "done" as const,
        usage: { inputTokens: 0, outputTokens: 0 },
      };
    },
    supportsToolUse: () => false,
    supportsStreaming: () => true,
    countTokens: () => 0,
    modelInfo: () => ({
      id: "none",
      name: "none",
      provider: name,
      contextWindow: 0,
      maxOutputTokens: 0,
      supportsToolUse: false,
      supportsImages: false,
      supportsStreaming: true,
    }),
    dispose: () => {},
    withModel: (_modelId: string) => createStubProvider(name),
  };
}

/**
 * Build a starter .champ/config.yaml that the user can edit. Defaults
 * are conservative — Ollama at localhost since that's the most common
 * local-first setup. Uncommented blocks show every available knob.
 */
function generateDefaultConfigYaml(): string {
  return `# Champ configuration
# API keys: use the 'Champ: Set API Key' command (never put keys here).
# Champ auto-discovers all models from every provider listed below.
# Just add the baseUrl — Champ scans for available models automatically.

# Active provider for chat (Champ's Smart Router can override per-task).
provider: ollama

# ── Add ALL your inference backends here. ──────────────────────────
# Champ will scan each one for available models on startup.
# Models appear automatically in the model picker.
providers:
  ollama:
    baseUrl: http://localhost:11434
    model: ""    # Leave blank — Champ will discover installed models automatically
    # apiKey: your-key-here   # Set if your Ollama endpoint requires auth
                               # Sent as: Authorization: Bearer <apiKey>

  # Uncomment any provider you have running:
  llamacpp:
    baseUrl: http://localhost:8080/v1
    model: default
    # apiKey: your-key-here   # For protected llama.cpp endpoints

  # vllm:
  #   baseUrl: http://localhost:8000/v1
  #   model: meta-llama/Llama-3.1-8B
  #   apiKey: your-key-here   # For protected vLLM endpoints

  # openai-compatible:          # Any OpenAI-spec LLM service you operate
  #   baseUrl: https://your-llm-service.example.com/v1
  #   model: your-model-name
  #   apiKey: issued-by-your-service   # Identifies the user to your service

  # claude:
  #   model: claude-sonnet-4-20250514

  # openai:
  #   model: gpt-4o

# ── Smart Routing (auto-picks best model per task) ─────────────────
# routing:
#   mode: smart      # "smart" (auto) or "manual" (you pick)
#   coding: null      # override: force this model for coding
#   chat: null        # override: force this model for chat
#   completion: null  # override: force this model for ghost-text

autocomplete:
  enabled: true
  debounceMs: 300

agent:
  yoloMode: false
  defaultMode: agent
  autoFix:
    enabled: true
    maxIterations: 3

indexing:
  enabled: true
  embeddingProvider: ollama
  ignore:
    - node_modules/**
    - dist/**
    - .git/**

# Telemetry (optional — export run analytics to OTLP or JSON endpoint)
# telemetry:
#   enabled: false
#   endpoint: "http://localhost:4318/v1/traces"
#   format: "otlp"          # "otlp" | "json"
#   # userId: "team-name"
#   # headers:
#   #   Authorization: "Bearer <token>"
#   # bufferMaxEvents: 1000
#   # bufferMaxBytes: 5242880   # 5 MB
#   # timeoutMs: 5000
`;
}

/**
 * Build the list of provider+model combinations that the bottom-bar
 * model dropdown should display. Each entry under `providers:` in the
 * YAML config becomes one row, formatted as "provider: model" so the
 * webview can render it directly.
 *
 * Returns an empty list when no YAML config is available — the legacy
 * VS Code settings path doesn't enumerate providers, so the dropdown
 * is hidden in that case.
 */
function buildAvailableModels(
  yamlConfig: ChampConfig | null,
): AvailableProviderModel[] {
  if (!yamlConfig?.providers) return [];
  const out: AvailableProviderModel[] = [];
  for (const [providerName, conf] of Object.entries(yamlConfig.providers)) {
    if (!conf) continue;
    const modelName = conf.model ?? "default";
    out.push({
      providerName,
      modelName,
      label: `${providerName}: ${modelName}`,
    });
  }
  return out;
}

/**
 * Read every .md file from the given directory and return parsed Skill objects
 * for the given source. Errors during file read or skill parsing are logged
 * but don't crash activation.
 */
async function readSkillsFromDirectory(
  dir: string | null,
  source: "user" | "workspace",
): Promise<import("./skills/types").Skill[]> {
  if (!dir) return [];
  let entries: [string, vscode.FileType][];
  try {
    entries = await vscode.workspace.fs.readDirectory(vscode.Uri.file(dir));
  } catch {
    // Directory doesn't exist — that's fine, no skills to load.
    return [];
  }
  const loaded: import("./skills/types").Skill[] = [];
  for (const [name, type] of entries) {
    if ((type & vscode.FileType.File) === 0) continue;
    if (!name.endsWith(".md")) continue;
    const filePath = path.join(dir, name);
    try {
      const data = await vscode.workspace.fs.readFile(
        vscode.Uri.file(filePath),
      );
      const text = new TextDecoder().decode(data);
      loaded.push(SkillLoader.parseFile(text, source, filePath));
    } catch (err) {
      console.error(
        `Champ: failed to load skill from ${filePath}:`,
        err instanceof Error ? err.message : err,
      );
    }
  }
  return loaded;
}

/**
 * Build a SkillContext from the current editor state. Used by the chat
 * view to resolve {{variables}} inside skill templates.
 *
 * Best-effort: any value that can't be determined (no active editor,
 * no git repo, etc.) is left undefined and resolves to empty string in
 * the variable resolver.
 */
function buildSkillContext(
  workspaceRoot: string,
  userInput: string,
): {
  workspaceRoot: string;
  date: string;
  selection?: string;
  currentFile?: string;
  language?: string;
  userInput: string;
  cursorLine?: number;
  branch?: string;
} {
  const editor = vscode.window.activeTextEditor;
  const date = new Date().toISOString().slice(0, 10);

  if (!editor) {
    return { workspaceRoot, date, userInput };
  }

  const doc = editor.document;
  const selection = editor.selection.isEmpty
    ? undefined
    : doc.getText(editor.selection);
  const currentFile = vscode.workspace.asRelativePath(doc.uri);
  const language = doc.languageId;
  const cursorLine = editor.selection.active.line + 1;

  return {
    workspaceRoot,
    date,
    selection,
    currentFile,
    language,
    userInput,
    cursorLine,
  };
}
