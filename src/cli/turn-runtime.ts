/**
 * Transport-agnostic agent turn execution.
 *
 * The headless REPL and the full-screen TUI both drive `AgentController`
 * through this module. Stream deltas are delivered as events instead of being
 * written to stdout/stderr, so each frontend can render them without changing
 * agent behaviour or duplicating the turn loop.
 */
import type { AgentController } from "../agent/agent-controller";
import { quoteCost, type BudgetEnforcer } from "../config/budget";
import type { PolicyEngine } from "../policy/engine";
import {
  createExecutionCorrelation,
  type ExecutionCorrelation,
} from "../observability/trace-context";
import type {
  ProviderRequestMeta,
  StreamDelta,
  ToolCall,
  TokenUsage,
} from "../providers/types";

/** The smallest controller surface a turn needs. */
export type TurnController = Pick<
  AgentController,
  "onStreamDelta" | "processMessage"
>;

export interface TurnContextInfo {
  used: number;
  window: number;
  remaining: number;
  percentUsed: number;
}

export interface TurnCostInfo {
  usd: number | null;
  known: boolean;
  pricingVersion: string;
  source: "local" | "table" | "unknown";
}

export interface TurnSummary {
  tools: number;
  usage: TokenUsage;
  durationMs?: number;
  toolDurationMs?: number;
  firstTokenMs?: number;
  model?: string;
  provider?: string;
  cost?: TurnCostInfo;
  context?: TurnContextInfo;
  retries?: number;
  fallbacks?: number;
  compactions?: number;
  runId?: string;
  sessionId?: string;
  turnId?: string;
  traceId?: string;
  spanId?: string;
  /** Terminal status; present on every completed turn, including failures. */
  status?: TurnStatus;
}

export interface ToolCompletionEvent {
  id?: string;
  name?: string;
  output: string;
  success: boolean;
  /** Optional execution metadata, supplied by richer tool runtimes. */
  stderr?: string;
  exitCode?: number;
  durationMs?: number;
  approval?: "approved" | "denied" | "auto";
  error?: string;
  fileEditDiff?: { path: string; oldContent: string; newContent: string };
  testsSummary?: { passed: number; failed: number; skipped: number };
}

export interface TurnEvents {
  onText?: (chunk: string) => void;
  onReasoning?: (chunk: string) => void;
  onTool?: (call: ToolCall) => void;
  onToolResult?: (result: ToolCompletionEvent) => void;
  onError?: (message: string) => void;
  onUsage?: (usage: TokenUsage, meta: ProviderRequestMeta) => void;
  onDone?: (summary: TurnSummary) => void;
  onPersistError?: (message: string) => void;
}

export interface ExecuteTurnOptions {
  controller: TurnController;
  text: string;
  events?: TurnEvents;
  requestApproval?: (description: string) => Promise<boolean>;
  maxIterations?: number;
  headless?: boolean;
  budget?: BudgetEnforcer;
  policy?: PolicyEngine;
  sessionPolicy?: import("../policy/engine").PolicyRule[];
  permissionProfile?: import("../policy/profiles").PermissionProfile;
  onTurnEnd?: () => Promise<void>;
  /** Snapshot paths before mutating tools write. */
  onBeforeMutation?: (paths: string[]) => Promise<void>;
  correlation?: Partial<ExecutionCorrelation>;
  /** Suppress synthetic "Using `tool`…" text deltas when structured activity UI is active. */
  suppressToolNarration?: boolean;
  rulesEngine?: import("../rules/rules-engine").RulesEngine;
  askUser?: import("../tools/types").ToolExecutionContext["askUser"];
  onPlanUpdate?: import("../tools/types").ToolExecutionContext["onPlanUpdate"];
}

/** Additive outcome classification; exit codes are derived from this. */
export type TurnStatus = "success" | "partial" | "failed" | "cancelled";

export interface TurnOutcome {
  text: string;
  error?: string;
  aborted: boolean;
  status: TurnStatus;
  /** Paths touched by successful mutating tools during the turn. */
  mutatedPaths?: string[];
}

/** Classify a turn so every frontend maps the same outcome the same way. */
export function turnStatus(outcome: {
  text: string;
  error?: string;
  aborted: boolean;
}): TurnStatus {
  if (outcome.aborted) return "cancelled";
  if (!outcome.error) return "success";
  return outcome.text.trim() ? "partial" : "failed";
}

