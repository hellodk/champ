/**
 * ChatViewProvider: bridges VS Code's sidebar WebviewView and the agent layer.
 *
 * Responsibilities:
 *   - Register as the provider for the `champ.chatView` view type.
 *   - Render the HTML/CSS/JS chat UI into the webview.
 *   - Route incoming webview messages to the AgentController.
 *   - Forward streaming deltas from the agent back to the webview.
 *   - Manage per-request AbortController so cancel works.
 */
import * as vscode from "vscode";
import * as path from "path";
import * as os from "os";
import { randomUUID } from "crypto";
import { execFile } from "child_process";
import { upsertProviderInYaml } from "../config/yaml-writer";
import { commandSuggestions } from "../cli/commands";
import { PromptInjectionError } from "../agent/agent-controller";
import type { ChatAgentHost } from "../agent/chat-agent-host";
import { normalizeConfiguredMaxIterations } from "../agent/max-iterations";
import { executeTerminalCommand } from "./terminal-execution";
import { collectCurrentSettingValues as collectRegistrySettingValues } from "./webview-settings-bridge";
import { forwardStreamDeltaToWebview } from "./webview-tool-stream";
import {
  routeWebviewMessage,
  type WebviewMessageRouterHost,
} from "./webview-message-router";
import { assertComplete } from "../checkpoints/checkpoint-manager";
import {
  createStreamEnd,
  createToolCallResult,
  createError,
  createTerminalOutputChunk,
  createHunkResolutionResult,
  createPiiNotice,
  createConversationHistory,
  createSkillAutocompleteResponse,
  createProviderStatus,
  createFirstRunWelcome,
  createSettingsRegistry,
  createSessionList,
  createSessionTokenUsage,
  createOperationalStatus,
  type ExtensionToWebviewMessage,
  type WebviewToExtensionMessage,
  type AvailableProviderModel,
  type ProviderStatusState,
  type FirstRunTemplate,
  type WorkflowHistoryRun,
} from "./messages";
import {
  classifyProviderFailureState,
  createDefaultOperationalStatus,
  probeExecutionStatus,
  type OperationalStatusSnapshot,
} from "../observability/operational-status";
import type { ToolPreview } from "../tools/types";
import {
  EditReviewTracker,
  type EditRecord,
} from "../agent/edit-review-tracker";
import { resolveInWorkspace } from "../utils/workspace-path";
import type { StreamDelta, ContentBlock } from "../providers/types";
import { parseOptionalPermissionProfile } from "../policy/profiles";
import { ThinkingTagRouter } from "../providers/thinking-tag-router";

/**
 * Minimal interface that ChatViewProvider needs from a context resolver.
 * Mirrors the public surface of ContextResolver from src/agent/. We
 * accept this narrow shape (rather than importing ContextResolver
 * directly) so tests can supply a fake without setting up the indexing
 * service / web search tool dependencies.
 */
export interface ChatContextResolver {
  parseReferences(text: string): Array<{
    type: string;
    value: string;
    start: number;
    end: number;
  }>;
  resolve(
    refs: Array<{ type: string; value: string; start: number; end: number }>,
  ): Promise<Array<{ type: string; label: string; content: string }>>;
  /** Optional: returns the active editor context for auto-injection. */
  getEditorContext?():
    { selection: string; filePath: string; language: string } | undefined;
}

/**
 * Minimal interface for a skill registry — narrowed so tests can supply
 * a fake without importing the real one.
 */
export interface ChatSkillRegistry {
  get(name: string):
    | {
        metadata: { name: string; description: string; trigger?: string };
        template: string;
      }
    | undefined;
  list(): Array<{
    metadata: { name: string; description: string };
  }>;
  matchPrefix(prefix: string): Array<{
    metadata: { name: string; description: string };
  }>;
}

/**
 * Provider of editor + workspace context used to resolve {{variables}}
 * inside skill templates. The extension layer wires this to the active
 * editor; tests can supply a fake.
 */
export interface SkillContextProvider {
  build(userInput: string): {
    workspaceRoot: string;
    date: string;
    selection?: string;
    currentFile?: string;
    language?: string;
    userInput: string;
    cursorLine?: number;
    branch?: string;
  };
}

/**
 * Variable resolver function type. Decoupled from the concrete
 * VariableResolver class so the chat view doesn't need to import it.
 */
export type SkillVariableResolver = (
  template: string,
  context: ReturnType<SkillContextProvider["build"]>,
) => string;

export class ChatViewProvider implements vscode.WebviewViewProvider {
  public static readonly viewType = "champ.chatView";

  private view: vscode.WebviewView | undefined;
  private activeAbortController: AbortController | null = null;
  /** Incremented on new chat/session change so stale async callbacks are ignored. */
  private sessionGeneration = 0;
  private streamListenerDispose: (() => void) | null = null;
  private statusListenerDispose: (() => void) | null = null;
  private contextResolver: ChatContextResolver | undefined;
  private skillRegistry: ChatSkillRegistry | undefined;
  private skillContextProvider: SkillContextProvider | undefined;
  private skillVariableResolver: SkillVariableResolver | undefined;
  private apiKeyResolver:
    ((providerId: string) => Promise<string | undefined>) | undefined;
  private apiKeySaver:
    ((providerId: string, apiKey: string) => Promise<void>) | undefined;
  private userMessageCallback: ((text: string) => void) | undefined;
  private webviewReadyCallback: (() => void) | undefined;
  private streamCompletedCallback:
    | ((usage?: { inputTokens: number; outputTokens: number }) => void)
    | undefined;
  private streamErrorCallback: ((error: string) => void) | undefined;
  /** Usage captured from the "done" StreamDelta; consumed once by handleUserMessage. */
  private _pendingStreamUsage?: { inputTokens: number; outputTokens: number };
  /**
   * Files attached via the paperclip button, accumulated until the
   * next user message is sent. Each entry stores the filename and
   * decoded text content. Cleared after the message is dispatched.
   */
  private pendingAttachments: Array<{
    filename: string;
    content: string;
    mimeType: string;
    isImage: boolean;
    imageData?: string;
  }> = [];
  /**
   * Pending approval requests keyed by id. Each entry is the
   * resolve callback of the promise the agent is awaiting. When the
   * webview sends back an approvalResponse, we look up the id and
   * resolve the matching promise.
   */
  private pendingApprovals = new Map<string, (approved: boolean) => void>();
  private readonly editTracker = new EditReviewTracker();
  /** Host-side untruncated edit records for verification during revert. */
  private readonly editRecordsByPath = new Map<string, EditRecord>();
  /**
   * Routes `<thinking>...</thinking>` tags that some providers stream inline
   * inside ordinary content deltas. Stateful per response — reset at the
   * start of each stream.
   */
  private thinkingTagRouter = new ThinkingTagRouter();
  private diffOverlayController:
    import("./diff-overlay-controller").DiffOverlayController | null = null;
  private diffConflictDispose: (() => void) | null = null;
  private memoryBank?: import("../memory/memory-bank").MemoryBank;
  /** Automatic pre-mutation checkpoint hook, supplied by extension.ts. */
  private mutationCheckpointer?: (paths: string[]) => Promise<void>;
  private operationalStatus: OperationalStatusSnapshot =
    createDefaultOperationalStatus({
      execution: probeExecutionStatus(),
    });
  constructor(
    private readonly extensionUri: vscode.Uri,
    private agent: ChatAgentHost,
    private readonly extensionVersion: string = "",
    private readonly policy?: import("../policy/engine").PolicyEngine,
  ) {
    console.log(
      `[champ] activated v${extensionVersion || "(unknown)"} (host=${os.hostname()})`,
    );
  }

