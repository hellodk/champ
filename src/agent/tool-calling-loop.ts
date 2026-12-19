/**
 * ToolCallingLoop: lightweight tool-calling state machine for TeamAgent.
 *
 * Handles both native tool-call deltas (llama3.1 via Ollama) and
 * prompt-based tool invocations (qwen3, gemma). Does NOT import
 * AgentController to avoid circular dependencies.
 *
 * Loop:
 *   1. Call provider.chat(messages, { tools })
 *   2. Collect text chunks + tool calls from stream
 *   3. Execute each tool call via scoped ToolRegistry
 *   4. Append assistant message + tool results to history
 *   5. Repeat until no tool calls or maxIterations reached
 */
import type { LLMProvider, LLMMessage, ContentBlock } from "../providers/types";
import type { ResponseCache } from "../providers/response-cache";
import type { ToolRegistry } from "../tools/registry";
import type { ToolExecutionContext } from "../tools/types";
import type { MetricsCollector } from "../observability/metrics-collector";
import {
  ContextWindowManager,
  isContextOverflowOrMemoryError,
} from "../providers/context-manager";
import { createContextSummariser } from "../providers/context-summariser";
import {
  DEFAULT_TOOL_OUTPUT_BUDGET_CHARS,
  truncateToolOutput,
} from "../utils/tool-output-budget";
import { SecretScanner } from "../safety/secret-scanner";
import { PromptGuard } from "../safety/prompt-guard";
import { executionStatus, type ExecutionStatus } from "./execution-status";
import { DEFAULT_MAX_ITERATIONS } from "./iteration-constants";
export { DEFAULT_MAX_ITERATIONS };

export interface ToolLoopResult {
  /** Final accumulated text from the last LLM turn with no tool calls. */
  text: string;
  /** Total token usage across all iterations. */
  usage: { inputTokens: number; outputTokens: number };
  /** Whether any tool calls were executed. */
  usedTools: boolean;
  /** Error message if execution failed. */
  error?: string;
  /** Additive outcome classification propagated to callers. */
  status?: ExecutionStatus;
  /** Number of tool calls that returned success=false. */
  toolFailures?: number;
}

const MAX_ITERATIONS = DEFAULT_MAX_ITERATIONS;

/** Upper bound on simultaneous read-only tool executions. */
const MAX_PARALLEL_READ_TOOLS = 4;