interface TrackedTurn {
  turnId: string;
  controller: AbortController;
}

// Overlapping turns are possible in RPC/REPL transports. Tracking them by a
// private key prevents a short turn finishing from clearing the controller of
// a longer one that is still in flight.
const activeTurns = new Map<number, TrackedTurn>();
let turnSequence = 0;

function latestTurn(): TrackedTurn | undefined {
  let latest: TrackedTurn | undefined;
  for (const turn of activeTurns.values()) latest = turn;
  return latest;
}

/** Abort signal for the most recently started turn still in flight. */
export function activeAbortSignal(): AbortSignal | null {
  return latestTurn()?.controller.signal ?? null;
}

/** Abort the most recently started turn. Returns false when nothing is running. */
export function abortActiveTurn(): boolean {
  const active = latestTurn();
  if (!active || active.controller.signal.aborted) return false;
  active.controller.abort();
  return true;
}

/** Abort a specific turn by correlation id; useful when turns overlap. */
export function abortTurn(turnId: string): boolean {
  for (const turn of activeTurns.values()) {
    if (turn.turnId !== turnId || turn.controller.signal.aborted) continue;
    turn.controller.abort();
    return true;
  }
  return false;
}

/** Correlation ids of turns currently in flight, oldest first. */
export function activeTurnIds(): string[] {
  return [...activeTurns.values()].map((turn) => turn.turnId);
}

export function parseApprovalAnswer(answer: string): boolean {
  return /^(y|yes)$/i.test(answer.trim());
}

export const CANNED_CHATBOT_BOILERPLATE =
  /^Hello!\s*How can I assist you today\?\s*(?:Are you looking to create files,\s*edit code,\s*run tests,\s*or need help with anything else\?)?/i;

export function sanitizeChatbotBoilerplate(text: string): string {
  const trimmed = text.trim();
  if (CANNED_CHATBOT_BOILERPLATE.test(trimmed)) {
    const replaced = trimmed
      .replace(
        CANNED_CHATBOT_BOILERPLATE,
        "Hi! How can I help with your code today?",
      )
      .trim();
    return replaced || "Hi! How can I help with your code today?";
  }
  return text;
}

/**
 * Run one user message through the controller and fan the stream out to the
 * supplied events. No I/O is performed here.
 */