  /**
   * Hot-swap the agent controller reference. Called by extension.ts
   * when the active session changes so all subsequent messages route
   * to the new session's controller.
   */
  setAgent(agent: ChatAgentHost): void {
    this.agent = agent;
    this.sessionGeneration += 1;
    // Clear any attachments that were pending for the previous session so they
    // don't accidentally bleed into the new session's first message.
    this.pendingAttachments = [];
    this.postMessage({ type: "clearAttachments" as never } as never);
  }

  /** Called from extension.ts after DiffOverlayController is instantiated. */
  setDiffOverlayController(
    controller: import("./diff-overlay-controller").DiffOverlayController,
  ): void {
    this.diffConflictDispose?.();
    this.diffOverlayController = controller;
    this.diffConflictDispose =
      controller.onConflict?.((filePath, conflict) => {
        this.postMessage({
          type: "diffConflict",
          filePath,
          reason: conflict.reason,
          detectedAt: conflict.detectedAt,
        });
      }) ?? null;
  }

  /** Attach the MemoryBank so CRUD operations from the webview can be forwarded. */
  setMemoryBank(bank: import("../memory/memory-bank").MemoryBank): void {
    this.memoryBank = bank;
  }

  /**
   * Attach the CheckpointManager used to snapshot files before a mutating
   * tool runs. Every call creates a labeled checkpoint of the declared paths.
   */
  setCheckpointManager(
    manager: import("../checkpoints/checkpoint-manager").CheckpointManager,
  ): void {
    this.mutationCheckpointer = async (paths) => {
      const created = await manager.create(
        `auto: before mutation (${new Date().toISOString()})`,
        paths,
      );
      // A partial snapshot is not a recovery point: block the mutation.
      assertComplete(created);
    };
  }

  /**
   * Attach a context resolver. When set, every user message is scanned
   * for @-symbol references and the resolved content is appended to
   * the message before it goes to the agent.
   */
  setContextResolver(resolver: ChatContextResolver): void {
    this.contextResolver = resolver;
  }

  /**
   * Attach a resolver that yields the apiKey for a provider id (from YAML
   * config / SecretStorage). Used by the model-discovery probe so
   * key-required endpoints (e.g. MLX/OpenAI-compatible) return models
   * instead of a 401 -> "0 models found" (#123).
   */
  setApiKeyResolver(
    resolver: (providerId: string) => Promise<string | undefined>,
  ): void {
    this.apiKeyResolver = resolver;
  }

  /**
   * Attach a saver that persists a provider API key into VS Code SecretStorage.
   * Secrets are never written into config.yaml or returned to the webview.
   */
  setApiKeySaver(
    saver: (providerId: string, apiKey: string) => Promise<void>,
  ): void {
    this.apiKeySaver = saver;
  }

  /**
   * Attach a skill registry. When set, user messages starting with
   * `/<name>` are looked up in the registry and the matching skill's
   * template is resolved into the actual prompt before going to the
   * agent. The user-visible "/explain ..." text is replaced with the
   * skill's prompt.
   */
  setSkillRegistry(registry: ChatSkillRegistry): void {
    this.skillRegistry = registry;
  }

  /**
   * Attach the helpers used to resolve {{variables}} inside skill
   * templates. Both must be set together — without either, skill
   * invocation falls back to passing the literal {{placeholders}}
   * through.
   */
  setSkillContext(
    provider: SkillContextProvider,
    resolver: SkillVariableResolver,
  ): void {
    this.skillContextProvider = provider;
    this.skillVariableResolver = resolver;
  }

  /**
   * Register a callback fired on every user message. Used by
   * extension.ts to auto-label the active session from the first
   * message text.
   */
  onUserMessage(callback: (text: string) => void): void {
    this.userMessageCallback = callback;
  }

  /**
   * Register a callback fired when the agent finishes a response
   * (success or error). Used by extension.ts to save session history
   * and record metrics after each turn.
   */
  onStreamCompleted(
    callback: (usage?: { inputTokens: number; outputTokens: number }) => void,
  ): void {
    this.streamCompletedCallback = callback;
  }

  onStreamError(callback: (error: string) => void): void {
    this.streamErrorCallback = callback;
  }

  /**
   * Register a callback fired when the webview sends its first
   * "requestHistory" message (the "I'm ready" signal). Used by
   * extension.ts to re-broadcast provider status, session list,
   * and other state that may have been sent before the webview resolved.
   */
  onWebviewReady(callback: () => void): void {
    this.webviewReadyCallback = callback;
  }