/** Tools safe to run concurrently (read-only, registered snake_case names). */
const READ_ONLY_TOOLS = new Set([
  "read_file",
  "grep_search",
  "file_search",
  "list_directory",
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

/**
 * Truncate tool result for metrics logging. Preserves first + last halves
 * when output exceeds the limit, with a placeholder in between.
 */
function truncateForMetrics(text: string, limit = 3000): string {
  if (text.length <= limit) return text;
  const half = Math.floor(limit / 2);
  const dropped = text.length - limit;
  return `${text.slice(0, half)}\n... [truncated ${dropped} chars] ...\n${text.slice(-half)}`;
}

export interface ToolLoopBudgetGuard {
  hasHeadroom: () => boolean;
  recordUsage: (inputTokens: number, outputTokens: number) => void;
}

export class ToolCallingLoop {
  private readonly secretScanner = new SecretScanner();
  private readonly promptGuard = new PromptGuard();

  constructor(
    private readonly provider: LLMProvider,
    private readonly toolRegistry: ToolRegistry,
    private readonly context: ToolExecutionContext,
    private readonly metrics?: MetricsCollector,
    private readonly responseCache?: ResponseCache,
    private readonly maxIterations: number = MAX_ITERATIONS,
    private readonly budgetGuard?: ToolLoopBudgetGuard,
    private readonly toolOutputBudgetChars: number = DEFAULT_TOOL_OUTPUT_BUDGET_CHARS,
  ) {}

  async run(
    messages: LLMMessage[],
    onChunk?: (text: string) => void,
  ): Promise<ToolLoopResult> {
    const history: LLMMessage[] = [...messages];
    let totalInputTokens = 0;
    let totalOutputTokens = 0;
    let usedTools = false;
    let toolFailures = 0;
    let finalText = "";

    // One manager per tool-loop turn: it shares the anchored accounting (#137)
    // and the per-turn compaction across iterations (#138).
    const contextManager = new ContextWindowManager(this.provider);

    // Build tool definitions from the scoped registry
    const toolDefs = this.toolRegistry.getDefinitions();
    const secretScanner = new SecretScanner();
    const promptGuard = new PromptGuard();

    // One extra no-tools turn lets the model consume the results of the final
    // tool iteration instead of returning text written before those results.
    for (let iteration = 0; iteration <= this.maxIterations; iteration++) {
      if (this.context.abortSignal?.aborted) {
        return {
          text: finalText,
          usage: {
            inputTokens: totalInputTokens,
            outputTokens: totalOutputTokens,
          },
          usedTools,
          error: "Aborted",
          status: "cancelled",
          toolFailures,
        };
      }
      if (this.budgetGuard && !this.budgetGuard.hasHeadroom()) {
        return {
          text: finalText,
          usage: {
            inputTokens: totalInputTokens,
            outputTokens: totalOutputTokens,
          },
          usedTools,
          error: "Token budget exhausted",
          status: "cancelled",
          toolFailures,
        };
      }

      let iterText = "";
      let iterError: string | undefined;
      let iterInputTokens = 0;
      let iterOutputTokens = 0;
      let toolsAllowed = true;

      // Collect tool calls from stream
      const pendingToolCalls: Array<{
        id: string;
        name: string;
        args: Record<string, unknown>;
      }> = [];

      // One accumulator per tool-call id. Providers interleave parallel
      // tool_call_delta events; a single set of variables mixes their JSON.
      const openToolCalls = new Map<
        string,
        { id: string; name: string; args: string }
      >();
      const finishedToolCallIds = new Set<string>();
      // Malformed tool calls captured for corrective feedback (#106)
      const malformedToolCalls: Array<{
        id: string;
        name: string;
        reason: string;
      }> = [];
      const sealToolCall = (
        id: string,
        name: string,
        rawArgs: string,
      ): void => {
        if (finishedToolCallIds.has(id)) return;
        finishedToolCallIds.add(id);
        openToolCalls.delete(id);
        try {
          pendingToolCalls.push({
            id,
            name,
            args: rawArgs
              ? (JSON.parse(rawArgs) as Record<string, unknown>)
              : {},
          });
        } catch {
          malformedToolCalls.push({
            id,
            name,
            reason: rawArgs.slice(0, 120),
          });
        }
      };

      try {
        // Check response cache before calling the API (Fix 8)
        // Use actual provider + model for proper cache separation
        const messagesJson = JSON.stringify(history);
        if (iteration === 0 && this.responseCache) {
          const cached = this.responseCache.get(
            this.provider.name,
            this.provider.config.model,
            messagesJson,
          );
          if (cached) {
            return {
              text: cached,
              usage: { inputTokens: 0, outputTokens: 0 },
              usedTools: false,
              status: "success",
              toolFailures: 0,
            };
          }
        }

        toolsAllowed = iteration < this.maxIterations;
        const chatTools =
          toolsAllowed && toolDefs.length > 0
            ? toolDefs
            : toolsAllowed
              ? []
              : undefined;
        const estimateToolsOption =
          chatTools && chatTools.length > 0 ? { tools: chatTools } : undefined;

        // Fit the growing history into the provider's window before every call
        // (#138): the loop re-sends everything each iteration, and a couple of
        // large tool results can overflow a small local model's window before
        // the iteration cap is reached.
        let fitted = await contextManager.fitWithSummary(
          history,
          createContextSummariser(this.provider, this.context.abortSignal),
          estimateToolsOption,
        );
        // Compaction replaced the dropped prefix with a summary, so `fitted` is
        // no longer a prefix of the next iteration's history. Any measurement
        // taken now would be stale, so none is recorded (AC 3).
        let compacted = fitted.length < history.length;

        let overflowRetries = 0;
        const MAX_OVERFLOW_RETRIES = 1;
        while (true) {
          let iterEmitted = false;
          let retryCompacted = false;
          iterError = undefined;
          const stream = this.provider.chat(fitted, {
            tools: chatTools,
            abortSignal: this.context.abortSignal,
            // Deterministic decode profile for tool turns (ticket #120).
            taskHint: "toolcall",
          });

          try {
            for await (const delta of stream) {
              if (delta.type === "text" && delta.text) {
                iterEmitted = true;
                iterText += delta.text;
                onChunk?.(delta.text);
              } else if (delta.type === "tool_call_start" && delta.toolCall) {
                iterEmitted = true;
                const id =
                  delta.toolCall.id ??
                  `call_${Date.now()}_${openToolCalls.size + finishedToolCallIds.size}`;
                const name = delta.toolCall.name;
                // Arguments may be fully populated in the start delta (Ollama native)
                // or accumulated via tool_call_delta (Claude / OpenAI)
                const startArgs = delta.toolCall.arguments;
                if (startArgs && Object.keys(startArgs).length > 0) {
                  if (!finishedToolCallIds.has(id)) {
                    finishedToolCallIds.add(id);
                    openToolCalls.delete(id);
                    pendingToolCalls.push({ id, name, args: startArgs });
                  }
                } else if (!finishedToolCallIds.has(id)) {
                  const existing = openToolCalls.get(id);
                  openToolCalls.set(id, {
                    id,
                    name: name || existing?.name || "",
                    args: existing?.args ?? "",
                  });
                }
              } else if (delta.type === "tool_call_delta") {
                const slot = openToolCalls.get(delta.toolCallId);
                if (slot) slot.args += delta.argumentsDelta ?? "";
              } else if (delta.type === "tool_call_end") {
                if (delta.toolCallId) {
                  const slot = openToolCalls.get(delta.toolCallId);
                  if (slot) sealToolCall(slot.id, slot.name, slot.args);
                } else {
                  for (const slot of [...openToolCalls.values()]) {
                    sealToolCall(slot.id, slot.name, slot.args);
                  }
                }
              } else if (delta.type === "error") {
                if (
                  !iterEmitted &&
                  isContextOverflowOrMemoryError(delta.error) &&
                  overflowRetries < MAX_OVERFLOW_RETRIES
                ) {
                  const nextFitted = await contextManager.compactForRetry(
                    fitted,
                    createContextSummariser(
                      this.provider,
                      this.context.abortSignal,
                    ),
                    estimateToolsOption,
                  );
                  if (nextFitted) {
                    fitted = nextFitted;
                    compacted = true;
                    overflowRetries += 1;
                    retryCompacted = true;
                    break;
                  }
                }
                iterError = delta.error;
              } else if (delta.type === "done") {
                if (delta.usage) {
                  iterInputTokens = delta.usage.inputTokens ?? 0;
                  iterOutputTokens = delta.usage.outputTokens ?? 0;
                  // Anchor the next fit on the provider's authoritative prompt token
                  // count for the prefix it just saw (#137). Only usable when the
                  // request was not compacted, so the prefix still describes the
                  // growing history.
                  if (!compacted) {
                    contextManager.recordUsage(
                      fitted,
                      iterInputTokens,
                      estimateToolsOption,
                    );
                  }
                }
                break;
              }
            }
          } catch (err) {
            const errMsg = err instanceof Error ? err.message : String(err);
            if (
              !iterEmitted &&
              isContextOverflowOrMemoryError(errMsg) &&
              overflowRetries < MAX_OVERFLOW_RETRIES
            ) {
              const nextFitted = await contextManager.compactForRetry(
                fitted,
                createContextSummariser(
                  this.provider,
                  this.context.abortSignal,
                ),
                estimateToolsOption,
              );
              if (nextFitted) {
                fitted = nextFitted;
                compacted = true;
                overflowRetries += 1;
                retryCompacted = true;
              }
            }
            if (!retryCompacted) {
              throw err;
            }
          }
          if (!retryCompacted) break;
        }
        for (const slot of openToolCalls.values()) {
          sealToolCall(slot.id, slot.name, slot.args);
        }
      } catch (err) {
        return {
          text: finalText || iterText,
          usage: {
            inputTokens: totalInputTokens,
            outputTokens: totalOutputTokens,
          },
          usedTools,
          error: err instanceof Error ? err.message : String(err),
          status: executionStatus({
            text: finalText || iterText,
            error: err instanceof Error ? err.message : String(err),
            toolFailures,
          }),
          toolFailures,
        };
      }

      totalInputTokens += iterInputTokens;
      totalOutputTokens += iterOutputTokens;
      if (iterInputTokens > 0 || iterOutputTokens > 0) {
        this.budgetGuard?.recordUsage(iterInputTokens, iterOutputTokens);
      }

      if (iterError) {
        return {
          text: iterText,
          usage: {
            inputTokens: totalInputTokens,
            outputTokens: totalOutputTokens,
          },
          usedTools,
          error: iterError,
          status: executionStatus({
            text: iterText,
            error: iterError,
            toolFailures,
          }),
          toolFailures,
        };
      }

      // No tool calls — we're done (unless some were malformed, in which
      // case the model gets one corrective turn; bounded by MAX_ITERATIONS).
      if (pendingToolCalls.length === 0) {
        // A tool cycle already happened: this is the extra no-tools turn that
        // consumes those results. Stop here even if the model emitted text.
        if (usedTools) {
          finalText = iterText;
          break;
        }
        if (malformedToolCalls.length > 0) {
          history.push({
            role: "user",
            content: [
              {
                type: "text",
                text: `⚠️ Your tool call(s) ${malformedToolCalls
                  .map((m) => m.name)
                  .join(", ")} had invalid JSON arguments (${malformedToolCalls
                  .map((m) => m.reason)
                  .join("; ")}). Re-emit with valid JSON.`,
              },
            ],
          });
          continue;
        }
        finalText = iterText;
        // Cache the final response under the SAME key shape used for
        // lookups above (issue #106: key mismatch made entries unreadable).
        if (iteration === 0 && this.responseCache && iterText) {
          this.responseCache.set(
            this.provider.name,
            this.provider.config.model,
            JSON.stringify(messages),
            iterText,
          );
        }
        break;
      }

      // The extra drain turn exists only to consume tool results; never
      // execute calls a model emits after tools were withheld.
      if (!toolsAllowed) {
        finalText = iterText
          ? `${iterText}\n\n⚠️ Reached max tool-calling iterations.`
          : "(reached max tool-calling iterations)";
        break;
      }

      // Surface malformed calls alongside any valid ones so the model can
      // correct them on the next iteration.
      if (malformedToolCalls.length > 0) {
        history.push({
          role: "user",
          content: [
            {
              type: "text",
              text: `⚠️ Some tool call(s) had invalid JSON arguments and were not executed: ${malformedToolCalls
                .map((m) => `${m.name} (${m.reason})`)
                .join("; ")}. Re-emit those with valid JSON.`,
            },
          ],
        });
      }

      // Execute tool calls
      usedTools = true;

      // Build assistant message with tool use blocks
      const assistantContent: ContentBlock[] = [];
      if (iterText) {
        assistantContent.push({ type: "text", text: iterText });
      }
      for (const tc of pendingToolCalls) {
        assistantContent.push({
          type: "tool_use",
          id: tc.id,
          name: tc.name,
          input: tc.args,
        });
      }
      history.push({ role: "assistant", content: assistantContent });

      // Execute tools: read-only tools run concurrently, write tools sequentially.
      const toolResultBlocks: ContentBlock[] = [];
      const allReadOnly = pendingToolCalls.every((tc) =>
        READ_ONLY_TOOLS.has(tc.name),
      );

      const executeOne = async (
        tc: (typeof pendingToolCalls)[number],
      ): Promise<ContentBlock> => {
        const toolStartTime = Date.now();
        let renderedOutput = "";
        let toolSuccess = false;
        let toolError: string | undefined;
        let result: Awaited<ReturnType<ToolRegistry["execute"]>>;
        try {
          if (
            DISK_OBSERVING_TOOLS.has(tc.name) &&
            this.context.stagedEdits &&
            this.context.stagedEdits.size() > 0 &&
            !this.context.abortSignal?.aborted
          ) {
            const flushed = await this.context.stagedEdits.flush(
              this.context.abortSignal,
            );
            for (const change of flushed) {
              this.context.editReviewTracker?.record({
                path: change.relativePath,
                oldContent: change.oldContent,
                newContent: change.newContent,
              });
            }
          }
          result = await this.toolRegistry.execute(
            tc.name,
            tc.args,
            this.context,
          );
          const rawOutput =
            typeof result.output === "string"
              ? result.output
              : JSON.stringify(result.output ?? "");
          const secretScan = secretScanner.scan(rawOutput);
          const injectionCheck = promptGuard.check(secretScan.redacted);
          renderedOutput = injectionCheck.safe
            ? secretScan.redacted
            : `[Tool output blocked — possible prompt injection in ${tc.name} output (${injectionCheck.category ?? "unknown"})]`;
          toolSuccess = result.success;
          if (!result.success) toolFailures++;
        } catch (err) {
          toolError = err instanceof Error ? err.message : String(err);
          toolFailures++;
          this.metrics?.recordToolCall({
            toolName: tc.name,
            startTime: toolStartTime,
            durationMs: Date.now() - toolStartTime,
            success: false,
            args: tc.args,
            error: toolError,
          });
          throw err;
        }
        this.metrics?.recordToolCall({
          toolName: tc.name,
          startTime: toolStartTime,
          durationMs: Date.now() - toolStartTime,
          success: toolSuccess,
          args: tc.args,
          result: truncateForMetrics(renderedOutput),
          error: toolError,
        });
        const secretScan = this.secretScanner.scan(renderedOutput);
        const injectionCheck = this.promptGuard.check(secretScan.redacted);
        const screenedOutput = injectionCheck.safe
          ? secretScan.redacted
          : `[Tool output blocked — possible prompt injection in ${tc.name} output (${injectionCheck.category ?? "unknown"})]`;
        return {
          type: "tool_result",
          toolUseId: tc.id,
          // History gets the budgeted copy (#114 AC3): a 100 KB tool result
          // must not enter the prompt whole, or the next iteration — and every
          // iteration after it — overflows a small local model's window.
          content: truncateToolOutput(
            screenedOutput,
            this.toolOutputBudgetChars,
          ),
          isError: !result.success,
        };
      };

      if (allReadOnly && pendingToolCalls.length > 1) {
        // All tools are read-only — run concurrently, but never more than
        // MAX_PARALLEL_READ_TOOLS at once so a model cannot open dozens of
        // file handles or saturate the shared tool backend in one turn.
        const results: Array<PromiseSettledResult<ContentBlock>> = new Array(
          pendingToolCalls.length,
        );
        let nextIndex = 0;
        const worker = async (): Promise<void> => {
          while (nextIndex < pendingToolCalls.length) {
            const idx = nextIndex++;
            try {
              results[idx] = {
                status: "fulfilled",
                value: await executeOne(pendingToolCalls[idx]),
              };
            } catch (err) {
              results[idx] = {
                status: "rejected",
                reason: err,
              };
            }
          }
        };
        const workerCount = Math.min(
          MAX_PARALLEL_READ_TOOLS,
          pendingToolCalls.length,
        );
        await Promise.all(Array.from({ length: workerCount }, () => worker()));
        for (let i = 0; i < results.length; i += 1) {
          const r = results[i];
          if (r.status === "fulfilled") {
            toolResultBlocks.push(r.value);
          } else {
            const tc = pendingToolCalls[i];
            toolResultBlocks.push({
              type: "tool_result",
              toolUseId: tc.id,
              content:
                r.reason instanceof Error ? r.reason.message : String(r.reason),
              isError: true,
            });
          }
        }
      } else {
        // Sequential execution (write tools, or mixed read/write)
        for (const tc of pendingToolCalls) {
          if (this.context.abortSignal?.aborted) break;
          try {
            const block = await executeOne(tc);
            toolResultBlocks.push(block);
          } catch (err) {
            toolResultBlocks.push({
              type: "tool_result",
              toolUseId: tc.id,
              content: err instanceof Error ? err.message : String(err),
              isError: true,
            });
          }
        }
      }

      // Native providers expect one role="tool" message per tool call, with
      // the matching toolCallId; flattening them into a user message breaks
      // tool-call pairing on OpenAI-compatible endpoints.
      for (const block of toolResultBlocks) {
        if (block.type !== "tool_result") continue;
        history.push({
          role: "tool",
          toolCallId: block.toolUseId,
          content: block.isError ? `Error: ${block.content}` : block.content,
        });
      }
    }

    return {
      text: finalText,
      usage: { inputTokens: totalInputTokens, outputTokens: totalOutputTokens },
      usedTools,
      status: executionStatus({ text: finalText, toolFailures }),
      toolFailures,
    };
  }
}