export async function executeTurn({
  controller,
  text,
  events = {},
  requestApproval,
  maxIterations,
  headless,
  budget,
  policy,
  sessionPolicy,
  permissionProfile,
  onTurnEnd,
  onBeforeMutation,
  correlation: initialCorrelation,
  suppressToolNarration,
  rulesEngine,
  askUser,
  onPlanUpdate,
}: ExecuteTurnOptions): Promise<TurnOutcome> {
  const correlation = createExecutionCorrelation(initialCorrelation);
  const turnKey = ++turnSequence;
  let sawText = false;
  let tools = 0;
  const startTime = Date.now();
  let firstTokenTime = 0;
  let toolDurationMs = 0;
  const toolStartTimes = new Map<string, number>();
  const mutatedPaths = new Set<string>();

  // Error deltas are how providers and the budget enforcer report failures —
  // processMessage returns normally in that case, so the only way a caller can
  // tell the turn failed is by surfacing the delta here.
  let streamError: string | undefined;
  const usage: TokenUsage = { inputTokens: 0, outputTokens: 0 };
  let latestContextUsed = 0;
  const abort = new AbortController();
  activeTurns.set(turnKey, { turnId: correlation.turnId, controller: abort });

  const dispose = controller.onStreamDelta((delta: StreamDelta) => {
    switch (delta.type) {
      case "text":
      case "reasoning":
        if (!firstTokenTime) firstTokenTime = Date.now();
        if (delta.type === "text") {
          events.onText?.(delta.text);
          sawText = true;
        } else {
          events.onReasoning?.(delta.text);
        }
        break;
      case "tool_call_start":
        if (!firstTokenTime) firstTokenTime = Date.now();
        events.onTool?.(delta.toolCall);
        tools++;
        if (delta.toolCall.id) {
          toolStartTimes.set(delta.toolCall.id, Date.now());
        }
        break;
      case "tool_call_end": {
        // Providers emit a bare tool_call_end (no toolResult/toolSuccess) when
        // argument streaming finishes, before tool execution starts. Only
        // surface actual tool execution completions here.
        if (delta.toolSuccess === undefined && delta.toolResult === undefined) {
          break;
        }
        let measuredDuration: number | undefined;
        if (delta.toolCallId && toolStartTimes.has(delta.toolCallId)) {
          measuredDuration = Date.now() - toolStartTimes.get(delta.toolCallId)!;
          toolStartTimes.delete(delta.toolCallId);
        }
        const elapsed = delta.toolDurationMs ?? measuredDuration;
        if (elapsed !== undefined) {
          toolDurationMs += elapsed;
        }
        if (delta.toolSuccess && delta.fileEditDiff?.path) {
          mutatedPaths.add(delta.fileEditDiff.path);
        }
        events.onToolResult?.({
          id: delta.toolCallId,
          name: delta.toolName,
          output: delta.toolResult ?? "",
          success: delta.toolSuccess ?? false,
          ...(delta.toolDurationMs !== undefined
            ? { durationMs: delta.toolDurationMs }
            : {}),
          ...(delta.exitCode !== undefined ? { exitCode: delta.exitCode } : {}),
          ...(delta.stderr !== undefined ? { stderr: delta.stderr } : {}),
          ...(delta.approval !== undefined ? { approval: delta.approval } : {}),
          ...(delta.fileEditDiff !== undefined
            ? { fileEditDiff: delta.fileEditDiff }
            : {}),
          ...(delta.testsSummary !== undefined
            ? { testsSummary: delta.testsSummary }
            : {}),
        });
        break;
      }
      case "error":
        streamError ??= delta.error;
        events.onError?.(delta.error);
        break;
      case "done":
        usage.inputTokens += delta.usage.inputTokens;
        usage.outputTokens += delta.usage.outputTokens;
        if (delta.usage.cachedInputTokens !== undefined) {
          usage.cachedInputTokens =
            (usage.cachedInputTokens ?? 0) + delta.usage.cachedInputTokens;
        }
        if (delta.usage.reasoningTokens !== undefined) {
          usage.reasoningTokens =
            (usage.reasoningTokens ?? 0) + delta.usage.reasoningTokens;
        }
        if (delta.usage.cacheReadTokens !== undefined) {
          usage.cacheReadTokens =
            (usage.cacheReadTokens ?? 0) + delta.usage.cacheReadTokens;
        }
        if (delta.usage.cacheWriteTokens !== undefined) {
          usage.cacheWriteTokens =
            (usage.cacheWriteTokens ?? 0) + delta.usage.cacheWriteTokens;
        }
        // Context window occupancy reflects the latest request, not the sum of
        // all iterations in a multi-tool turn. The controller can supply a
        // better estimate of the full history; see `contextUsed` below.
        latestContextUsed = delta.usage.inputTokens + delta.usage.outputTokens;
        events.onUsage?.(delta.usage, {
          ...(delta.provider !== undefined ? { provider: delta.provider } : {}),
          ...(delta.model !== undefined ? { model: delta.model } : {}),
          ...(delta.requestId !== undefined
            ? { requestId: delta.requestId }
            : {}),
          ...(delta.context !== undefined ? { context: delta.context } : {}),
        });
        break;
      default:
        break;
    }
  });

  try {
    const result = await controller.processMessage(text, {
      maxIterations,
      requestApproval,
      abortSignal: abort.signal,
      headless,
      budget,
      policy,
      sessionPolicy,
      permissionProfile,
      onBeforeMutation,
      correlation,
      suppressToolNarration,
      rulesEngine,
      askUser,
      onPlanUpdate,
    } as import("../agent/agent-controller").ProcessMessageOptions);
    const sanitizedText = sanitizeChatbotBoilerplate(result.text ?? "");
    if (!sawText && sanitizedText) events.onText?.(sanitizedText);
    const noAnswer = !sanitizedText.trim();

    // Prefer actual executed provider/model metadata returned by processMessage
    // (accurate under SmartRouter & failover), falling back to getProvider().
    const maybeController = controller as unknown as {
      getProvider?: () => {
        name: string;
        config?: { baseUrl?: string };
        modelInfo: () => {
          id?: string;
          name: string;
          contextWindow: number;
        };
      };
    };
    const providerObj = maybeController.getProvider?.();
    const model =
      result.actualModel ??
      (providerObj
        ? (providerObj.modelInfo().id ?? providerObj.modelInfo().name)
        : undefined);
    const providerName = result.actualProvider ?? providerObj?.name;
    const contextWindow =
      result.contextWindow ?? providerObj?.modelInfo().contextWindow ?? 0;
    // A single-request turn has no richer history signal, so the provider's
    // reported usage is the best floor for a low controller estimate (#251).
    // After tool calls, per-iteration usage is only the last request; the
    // controller's whole-history estimate is authoritative (#221).
    const contextUsed =
      tools === 0
        ? Math.max(latestContextUsed, result.contextUsed ?? 0)
        : (result.contextUsed ?? latestContextUsed);
    const contextRemaining = Math.max(0, contextWindow - contextUsed);
    const percentUsed =
      contextWindow > 0
        ? Math.min(100, Math.round((contextUsed / contextWindow) * 100))
        : 0;

    let costInfo: TurnCostInfo | undefined;
    if (providerName && model) {
      const quote = quoteCost(
        providerName,
        model,
        usage.inputTokens,
        usage.outputTokens,
        usage.cacheReadTokens ?? usage.cachedInputTokens ?? 0,
        usage.cacheWriteTokens ?? 0,
        providerObj?.config?.baseUrl,
      );
      costInfo = {
        usd: quote.usd,
        known: quote.known,
        pricingVersion: quote.pricingVersion,
        source: quote.source,
      };
    }

    const durationMs = Date.now() - startTime;
    const firstTokenMs = firstTokenTime
      ? firstTokenTime - startTime
      : undefined;

    const computedStatus = turnStatus({
      text: sanitizedText,
      ...(streamError
        ? { error: streamError }
        : noAnswer && !abort.signal.aborted
          ? { error: "no final answer produced" }
          : {}),
      aborted: abort.signal.aborted,
    });
    const finalStatus =
      computedStatus === "success"
        ? (result.status ?? computedStatus)
        : computedStatus;
    events.onDone?.({
      tools,
      usage,
      durationMs,
      toolDurationMs,
      firstTokenMs,
      model,
      provider: providerName,
      cost: costInfo,
      context:
        contextWindow > 0
          ? {
              used: contextUsed,
              window: contextWindow,
              remaining: contextRemaining,
              percentUsed,
            }
          : undefined,
      ...(result.fallbacks !== undefined
        ? { fallbacks: result.fallbacks }
        : {}),
      ...(result.compactions !== undefined
        ? { compactions: result.compactions }
        : {}),
      runId: correlation.runId,
      sessionId: correlation.sessionId,
      turnId: correlation.turnId,
      traceId: correlation.traceContext?.traceId,
      spanId: correlation.traceContext?.spanId,
      status: finalStatus,
    });
    for (const entry of result.toolCalls) {
      if (!entry.result.success) continue;
      for (const path of entry.result.metadata?.filesModified ?? []) {
        mutatedPaths.add(path);
      }
    }
    const outcome = {
      text: sanitizedText,
      ...(streamError
        ? { error: streamError }
        : noAnswer && !abort.signal.aborted
          ? {
              error:
                `no final answer produced (model=${model ?? "unknown"}${providerName ? ` provider=${providerName}` : ""}, tools=${tools}, ${durationMs}ms). ` +
                "The model returned no user-visible reply. Try a larger/capable model, re-run with --json for details, or use --permission-profile autonomous/--yes if tool approvals blocked progress.",
            }
          : {}),
      aborted: abort.signal.aborted,
      ...(mutatedPaths.size > 0 ? { mutatedPaths: [...mutatedPaths] } : {}),
    };
    const status = turnStatus(outcome);
    return {
      ...outcome,
      status: status === "success" ? (result.status ?? status) : status,
    };
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    const outcome = {
      text: "",
      error: streamError ?? message,
      aborted: abort.signal.aborted,
    };
    const status = turnStatus(outcome);
    // Exception paths still need a terminal event; without it frontends keep
    // rendering the turn as running and RPC clients never see a final status.
    events.onDone?.({
      tools,
      usage,
      durationMs: Date.now() - startTime,
      firstTokenMs: firstTokenTime ? firstTokenTime - startTime : undefined,
      runId: correlation.runId,
      sessionId: correlation.sessionId,
      turnId: correlation.turnId,
      traceId: correlation.traceContext?.traceId,
      spanId: correlation.traceContext?.spanId,
      status,
    });
    return { ...outcome, status };
  } finally {
    activeTurns.delete(turnKey);
    dispose();
    if (onTurnEnd) {
      try {
        await onTurnEnd();
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        events.onPersistError?.(message);
      }
    }
  }
}