  resolveWebviewView(
    webviewView: vscode.WebviewView,
    _context: vscode.WebviewViewResolveContext,
    _token: vscode.CancellationToken,
  ): void {
    this.view = webviewView;

    webviewView.webview.options = {
      enableScripts: true,
      localResourceRoots: [this.extensionUri],
    };

    webviewView.webview.html = this.renderHtml(webviewView.webview);

    console.log(
      `[champ] webview version=${this.extensionVersion || "(empty)"}`,
    );

    webviewView.webview.onDidReceiveMessage(
      (msg: WebviewToExtensionMessage) => {
        void this.handleWebviewMessage(msg);
      },
    );
  }

  /**
   * Post a message to the webview. Safe to call before resolution —
   * messages sent then are silently dropped.
   */
  postMessage(msg: ExtensionToWebviewMessage): void {
    this.view?.webview.postMessage(msg);
  }

  /**
   * Broadcast a provider status update to the webview. Called by
   * extension.ts after every loadProvider() invocation so the chat
   * header indicator and the bottom-bar model dropdown stay in sync
   * with the actual active provider.
   *
   * Safe to call before the webview has resolved — postMessage is
   * a silent no-op when there's no view yet, and the webview
   * re-requests state on its next "ready" handshake.
   */
  /**
   * Update one or more operational status sections and push the snapshot to the
   * webview so the status panel always reflects live system state.
   */
  updateOperationalStatus(
    patch: Partial<{
      [K in keyof OperationalStatusSnapshot]: Partial<
        OperationalStatusSnapshot[K]
      >;
    }>,
  ): void {
    this.operationalStatus = {
      ...this.operationalStatus,
      ...(patch.provider
        ? {
            provider: { ...this.operationalStatus.provider, ...patch.provider },
          }
        : {}),
      ...(patch.model
        ? { model: { ...this.operationalStatus.model, ...patch.model } }
        : {}),
      ...(patch.routing
        ? { routing: { ...this.operationalStatus.routing, ...patch.routing } }
        : {}),
      ...(patch.context
        ? { context: { ...this.operationalStatus.context, ...patch.context } }
        : {}),
      ...(patch.index
        ? { index: { ...this.operationalStatus.index, ...patch.index } }
        : {}),
      ...(patch.execution
        ? {
            execution: {
              ...this.operationalStatus.execution,
              ...patch.execution,
            },
          }
        : {}),
      ...(patch.permissions
        ? {
            permissions: {
              ...this.operationalStatus.permissions,
              ...patch.permissions,
            },
          }
        : {}),
      ...(patch.budget
        ? { budget: { ...this.operationalStatus.budget, ...patch.budget } }
        : {}),
      ...(patch.task
        ? { task: { ...this.operationalStatus.task, ...patch.task } }
        : {}),
    };
    this.postMessage(createOperationalStatus(this.operationalStatus));
  }

  getOperationalStatus(): OperationalStatusSnapshot {
    return this.operationalStatus;
  }

  broadcastProviderStatus(opts: {
    state: ProviderStatusState;
    providerName?: string;
    modelName?: string;
    errorMessage?: string;
    available: AvailableProviderModel[];
  }): void {
    this.postMessage(createProviderStatus(opts));
    const providerState =
      opts.state === "ready"
        ? "connected"
        : opts.state === "loading"
          ? "loading"
          : classifyProviderFailureState(opts.errorMessage);
    this.updateOperationalStatus({
      provider: {
        state: providerState,
        name: opts.providerName,
        detail: opts.errorMessage,
      },
      model: {
        id: opts.modelName ?? this.operationalStatus.model.id,
        provider: opts.providerName ?? this.operationalStatus.model.provider,
        configuredId: opts.modelName,
        isFailover: false,
      },
    });
  }

  /**
   * Broadcast a first-run welcome message to the webview. Called by
   * extension.ts when it detects no config exists yet so the user
   * sees the onboarding picker.
   */
  broadcastFirstRunWelcome(templates: FirstRunTemplate[]): void {
    this.postMessage(createFirstRunWelcome(templates));
  }

  /**
   * Broadcast registry-driven settings metadata and current values to the webview.
   */
  broadcastSettingsRegistry(
    values?: Record<string, string | boolean | number>,
  ): void {
    this.postMessage(
      createSettingsRegistry(
        values ?? collectRegistrySettingValues(this.operationalStatus),
      ),
    );
  }

  /**
   * Broadcast per-session cumulative token usage and an estimated cost
   * to the webview footer counter. Call this after every streamEnd.
   */
  broadcastSessionTokenUsage(
    sessionInputTokens: number,
    sessionOutputTokens: number,
    estimatedCostUsd = 0,
  ): void {
    this.postMessage(
      createSessionTokenUsage(
        sessionInputTokens,
        sessionOutputTokens,
        estimatedCostUsd,
      ),
    );
  }

  syncBudgetOperationalStatus(
    sessionInputTokens: number,
    sessionOutputTokens: number,
    estimatedCostUsd = 0,
  ): void {
    const budget = this.agent.getBudget?.()?.remaining?.();
    this.updateOperationalStatus({
      budget: {
        consumedTokens:
          budget?.consumedTokens ?? sessionInputTokens + sessionOutputTokens,
        remainingTokens: budget?.remainingTokens ?? null,
        consumedUsd: budget?.consumedUsd ?? estimatedCostUsd,
        remainingUsd: budget?.remainingUsd ?? null,
        knownCost: estimatedCostUsd > 0 || (budget?.consumedUsd ?? 0) > 0,
        limitLabel: budget?.limitLabel,
      },
    });
  }

  /**
   * Broadcast the full session list to the webview. Called by
   * extension.ts after every AgentManager change event so the
   * sidebar session list stays in sync.
   */
  broadcastSessionList(
    sessions: import("../agent-manager/types").SessionMetadata[],
    activeSessionId: string | null,
  ): void {
    this.postMessage(createSessionList(sessions, activeSessionId));
  }

  /**
   * Broadcast the workflow history to the webview. Called by
   * extension.ts after every workflow run state change so the
   * sidebar workflow strip stays in sync.
   */
  broadcastWorkflowHistory(runs: WorkflowHistoryRun[]): void {
    this.postMessage({ type: "workflowHistoryUpdate", runs });
  }

  /**
   * Handle a message from the webview. Dispatches to the appropriate
   * action based on the discriminated-union type.
   */
  private async handleWebviewMessage(
    msg: WebviewToExtensionMessage,
  ): Promise<void> {
    await routeWebviewMessage(this.asWebviewRouterHost(), msg);
  }

  private asWebviewRouterHost(): WebviewMessageRouterHost {
    return {
      agent: this.agent,
      extensionUri: this.extensionUri,
      operationalStatus: this.operationalStatus,
      postMessage: (m) => this.postMessage(m),
      apiKeyResolver: this.apiKeyResolver,
      apiKeySaver: this.apiKeySaver,
      pendingAttachments: this.pendingAttachments,
      pendingApprovals: this.pendingApprovals,
      editTracker: this.editTracker,
      editRecordsByPath: this.editRecordsByPath,
      diffOverlayController: this.diffOverlayController,
      memoryBank: this.memoryBank,
      webviewReadyCallback: this.webviewReadyCallback,
      handleUserMessage: (text) => this.handleUserMessage(text),
      handleNewChat: () => this.handleNewChat(),
      handleCancel: () => this.handleCancel(),
      handleSkillAutocompleteRequest: (prefix) =>
        this.handleSkillAutocompleteRequest(prefix),
      persistProviderSettings: (providerId, model, baseUrl) =>
        this.persistProviderSettings(providerId, model, baseUrl),
      updateOperationalStatus: (patch) => this.updateOperationalStatus(patch),
      broadcastSettingsRegistry: (overrides) =>
        this.broadcastSettingsRegistry(overrides),
      syncPermissionsToStatus: (yoloOverride) =>
        this.syncPermissionsToStatus(yoloOverride),
      revertFileEdit: (path, restoreContent) =>
        this.revertFileEdit(path, restoreContent),
      resolveOverlayHunk: (hunkMsg, action) =>
        this.resolveOverlayHunk(hunkMsg, action),
      handleRunInTerminal: (command, executionId) =>
        this.handleRunInTerminal(command, executionId),
      broadcastMemoryBadge: () => this.broadcastMemoryBadge(),
    };
  }

  /** Broadcast memory count badge to the chat webview. */
  private broadcastMemoryBadge(): void {
    if (!this.memoryBank) return;
    this.postMessage({
      type: "memoryBadge",
      count: this.memoryBank.getAll().length,
    } as never);
  }

  /**
   * Persist a provider selection (from the in-webview settings overlay or
   * Add-Model dialogue) into ~/.champ/config.yaml (#123/#126). The YAML file
   * is the single config source since #118; the legacy champ.* VS Code
   * settings no longer exist. Since #126 the config lives only at the
   * user level — never the workspace.
   */
  private async persistProviderSettings(
    providerId: string,
    model: string,
    baseUrl?: string,
  ): Promise<void> {
    const root = os.homedir();
    const dirUri = vscode.Uri.file(path.join(root, ".champ"));
    const fileUri = vscode.Uri.file(path.join(root, ".champ", "config.yaml"));

    let previousText: string | null = null;
    try {
      previousText = new TextDecoder().decode(
        await vscode.workspace.fs.readFile(fileUri),
      );
    } catch {
      previousText = null; // no file yet
    }

    const { yaml: updated } = upsertProviderInYaml(
      previousText,
      { providerId, baseUrl, model },
      { setActive: true },
    );
    try {
      await vscode.workspace.fs.createDirectory(dirUri);
    } catch {
      // already exists
    }
    await vscode.workspace.fs.writeFile(
      fileUri,
      new TextEncoder().encode(updated),
    );
  }

  private async resolveOverlayHunk(
    msg: {
      filePath: string;
      line: number;
      hunkIndex?: number;
      batchId?: string;
    },
    action: "accept" | "reject",
  ): Promise<void> {
    if (!this.diffOverlayController) {
      this.postMessage(
        createHunkResolutionResult({
          filePath: msg.filePath,
          line: msg.line,
          hunkIndex: msg.hunkIndex,
          batchId: msg.batchId,
          status: "failed",
          reason: "Diff overlay controller unavailable",
        }),
      );
      return;
    }
    const res =
      action === "accept"
        ? await this.diffOverlayController.acceptHunkAtLine(
            msg.filePath,
            msg.line,
          )
        : await this.diffOverlayController.rejectHunkAtLine(
            msg.filePath,
            msg.line,
          );
    this.postMessage(
      createHunkResolutionResult({
        filePath: msg.filePath,
        line: msg.line,
        hunkIndex: res.hunkIndex ?? msg.hunkIndex,
        batchId: msg.batchId,
        status: res.status,
        ...(res.reason ? { reason: res.reason } : {}),
      }),
    );
  }

  /**
   * Run a shell command (requested from a webview bash code-block "Run" button)
   * and stream stdout chunks back to the webview as TerminalOutputChunkMessage.
   *
   * Security controls are delegated to run_terminal_cmd via ToolRegistry, which
   * applies policy/profile gating, git safety, sandboxes, approval, and
   * ExecutionBackend isolation/resource limits.
   */
  private async handleRunInTerminal(
    command: string,
    executionId: string,
  ): Promise<void> {
    const workspaceRoot =
      vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? process.cwd();

    try {
      await executeTerminalCommand({
        command,
        executionId,
        workspaceRoot,
        abortSignal: this.activeAbortController?.signal,
        policy: this.policy,
        permissionProfile: parseOptionalPermissionProfile(
          vscode.workspace.getConfiguration("champ").get("permissionProfile"),
          "champ.permissionProfile",
        ),
        requestApproval: this.buildApprovalCallback(),
        postChunk: (text, done) => {
          this.postMessage(createTerminalOutputChunk(executionId, text, done));
        },
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.postMessage(
        createTerminalOutputChunk(executionId, `Error: ${message}\n`, true),
      );
    }
  }

  /**
   * Build a requestApproval callback that posts an approvalRequest to
   * the webview and waits for the matching approvalResponse. The
   * callback shape matches AgentController's ProcessMessageOptions.
   */
  private buildApprovalCallback(): (
    description: string,
    preview?: ToolPreview,
  ) => Promise<boolean> {
    return (description, preview) =>
      new Promise<boolean>((resolve) => {
        const id = `approval_${Date.now().toString(36)}_${Math.random()
          .toString(36)
          .slice(2, 9)}`;
        this.pendingApprovals.set(id, resolve);
        this.postMessage({
          type: "approvalRequest",
          id,
          description,
          ...(preview ? { preview } : {}),
        });
      });
  }

  private syncPermissionsToStatus(yoloOverride?: boolean): void {
    const cfg = vscode.workspace.getConfiguration?.("champ");
    const explicitProfile = parseOptionalPermissionProfile(
      cfg?.get?.("permissionProfile"),
      "champ.permissionProfile",
    );
    const yoloMode =
      yoloOverride ?? cfg?.get?.<boolean>("yoloMode", false) === true;
    const effective =
      explicitProfile ?? (yoloMode ? "autonomous" : "supervised");
    this.updateOperationalStatus({
      permissions: {
        profile: effective,
        yoloMode,
      },
    });
  }

  private async handleUserMessage(text: string): Promise<void> {
    // Capture the session generation before any await. A "new chat" during
    // this dispatch invalidates it, so no queued callback may execute later.
    const generation = this.sessionGeneration;

    // Cancel any previous request so a new one always wins.
    this.handleCancel();

    // Notify the extension host so it can auto-label sessions, etc.
    // Must fire before any early returns so Composer mode also triggers
    // session auto-labeling.
    this.userMessageCallback?.(text);

    if (generation !== this.sessionGeneration) return;

    // Composer mode: route to the multi-agent workflow panel instead of
    // the regular chat. The WorkflowPanel shows plan→diff→apply UX.
    if (this.agent.getMode() === "composer") {
      void vscode.commands.executeCommand("champ.runMultiAgent", text);
      return;
    }

    const controller = new AbortController();
    this.activeAbortController = controller;
    const turnStartedAt = Date.now();
    const configuredMaxIterations = normalizeConfiguredMaxIterations(
      vscode.workspace
        .getConfiguration?.("champ")
        ?.get?.<number>("maxIterations"),
    );
    this.syncPermissionsToStatus();
    this.updateOperationalStatus({
      execution: probeExecutionStatus(),
      task: {
        state: "running",
        iteration: 0,
        maxIterations: configuredMaxIterations,
        currentTool: undefined,
        startedAt: turnStartedAt,
        elapsedMs: 0,
      },
    });

    // First, expand slash commands. /<name> at the start of the message
    // is looked up in the skill registry; the matching skill's template
    // (with {{variables}} resolved) replaces the user's literal text.
    const skillExpanded = this.expandSkill(text);

    // Then resolve any @-symbol references and append the resolved
    // content to the message. The user's literal text is preserved
    // verbatim at the top so the model still sees the original phrasing.
    const contextResolved = await this.resolveContextReferences(skillExpanded);

    if (generation !== this.sessionGeneration) return;

    // Append any pending file attachments and clear the buffer.
    const enrichedContent = this.enrichWithAttachments(contextResolved);

    // Wire the agent's stream events to the webview for live rendering.
    // Dispose the prior listener first so we don't leak subscriptions.
    this.streamListenerDispose?.();
    this.statusListenerDispose?.();
    this.thinkingTagRouter = new ThinkingTagRouter();
    this.streamListenerDispose = this.agent.onStreamDelta(
      (delta: StreamDelta) => {
        if (generation !== this.sessionGeneration) return;
        forwardStreamDeltaToWebview(
          {
            thinkingTagRouter: this.thinkingTagRouter,
            editTracker: this.editTracker,
            diffOverlayController: this.diffOverlayController,
            postMessage: (m) => this.postMessage(m),
            onStreamError: (err) => this.streamErrorCallback?.(err),
            onStreamDone: (usage) => {
              this._pendingStreamUsage = usage;
            },
            emitEditSummary: (edits) => this.emitEditSummary(edits),
          },
          delta,
        );
      },
    );
    this.statusListenerDispose =
      this.agent.onStatusEvent?.((evt) => {
        if (generation !== this.sessionGeneration) return;
        this.applyAgentStatusEvent(evt, turnStartedAt);
      }) ?? null;

    // Attach the edit tracker so file edits are captured for diff review.
    this.agent.setEditReviewTracker?.(this.editTracker);

    console.log("[champ] stream start");
    try {
      if (generation !== this.sessionGeneration) return;
      await this.agent.processMessage(enrichedContent, {
        maxIterations: normalizeConfiguredMaxIterations(
          vscode.workspace
            .getConfiguration("champ")
            .get<number>("maxIterations"),
        ),
        abortSignal: controller.signal,
        requestApproval: this.buildApprovalCallback(),
        policy: this.policy,
        permissionProfile: parseOptionalPermissionProfile(
          vscode.workspace.getConfiguration("champ").get("permissionProfile"),
          "champ.permissionProfile",
        ),
        onBeforeMutation: this.mutationCheckpointer,
        onPiiRedacted: (summary) => {
          this.postMessage(createPiiNotice(summary));
        },
      });
      if (generation !== this.sessionGeneration) return;
      // Notify extension host exactly once — triggers save + metrics.
      // Use usage captured from the "done" delta if available.
      this.streamCompletedCallback?.(this._pendingStreamUsage);
    } catch (err) {
      if (generation !== this.sessionGeneration) return;
      if (err instanceof PromptInjectionError) {
        // Injection blocked — show clear UI message, fire stream-end so the
        // UI returns to idle state, and report via the error callback for
        // telemetry aggregation.
        this.postMessage(createStreamEnd());
        this.streamErrorCallback?.(
          `injection_blocked:${err.guardResult.category ?? "unknown"}`,
        );
        console.log(
          `[champ] stream end (error=injection_blocked:${err.guardResult.category ?? "unknown"})`,
        );
      } else {
        const message = err instanceof Error ? err.message : String(err);
        this.postMessage(createError(message));
        this.streamErrorCallback?.(message);
        console.log(`[champ] stream end (error=${message})`);
      }
    } finally {
      if (this.activeAbortController === controller) {
        this.activeAbortController = null;
      }
      // A stale request must not dispose the newer session's listener.
      if (generation === this.sessionGeneration) {
        this.streamListenerDispose?.();
        this.streamListenerDispose = null;
        this.statusListenerDispose?.();
        this.statusListenerDispose = null;
        this._pendingStreamUsage = undefined;
      }
    }
  }

  private applyAgentStatusEvent(
    evt: import("../agent/agent-controller").AgentStatusEvent,
    turnStartedAt: number,
  ): void {
    const elapsedMs = Date.now() - turnStartedAt;
    const budgetPatch = evt.budgetRemaining
      ? {
          consumedTokens: evt.budgetRemaining.consumedTokens,
          remainingTokens: evt.budgetRemaining.remainingTokens,
          consumedUsd: evt.budgetRemaining.consumedUsd,
          remainingUsd: evt.budgetRemaining.remainingUsd,
          limitLabel: evt.budgetRemaining.limitLabel,
        }
      : undefined;

    switch (evt.phase) {
      case "turn_start":
        this.updateOperationalStatus({
          ...(evt.model || evt.provider
            ? {
                model: {
                  id: evt.model ?? this.operationalStatus.model.id,
                  provider:
                    evt.provider ?? this.operationalStatus.model.provider,
                  isFailover: false,
                },
              }
            : {}),
          ...(evt.routingMode
            ? {
                routing: {
                  mode: evt.routingMode,
                  reason: evt.routingReason,
                },
              }
            : {}),
          ...(evt.contextLimit !== undefined
            ? {
                context: {
                  limitTokens: evt.contextLimit,
                  remainingTokens: Math.max(
                    0,
                    evt.contextLimit -
                      this.operationalStatus.context.usedTokens,
                  ),
                },
              }
            : {}),
          ...(budgetPatch ? { budget: budgetPatch } : {}),
          task: {
            state: "running",
            iteration: 0,
            maxIterations:
              evt.maxIterations ?? this.operationalStatus.task.maxIterations,
            currentTool: undefined,
            startedAt: turnStartedAt,
            elapsedMs: 0,
          },
        });
        break;
      case "iteration":
        this.updateOperationalStatus({
          task: {
            iteration: evt.iteration ?? this.operationalStatus.task.iteration,
            maxIterations:
              evt.maxIterations ?? this.operationalStatus.task.maxIterations,
            elapsedMs,
          },
        });
        break;
      case "compacting":
        this.updateOperationalStatus({
          context: { compactionState: "compacting" },
        });
        break;
      case "compacted":
        this.updateOperationalStatus({
          context: {
            compactionState: "compacted",
            compactions:
              evt.compactions ?? this.operationalStatus.context.compactions + 1,
          },
        });
        break;
      case "tool_start":
        this.updateOperationalStatus({
          task: { currentTool: evt.toolName, elapsedMs },
        });
        break;
      case "tool_end":
        this.updateOperationalStatus({
          task: { currentTool: undefined, elapsedMs },
        });
        break;
      case "usage": {
        const used =
          evt.contextUsed ?? this.operationalStatus.context.usedTokens;
        const limit =
          evt.contextLimit ?? this.operationalStatus.context.limitTokens;
        this.updateOperationalStatus({
          ...(evt.model || evt.provider
            ? {
                model: {
                  id: evt.model ?? this.operationalStatus.model.id,
                  provider:
                    evt.provider ?? this.operationalStatus.model.provider,
                  isFailover: evt.isFailover,
                },
              }
            : {}),
          context: {
            usedTokens: used,
            limitTokens: limit,
            remainingTokens: Math.max(0, limit - used),
            ...(evt.compactions && evt.compactions > 0
              ? { compactionState: "compacted", compactions: evt.compactions }
              : {}),
          },
          ...(budgetPatch ? { budget: budgetPatch } : {}),
          task: { elapsedMs },
        });
        break;
      }
      case "turn_end":
        this.updateOperationalStatus({
          ...(budgetPatch ? { budget: budgetPatch } : {}),
          task: {
            state: evt.cancelled ? "cancelled" : "idle",
            currentTool: undefined,
            elapsedMs,
          },
        });
        break;
    }
  }

  private handleNewChat(): void {
    this.sessionGeneration += 1;
    this.handleCancel();
    this.pendingAttachments = [];
    this.postMessage({ type: "clearAttachments" as never } as never);
    this.agent.reset();
    this.postMessage(createConversationHistory([]));
  }

  private handleCancel(): void {
    void this.agent.abortTurn?.();
    if (this.activeAbortController) {
      this.updateOperationalStatus({
        task: { state: "cancelling", currentTool: undefined },
      });
      this.activeAbortController.abort();
      this.activeAbortController = null;
    }
    // Reject all pending tool-approval promises so they don't leak.
    for (const resolve of this.pendingApprovals.values()) {
      resolve(false);
    }
    this.pendingApprovals.clear();
  }

  /**
   * Handle a slash-command autocomplete request from the webview.
   * Merges the shared built-in command list with skill-registry matches and
   * posts one skillAutocompleteResponse; the webview gets the same commands
   * the CLI/TUI advertise even when no skills are installed.
   */
  private handleSkillAutocompleteRequest(prefix: string): void {
    const matches = this.skillRegistry?.matchPrefix(prefix) ?? [];
    const skills = matches.map((s) => ({
      name: s.metadata.name,
      description: s.metadata.description,
    }));
    this.postMessage(
      createSkillAutocompleteResponse(
        commandSuggestions(prefix, skills),
        prefix,
      ),
    );
  }

  /**
   * If the user's text starts with `/<name>`, look up the skill in the
   * registry, build a SkillContext from the active editor + the rest
   * of the user input, resolve {{variables}} in the template, and
   * return the resolved prompt. Falls through to the original text
   * when:
   *   - no skill registry is attached
   *   - the message doesn't start with /
   *   - the slash command is not a known skill
   */
  private expandSkill(text: string): string {
    if (!this.skillRegistry) return text;
    const match = text.match(/^\/([A-Za-z][\w-]*)\s*(.*)$/s);
    if (!match) return text;
    const name = match[1];
    const userInput = match[2] ?? "";

    const skill = this.skillRegistry.get(name);
    if (!skill) return text;

    // Without a context provider + resolver we can't substitute
    // variables — fall back to the raw template so the model at least
    // sees the prompt rather than the literal /<name>.
    if (!this.skillContextProvider || !this.skillVariableResolver) {
      return skill.template;
    }

    const context = this.skillContextProvider.build(userInput);
    return this.skillVariableResolver(skill.template, context);
  }

  /**
   * Scan the user's message for @-symbol references and append the
   * resolved content. The original text is preserved at the top of
   * the returned string so the model still sees the user's phrasing.
   * Returns the original text unchanged if no resolver is attached or
   * no references are found.
   */
  private async resolveContextReferences(text: string): Promise<string> {
    if (!this.contextResolver) return text;

    const refs = this.contextResolver.parseReferences(text);

    const autoContextEnabled = vscode.workspace
      .getConfiguration("champ")
      .get<boolean>("autoContext.enabled", true);

    if (refs.length === 0 && autoContextEnabled) {
      const editorCtx = this.contextResolver.getEditorContext?.();
      if (editorCtx?.filePath) {
        const injectedRef: import("../agent/context-resolver").ContextReference =
          {
            type: "file",
            value: editorCtx.filePath,
            start: 0,
            end: 0,
          };
        let injectedResolved: Array<{
          type: string;
          label: string;
          content: string;
        }>;
        try {
          injectedResolved = await this.contextResolver.resolve([injectedRef]);
        } catch {
          return text;
        }
        if (injectedResolved.length > 0) {
          const baseName = path.basename(editorCtx.filePath);
          this.postMessage({ type: "autoContextNotice", files: [baseName] });
          const sections = injectedResolved
            .map((r) => `--- ${r.label} ---\n${r.content}`)
            .join("\n\n");

          // Also inject a passive git diff summary so the agent sees what
          // files are currently changed without the user having to say so.
          const gitContext = await this.getGitDiffSummary();
          const gitSection = gitContext
            ? `\n\n# Current git changes\n${gitContext}`
            : "";

          return `${text}\n\n# Referenced context\n\n${sections}${gitSection}`;
        }
      }

      // Even without an active file, inject git diff summary as passive context
      const gitContext = await this.getGitDiffSummary();
      if (gitContext) {
        return `${text}\n\n# Current git changes\n${gitContext}`;
      }
      return text;
    }

    if (refs.length === 0) return text;

    // For bare @Codebase with no explicit query, derive a search query
    // from the surrounding message text.
    //
    // Strategy: for each bare @Codebase token, use the text that appears
    // *before* the token (up to the previous reference boundary) as the
    // query. This gives each @Codebase a distinct, contextually relevant
    // query when multiple tokens appear in one message.
    //
    // Example: "explain auth @Codebase then explain caching @Codebase"
    //   → first  @Codebase gets "explain auth"
    //   → second @Codebase gets "then explain caching"
    //
    // If no before-text is found (token is first word), fall back to the
    // full stripped message. If that is also empty (bare "@Codebase" only),
    // leave value as "" so the resolver shows a clear "no query" message.
    const strippedText = text.replace(/@Codebase\b/g, "").trim();
    const enrichedRefs = refs.map((ref, idx) => {
      if (ref.type !== "codebase" || ref.value.trim()) return ref;
      // Find the end of the previous reference (or start of string).
      const prevEnd = idx === 0 ? 0 : (refs[idx - 1]?.end ?? 0);
      const before = text.slice(prevEnd, ref.start).trim();
      const query = before || strippedText;
      return query ? { ...ref, value: query } : ref;
    });

    let resolved: Array<{ type: string; label: string; content: string }>;
    try {
      resolved = await this.contextResolver.resolve(enrichedRefs);
    } catch {
      return text;
    }

    if (resolved.length === 0) return text;

    const sections = resolved
      .map((r) => `--- ${r.label} ---\n${r.content}`)
      .join("\n\n");

    return `${text}\n\n# Referenced context\n\n${sections}`;
  }

  /**
   * If there are pending file attachments, either append them to the
   * message text (text-only attachments) or return a ContentBlock[]
   * array (when any attachment is an image). Clears the buffer.
   * Returns the original text unchanged when no attachments are pending.
   */
  private enrichWithAttachments(text: string): string | ContentBlock[] {
    if (this.pendingAttachments.length === 0) return text;

    const hasImages = this.pendingAttachments.some((a) => a.isImage);
    if (!hasImages) {
      const sections = this.pendingAttachments
        .map((a) => `--- ${a.filename} ---\n${a.content}`)
        .join("\n\n");
      this.pendingAttachments = [];
      return `${text}\n\n# Attached file content (already available inline — analyze directly, do not call read_file for these)\n\n${sections}`;
    }

    const blocks: ContentBlock[] = [{ type: "text", text }];
    for (const att of this.pendingAttachments) {
      if (att.isImage && att.imageData) {
        blocks.push({
          type: "image",
          imageData: att.imageData,
          mimeType: att.mimeType,
        });
      } else {
        blocks.push({
          type: "text",
          text: `\n\n--- ${att.filename} (inline — analyze directly) ---\n${att.content}`,
        });
      }
    }
    this.pendingAttachments = [];
    return blocks;
  }

  /** Public entry point for forwarding tool results from the registry. */
  notifyToolResult(toolName: string, result: string, success: boolean): void {
    this.postMessage(createToolCallResult(toolName, result, success));
  }

  /**
   * Return a compact git diff --stat summary of the current workspace.
   * Shows which files are changed and by how many lines — no content.
   * Returns empty string on any failure (no git, not a repo, etc.).
   */
  private async getGitDiffSummary(): Promise<string> {
    const root = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
    if (!root) return "";
    return new Promise<string>((resolve) => {
      execFile(
        "git",
        ["diff", "--stat", "HEAD", "--no-color"],
        { cwd: root, timeout: 2000, maxBuffer: 16 * 1024 },
        (err, stdout) => {
          if (err || !stdout.trim()) {
            resolve("");
          } else {
            // Keep only the stat lines, strip the summary line (last line)
            const lines = stdout.trim().split("\n");
            const stat = lines.slice(0, -1).join("\n"); // drop "N files changed…"
            resolve(stat.length > 0 ? stat.slice(0, 2000) : ""); // cap at 2KB
          }
        },
      );
    });
  }

  /** Post an editSummary message for all edits accumulated this turn. */
  private emitEditSummary(edits: EditRecord[]): void {
    if (edits.length === 0) return;
    // Retain untruncated host-side records for revert verification.
    for (const edit of edits) {
      this.editRecordsByPath.set(edit.path, { ...edit });
    }
    // Cap content size before serialising through VS Code's postMessage channel.
    // Oversized messages fail silently or crash the webview; 50 KB per side is
    // generous for display purposes while staying well within safe limits.
    const MAX_CHARS = 50_000;
    const cappedEdits = edits.map((e) => ({
      ...e,
      oldContent:
        e.oldContent.length > MAX_CHARS
          ? e.oldContent.slice(0, MAX_CHARS) + "\n…[truncated]"
          : e.oldContent,
      newContent:
        e.newContent.length > MAX_CHARS
          ? e.newContent.slice(0, MAX_CHARS) + "\n…[truncated]"
          : e.newContent,
    }));
    this.postMessage({
      type: "editSummary",
      batchId: randomUUID(),
      edits: cappedEdits,
    });
  }

  /** Revert a file to its pre-edit content. */
  private async revertFileEdit(
    relativePath: string,
    restoreContent: string,
  ): Promise<void> {
    const workspaceRoot =
      vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? "";
    const absPath = resolveInWorkspace(workspaceRoot, relativePath);
    if (!absPath) {
      this.postMessage(
        createError(
          `Revert failed for ${relativePath}: path is outside the workspace or invalid`,
        ),
      );
      return;
    }

    const uri = vscode.Uri.file(absPath);
    const encoder = new TextEncoder();
    const hostRecord = this.editRecordsByPath.get(relativePath);
    try {
      const currentBytes = await vscode.workspace.fs.readFile(uri);
      const currentContent = new TextDecoder().decode(currentBytes);
      if (hostRecord && currentContent !== hostRecord.newContent) {
        const reason = `Underlying file ${relativePath} changed after the agent produced this diff; refused to silently overwrite concurrent edits.`;
        this.postMessage({
          type: "diffConflict",
          filePath: relativePath,
          reason,
          detectedAt: new Date().toISOString(),
        });
        this.postMessage(
          createError(
            `Revert failed for ${relativePath}: file changed since the edit`,
          ),
        );
        return;
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.postMessage(
        createError(`Revert failed for ${relativePath}: ${message}`),
      );
      return;
    }

    const contentToRestore = hostRecord?.oldContent ?? restoreContent;
    if (!hostRecord) {
      this.postMessage(
        createError(
          `Warning: reverting ${relativePath} without host-side verification record`,
        ),
      );
    }

    try {
      await vscode.workspace.fs.writeFile(
        uri,
        encoder.encode(contentToRestore),
      );
      if (hostRecord) {
        this.editRecordsByPath.delete(relativePath);
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      this.postMessage(
        createError(`Revert failed for ${relativePath}: ${message}`),
      );
    }
  }

  /**
   * Render the webview HTML. Loads the chat UI bundle from the
   * webview-ui/dist directory (or an inline fallback during tests).
   */
  private renderHtml(webview: vscode.Webview): string {
    const nonce = this.generateNonce();
    // Resolve URIs for the webview bundle. In tests these may be
    // undefined because the mock Uri.joinPath returns a stub, which
    // is fine — the HTML still contains the <!DOCTYPE html> marker
    // the tests look for.
    let scriptUri = "";
    let styleUri = "";
    let codiconUri = "";
    let componentsUri = "";
    let hljsUri = "";
    let hljsCssUri = "";
    try {
      const scriptPath = vscode.Uri.joinPath(
        this.extensionUri,
        "webview-ui",
        "dist",
        "main.js",
      );
      const componentsPath = vscode.Uri.joinPath(
        this.extensionUri,
        "webview-ui",
        "dist",
        "components.js",
      );
      const stylePath = vscode.Uri.joinPath(
        this.extensionUri,
        "webview-ui",
        "dist",
        "main.css",
      );
      const codiconPath = vscode.Uri.joinPath(
        this.extensionUri,
        "webview-ui",
        "dist",
        "codicons",
        "codicon.css",
      );
      const hljsPath = vscode.Uri.joinPath(
        this.extensionUri,
        "webview-ui",
        "dist",
        "highlight.min.js",
      );
      const hljsCssPath = vscode.Uri.joinPath(
        this.extensionUri,
        "webview-ui",
        "dist",
        "highlight-dark.min.css",
      );
      scriptUri = webview.asWebviewUri(scriptPath).toString();
      componentsUri = webview.asWebviewUri(componentsPath).toString();
      styleUri = webview.asWebviewUri(stylePath).toString();
      codiconUri = webview.asWebviewUri(codiconPath).toString();
      hljsUri = webview.asWebviewUri(hljsPath).toString();
      hljsCssUri = webview.asWebviewUri(hljsCssPath).toString();
    } catch {
      // Test environment — leave URIs empty.
    }

    const cspSource = webview.cspSource ?? "vscode-resource:";

    return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <meta http-equiv="Content-Security-Policy"
        content="default-src 'none';
                 connect-src ${cspSource};
                 style-src ${cspSource};
                 script-src 'nonce-${nonce}';
                 img-src ${cspSource} data:;
                 font-src ${cspSource};" />
  ${codiconUri ? `<link href="${codiconUri}" rel="stylesheet" />` : ""}
  <link href="${styleUri}" rel="stylesheet" />
  ${hljsCssUri ? `<link href="${hljsCssUri}" rel="stylesheet" />` : ""}
  <title>Champ Chat</title>
  <script nonce="${nonce}">window.__CHAMP_VERSION__="${this.extensionVersion}";</script>
  ${
    hljsUri
      ? `<script nonce="${nonce}">window.__CHAMP_HLJS_SRC__="${hljsUri}";</script>`
      : `<script nonce="${nonce}">window.__CHAMP_HLJS_SRC__=null;</script>`
  }
</head>
<body>
  <div id="app"></div>
  <div id="champ-panels"></div>
  <script nonce="${nonce}">if(!window.vscode&&typeof acquireVsCodeApi==="function"){window.vscode=acquireVsCodeApi();}</script>
  <script nonce="${nonce}" src="${componentsUri}"></script>
  <script nonce="${nonce}" src="${scriptUri}"></script>
</body>
</html>`;
  }

  private generateNonce(): string {
    const { randomBytes } = require("crypto") as typeof import("crypto");
    return randomBytes(32).toString("base64url");
  }
}
