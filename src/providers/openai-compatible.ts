/**
 * OpenAICompatibleProvider: generic SSE-based OpenAI-compatible client.
 *
 * Works with any server exposing /v1/chat/completions in OpenAI's
 * streaming format: vLLM, llama.cpp server, text-generation-webui,
 * LM Studio, etc. Unlike OpenAIProvider (which uses the SDK), this
 * provider uses bare fetch so it has no dependency on the SDK's
 * configuration validation, making it more forgiving of non-standard
 * servers.
 */
import type {
  LLMProvider,
  LLMProviderConfig,
  LLMMessage,
  ChatOptions,
  CompleteOptions,
  StreamDelta,
  ModelInfo,
  ContentBlock,
} from "./types";
import { resilientFetch } from "./http-resilience";
import { inputBudget, PER_MESSAGE_TOKEN_OVERHEAD } from "./context-manager";
import { mergeEffectiveDecode } from "@/config/decode-profile";

const DEFAULT_CONTEXT_WINDOW = 8192;

/** Never echo credentials that a server might reflect back in an error body. */
function sanitizeErrorDetail(text: string): string {
  return text
    .split(/\r?\n/)
    .filter(
      (line) =>
        !/api[_-]?key|authorization|bearer|token|secret|password/i.test(line),
    )
    .join(" ")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, 1000);
}

/** Read only the diagnostic fields of an error body, never raw headers. */
async function responseErrorDetail(response: Response): Promise<string> {
  let raw: string;
  try {
    raw = await response.text();
  } catch {
    return "";
  }
  if (!raw) return "";
  try {
    const parsed = JSON.parse(raw) as {
      error?: { message?: unknown } | string;
      message?: unknown;
      detail?: unknown;
    };
    const candidates = [
      typeof parsed.error === "object" ? parsed.error?.message : parsed.error,
      parsed.message,
      parsed.detail,
    ];
    for (const candidate of candidates) {
      if (typeof candidate === "string" && candidate.trim()) {
        return sanitizeErrorDetail(candidate);
      }
    }
  } catch {
    // Plain-text bodies are still useful, after credential scrubbing.
  }
  return sanitizeErrorDetail(raw);
}

/** Map known HTTP error statuses to actionable provider-level diagnostics. */
function httpStatusHint(status: number): string {
  switch (status) {
    case 500:
      return "likely a context window overflow or the model crashed. Try 'New chat' to clear history.";
    case 507:
      return "model memory-admission failure (server/KV-cache memory exhausted for this model or context size) — reduce prompt/context size or unload another model on the server.";
    case 400:
      return "malformed request. Check the model name in your config.";
    case 404:
      return "endpoint not found. Does your baseUrl end with /v1 (e.g. http://host:8000/v1)?";
    default:
      return "";
  }
}

export class OpenAICompatibleProvider implements LLMProvider {
  readonly name: string;
  readonly config: LLMProviderConfig;

  constructor(config: LLMProviderConfig, nameOverride?: string) {
    this.name = nameOverride ?? config.provider ?? "openai-compatible";
    this.config = config;
  }

  supportsToolUse(): boolean {
    // Many OpenAI-compatible servers claim tool support but implement it
    // inconsistently. Default to false; opt in per provider via
    // `supportsTools: true` in .champ/config.yaml when your server emits
    // spec-compliant tool_calls.
    return this.config.supportsTools ?? false;
  }

  supportsStreaming(): boolean {
    return true;
  }

  countTokens(text: string): number {
    if (!text) return 0;
    return Math.max(1, Math.ceil(text.length / 4));
  }

  // Cached context window detected via /props (llama.cpp) or /v1/models.
  private detectedContextWindow: number | null = null;
  private contextDetectionPromise: Promise<void> | null = null;

  modelInfo(): ModelInfo {
    // Kick off detection on first call if not already running.
    if (this.detectedContextWindow === null && !this.contextDetectionPromise) {
      this.contextDetectionPromise = this.detectContextWindow();
    }
    const detected = this.detectedContextWindow ?? DEFAULT_CONTEXT_WINDOW;
    // Rule: an operator-provided window is a cap. Detection may lower the
    // effective window, but never raise it above the configured limit (#181).
    const configured = this.config.contextWindow;
    const contextWindow =
      configured !== undefined && configured > 0
        ? Math.min(detected, configured)
        : detected;
    return {
      id: this.config.model,
      name: this.config.model,
      provider: this.name,
      contextWindow,
      maxOutputTokens: this.config.maxTokens,
      supportsToolUse: this.supportsToolUse(),
      supportsImages: false,
      supportsStreaming: true,
    };
  }

  /**
   * Settle context-window detection before any caller reads `modelInfo()`.
   * Detection is started lazily by `modelInfo()` as well, so both paths share
   * one promise and a failed probe leaves the deterministic default in place.
   */
  async ready(): Promise<void> {
    if (this.detectedContextWindow !== null) return;
    if (!this.contextDetectionPromise) {
      this.contextDetectionPromise = this.detectContextWindow();
    }
    try {
      await this.contextDetectionPromise;
    } catch {
      // Detection swallows its own errors; guard against future changes so a
      // probe failure never blocks the first turn (#177).
    }
  }

  /**
   * Query the llama.cpp /props endpoint (or OpenAI /v1/models fallback)
   * to detect the live context window the server was started with.
   * Caches the result so it's only fetched once per session.
   */
  private async detectContextWindow(): Promise<void> {
    // Try llama.cpp's /props endpoint first — this gives the exact
    // n_ctx the server was started with.
    try {
      const base = (this.config.baseUrl ?? "").replace(/\/v1\/?$/, "");
      const res = await resilientFetch(
        `${base}/props`,
        { headers: this.buildHeaders() },
        { timeoutMs: this.config.requestTimeoutMs, maxRetries: 0 },
      );
      if (res.ok) {
        const data = (await res.json()) as {
          default_generation_settings?: { n_ctx?: number };
          n_ctx?: number;
        };
        const nCtx = data.default_generation_settings?.n_ctx ?? data.n_ctx;
        if (typeof nCtx === "number" && nCtx > 0) {
          this.detectedContextWindow = nCtx;
          console.log(
            `Champ: detected context window ${nCtx} from /props on ${base}`,
          );
          return;
        }
      }
    } catch {
      // /props not supported — fall through.
    }
    // Fallback: try /v1/models for OpenAI-compatible servers that
    // expose max_context_length in the model object.
    try {
      const res = await resilientFetch(
        this.joinUrl("/models"),
        { headers: this.buildHeaders() },
        { timeoutMs: this.config.requestTimeoutMs, maxRetries: 0 },
      );
      if (res.ok) {
        const data = (await res.json()) as {
          data?: Array<{
            id: string;
            max_context_length?: number;
            context_length?: number;
            context_window?: number;
            max_model_len?: number;
            meta?: { n_ctx_train?: number };
          }>;
        };
        const model = data.data?.find((m) => m.id === this.config.model);
        const rawCtx =
          model?.max_context_length ??
          model?.context_length ??
          model?.context_window ??
          model?.max_model_len ??
          model?.meta?.n_ctx_train;
        if (
          typeof rawCtx === "number" &&
          Number.isFinite(rawCtx) &&
          rawCtx > 0
        ) {
          this.detectedContextWindow = rawCtx;
          console.log(
            `Champ: detected context window ${rawCtx} from /v1/models`,
          );
          return;
        }
      }
    } catch {
      // ignore — fall back to default.
    }
    this.detectedContextWindow = DEFAULT_CONTEXT_WINDOW;
    console.log(
      `Champ: using default context window ${DEFAULT_CONTEXT_WINDOW} (no /props or /v1/models info)`,
    );
  }

  async *chat(
    messages: LLMMessage[],
    options?: ChatOptions,
  ): AsyncIterable<StreamDelta> {
    if (options?.abortSignal?.aborted) {
      yield { type: "error", error: "Request aborted before send" };
      yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
      return;
    }

    // Safety net for callers that bypass the agent's context fit (#186):
    // reject an over-budget prompt locally instead of asking the server to
    // render it. The budget is the same helper the agent uses.
    await this.ready();
    const budget = inputBudget(this);
    const estimated = messages.reduce(
      (total, message) =>
        total +
        this.countTokens(this.flattenContent(message.content)) +
        PER_MESSAGE_TOKEN_OVERHEAD,
      0,
    );
    if (estimated > budget) {
      yield {
        type: "error",
        error: `Prompt is too large for the context window (about ${estimated} tokens, budget ${budget}). Shorten the prompt or pick a model with a larger context window.`,
      };
      yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
      return;
    }

    const url = this.joinUrl("/chat/completions");
    const dec = mergeEffectiveDecode({
      explicit: options,
      configOptions: this.config.options,
      taskHint: options?.taskHint,
      base: { temperature: this.config.temperature },
    });
    const body: Record<string, unknown> = {
      model: this.config.model,
      messages: this.convertMessages(messages, !!options?.tools?.length),
      stream: true,
      stream_options: { include_usage: true },
      ...(dec.temperature !== undefined && { temperature: dec.temperature }),
      ...(dec.topP !== undefined && { top_p: dec.topP }),
      ...(dec.topK !== undefined && { top_k: dec.topK }),
      ...(dec.minP !== undefined && { min_p: dec.minP }),
      ...(dec.presencePenalty !== undefined && {
        presence_penalty: dec.presencePenalty,
      }),
      ...(dec.frequencyPenalty !== undefined && {
        frequency_penalty: dec.frequencyPenalty,
      }),
      ...(dec.seed !== undefined && { seed: dec.seed }),
      ...(dec.stop !== undefined && { stop: dec.stop }),
      max_tokens: options?.maxTokens ?? this.config.maxTokens,
      tools: options?.tools?.map((t) => ({
        type: "function",
        function: {
          name: t.name,
          description: t.description,
          parameters: t.parameters,
        },
      })),
      // Structured output (#121): provider-config structuredOutput opt-in
      // pins JSON-object mode. Never constrains tool-call turns — the XML
      // tool prompt needs free text.
      ...(this.config.structuredOutput &&
        options?.taskHint !== "toolcall" && {
          response_format: { type: "json_object" },
        }),
    };

    // One attempt = fetch + stream parse. Some servers (omlx behind a
    // keepalive proxy) intermittently return 200 with zero SSE events;
    // those get exactly one immediate retry.
    const self = this;
    const attempt = async function* (): AsyncIterable<StreamDelta> {
      let retryCount = 0;
      try {
        const response = await resilientFetch(
          url,
          {
            method: "POST",
            headers: self.buildHeaders(),
            body: JSON.stringify(body),
          },
          {
            signal: options?.abortSignal,
            timeoutMs: self.config.requestTimeoutMs,
            onRetry: () => {
              retryCount += 1;
            },
          },
        );

        if (!response.ok || !response.body) {
          const detail = await responseErrorDetail(response);
          const hint = httpStatusHint(response.status);
          const diagnostics = `model=${self.config.model} endpoint=${self.safeEndpoint()} status=${response.status} attempts=${retryCount + 1}`;
          const extra = [hint, detail ? `server: ${detail}` : ""]
            .filter(Boolean)
            .join(" ");
          yield {
            type: "error",
            error: `Request failed: ${response.status} ${response.statusText} (${diagnostics})${extra ? ` — ${extra}` : ""}`,
          };
          yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
          return;
        }

        yield* self.parseSseStream(response.body, options?.abortSignal);
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        yield { type: "error", error: message };
        yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
      }
    }.bind(this);

    // Stream deltas immediately for live rendering, accurate TTFT, and
    // accurate reasoning duration. Hold only the final "done" frame so a
    // truly blank 200 SSE response (zero text/reasoning/tool calls/errors)
    // can still be retried once cleanly without emitting duplicate deltas.
    let emittedContent = false;
    let heldDone: StreamDelta | undefined;
    for await (const delta of attempt()) {
      if (delta.type === "done") {
        heldDone = delta;
        continue;
      }
      emittedContent = true;
      yield delta;
    }
    if (!emittedContent && !options?.abortSignal?.aborted) {
      // Blank response — retry once before giving up.
      yield* attempt();
    } else if (heldDone) {
      yield heldDone;
    }
  }

  async *complete(
    prompt: string,
    options?: CompleteOptions,
  ): AsyncIterable<StreamDelta> {
    if (options?.abortSignal?.aborted) {
      yield { type: "error", error: "Request aborted before send" };
      yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
      return;
    }

    // Hit /v1/completions directly. This matters for completion-only
    // base models (e.g. Qwen2.5-Coder GGUFs) where /v1/chat/completions
    // wraps the prompt in a chat template the base model wasn't trained
    // on, producing weird output. The legacy /v1/completions endpoint
    // sends the prompt verbatim, which is what FIM-aware completion
    // models expect.
    const url = this.joinUrl("/completions");
    const dec = mergeEffectiveDecode({
      explicit: options,
      configOptions: this.config.options,
      taskHint: options?.taskHint,
      base: { temperature: this.config.temperature },
    });
    const body: Record<string, unknown> = {
      model: this.config.model,
      prompt,
      stream: true,
      ...(dec.temperature !== undefined && { temperature: dec.temperature }),
      ...(dec.topP !== undefined && { top_p: dec.topP }),
      ...(dec.topK !== undefined && { top_k: dec.topK }),
      ...(dec.seed !== undefined && { seed: dec.seed }),
      ...(dec.presencePenalty !== undefined && {
        presence_penalty: dec.presencePenalty,
      }),
      ...(dec.frequencyPenalty !== undefined && {
        frequency_penalty: dec.frequencyPenalty,
      }),
      ...(dec.stop !== undefined && { stop: dec.stop }),
      max_tokens: options?.maxTokens ?? this.config.maxTokens,
    };

    let retryCount = 0;
    try {
      const response = await resilientFetch(
        url,
        {
          method: "POST",
          headers: this.buildHeaders(),
          body: JSON.stringify(body),
        },
        {
          signal: options?.abortSignal,
          timeoutMs: this.config.requestTimeoutMs,
          onRetry: () => {
            retryCount += 1;
          },
        },
      );

      // Some servers don't expose /v1/completions; fall back to /v1/chat
      // so the autocomplete still produces something.
      if (response.status === 404) {
        yield* this.chat([{ role: "user", content: prompt }], {
          abortSignal: options?.abortSignal,
          temperature: options?.temperature,
          maxTokens: options?.maxTokens,
        });
        return;
      }

      if (!response.ok || !response.body) {
        const detail = await responseErrorDetail(response);
        const hint = httpStatusHint(response.status);
        const diagnostics = `model=${this.config.model} endpoint=${this.safeEndpoint()} status=${response.status} attempts=${retryCount + 1}`;
        const extra = [hint, detail ? `server: ${detail}` : ""]
          .filter(Boolean)
          .join(" ");
        yield {
          type: "error",
          error: `Completion request failed: ${response.status} ${response.statusText} (${diagnostics})${extra ? ` — ${extra}` : ""}`,
        };
        yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
        return;
      }

      yield* this.parseSseStream(response.body, options?.abortSignal);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      yield { type: "error", error: message };
      yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
    }
  }

  /**
   * Query the /v1/models endpoint for available models.
   * Works with vLLM, llama.cpp, and any OpenAI-compatible server.
   */
  async listModels(
    signal?: AbortSignal,
  ): Promise<Array<{ id: string; name: string }>> {
    try {
      const headers: Record<string, string> = {};
      const apiKey = this.config.apiKey;
      if (apiKey) headers["Authorization"] = `Bearer ${apiKey}`;
      const res = await resilientFetch(
        this.joinUrl("/models"),
        { headers },
        {
          signal,
          timeoutMs: this.config.requestTimeoutMs ?? 30_000,
          maxRetries: 0,
        },
      );
      if (!res.ok) return [];
      const data = (await res.json()) as {
        data?: Array<{ id: string }>;
      };
      return (data.data ?? []).map((m) => ({ id: m.id, name: m.id }));
    } catch {
      return [];
    }
  }

  withModel(modelId: string): OpenAICompatibleProvider {
    return new OpenAICompatibleProvider(
      { ...this.config, model: modelId },
      this.name,
    );
  }

  dispose(): void {
    // Stateless fetch; nothing to release.
  }

  /** Endpoint label for diagnostics, with any embedded credentials removed. */
  private safeEndpoint(): string {
    const raw = this.config.baseUrl ?? "<default>";
    try {
      const url = new URL(raw);
      url.username = "";
      url.password = "";
      for (const key of [...url.searchParams.keys()]) {
        if (/key|token|secret|password/i.test(key))
          url.searchParams.delete(key);
      }
      return url.toString();
    } catch {
      return raw;
    }
  }

  private buildHeaders(): Record<string, string> {
    const headers: Record<string, string> = {
      "Content-Type": "application/json",
      ...(this.config.customHeaders ?? {}),
    };
    if (this.config.apiKey) {
      headers.Authorization = `Bearer ${this.config.apiKey}`;
    }
    return headers;
  }

  private joinUrl(path: string): string {
    const base = (this.config.baseUrl ?? "").replace(/\/+$/, "");
    const suffix = path.startsWith("/") ? path : `/${path}`;
    return `${base}${suffix}`;
  }

  private async *parseSseStream(
    body: ReadableStream<Uint8Array>,
    abortSignal?: AbortSignal,
  ): AsyncIterable<StreamDelta> {
    const reader = body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    let inputTokens = 0;
    let outputTokens = 0;
    let cachedTokens = 0;
    let reasoningTokens = 0;
    // Tracks in-flight streamed tool calls: index -> {id, name}
    const openToolCalls = new Map<number, { id: string; name: string }>();
    let done = false;
    // Guards against servers that return 200 with an empty/truncated SSE
    // body — that is a failure, not a valid blank completion.
    let receivedAnyData = false;

    try {
      while (!done) {
        if (abortSignal?.aborted) {
          yield { type: "error", error: "Request aborted" };
          break;
        }

        const { value, done: readerDone } = await reader.read();
        if (readerDone) break;

        buffer += decoder.decode(value, { stream: true });

        // SSE events are separated by blank lines.
        const events = buffer.split("\n\n");
        buffer = events.pop() ?? "";

        for (const event of events) {
          const lines = event.split("\n");
          for (const line of lines) {
            const trimmed = line.trim();
            if (!trimmed.startsWith("data:")) continue;
            const payload = trimmed.slice(5).trim();
            if (payload === "[DONE]") {
              done = true;
              break;
            }
            receivedAnyData = true;
            try {
              const json = JSON.parse(payload) as {
                choices?: Array<{
                  // /v1/chat/completions shape:
                  delta?: {
                    content?: string;
                    reasoning_content?: string;
                    reasoning?: string;
                    reasoning_text?: string;
                    tool_calls?: Array<{
                      index?: number;
                      id?: string;
                      type?: string;
                      function?: { name?: string; arguments?: string };
                    }>;
                  };
                  // /v1/completions shape:
                  text?: string;
                  finish_reason?: string | null;
                }>;
                usage?: {
                  prompt_tokens?: number;
                  completion_tokens?: number;
                  prompt_tokens_details?: { cached_tokens?: number };
                  completion_tokens_details?: { reasoning_tokens?: number };
                };
              };
              const choice = json.choices?.[0];
              // Handle both shapes so this parser works for chat and
              // legacy completions responses without branching at the
              // call site.
              const text = choice?.delta?.content ?? choice?.text;
              if (text) {
                yield { type: "text", text };
              }
              // Reasoning models (Qwen3.x, DeepSeek-R1, etc.) emit
              // chain-of-thought via a dedicated streaming field. The exact
              // field name varies by server: reasoning_content (OpenAI-adjacent
              // servers), reasoning (some vLLM/vLLM forks), reasoning_text
              // (DeepSeek-style). We emit a dedicated "reasoning" StreamDelta so
              // the webview can render it in a collapsible Thinking section
              // instead of leaking it into the final answer.
              const reasoning =
                choice?.delta?.reasoning_content ??
                choice?.delta?.reasoning ??
                choice?.delta?.reasoning_text;
              if (reasoning) {
                yield { type: "reasoning", text: reasoning };
              }
              // Native OpenAI tool-calling (delta.tool_calls). Arguments
              // stream as fragments across chunks; emit start on first
              // sight of a call, argument deltas after, end on finish.
              const tcDeltas = choice?.delta?.tool_calls;
              if (tcDeltas) {
                for (const tc of tcDeltas) {
                  const idx = tc.index ?? 0;
                  const existing = openToolCalls.get(idx);
                  if (!existing && tc.id) {
                    let args: Record<string, unknown> = {};
                    if (tc.function?.arguments) {
                      try {
                        args = JSON.parse(tc.function.arguments) as Record<
                          string,
                          unknown
                        >;
                      } catch {
                        args = {};
                      }
                    }
                    const call = {
                      id: tc.id,
                      name: tc.function?.name ?? "",
                      arguments: args,
                    };
                    openToolCalls.set(idx, { id: tc.id, name: call.name });
                    yield { type: "tool_call_start", toolCall: call };
                    // If arguments arrived fully-formed in this chunk they
                    // were parsed above; otherwise fragments follow.
                    if (
                      tc.function?.arguments &&
                      Object.keys(args).length === 0
                    ) {
                      // unparseable non-empty args — surface as deltas so
                      // downstream corrective feedback can engage.
                      yield {
                        type: "tool_call_delta",
                        toolCallId: tc.id,
                        argumentsDelta: tc.function.arguments,
                      };
                    }
                  } else if (existing && tc.function?.arguments) {
                    yield {
                      type: "tool_call_delta",
                      toolCallId: existing.id,
                      argumentsDelta: tc.function.arguments,
                    };
                  }
                }
              }
              if (choice?.finish_reason === "tool_calls") {
                for (const [, tc] of openToolCalls) {
                  yield { type: "tool_call_end", toolCallId: tc.id };
                }
                openToolCalls.clear();
              }
              if (json.usage) {
                inputTokens = json.usage.prompt_tokens ?? inputTokens;
                outputTokens = json.usage.completion_tokens ?? outputTokens;
                if (
                  json.usage.prompt_tokens_details?.cached_tokens !== undefined
                ) {
                  cachedTokens = json.usage.prompt_tokens_details.cached_tokens;
                }
                if (
                  json.usage.completion_tokens_details?.reasoning_tokens !==
                  undefined
                ) {
                  reasoningTokens =
                    json.usage.completion_tokens_details.reasoning_tokens;
                }
              }
            } catch {
              // Skip malformed SSE payloads.
            }
          }
        }
      }
    } finally {
      await reader.cancel().catch(() => {});
      reader.releaseLock();
    }

    if (!receivedAnyData && !done) {
      yield {
        type: "error",
        error:
          "Empty or truncated response from server (200 without SSE data). The backend may be overloaded — try again.",
      };
    }

    yield {
      type: "done",
      usage: {
        inputTokens,
        outputTokens,
        cachedInputTokens: cachedTokens,
        reasoningTokens,
      },
    };
  }

  private convertMessages(
    messages: LLMMessage[],
    nativeTools = false,
  ): Array<Record<string, unknown>> {
    // No second trimming pass here (#186): AgentController's context manager
    // already fits the message list, preserves every system message and moves
    // tool-call/result groups atomically. A local suffix walk here used to drop
    // fitting middle turns and split tool groups on the wire.
    const result: Array<Record<string, unknown>> = [];
    for (const msg of messages) {
      const content = this.flattenContent(msg.content);
      // Native tool round-trips must stay structurally linked: an
      // assistant turn that only carried tool calls has empty text but is
      // essential (it carries `tool_calls`), and its result must come back
      // as role "tool" with a matching tool_call_id. Dropping or flattening
      // either one leaves the model unable to tell a tool result apart from
      // ordinary conversation, so it re-issues the same call indefinitely.
      if (nativeTools) {
        if (msg.role === "assistant" && msg.toolCalls?.length) {
          result.push({
            role: "assistant",
            content,
            tool_calls: msg.toolCalls.map((tc) => ({
              id: tc.id,
              type: "function",
              function: {
                name: tc.name,
                arguments: JSON.stringify(tc.arguments ?? {}),
              },
            })),
          });
          continue;
        }
        if (msg.role === "tool") {
          result.push({
            role: "tool",
            tool_call_id: msg.toolCallId ?? "",
            content,
          });
          continue;
        }
      }
      // Skip empty-content messages (e.g. assistant turns that only
      // contained tool calls). Many OpenAI-compatible servers reject
      // them with 400/500.
      if (!content.trim()) continue;
      // Normalize 'tool' role to 'user' for broad compatibility —
      // llama.cpp and some vLLM builds don't accept 'tool' role.
      let role: string = msg.role;
      if (role === "tool") role = "user";
      if (role !== "system" && role !== "user" && role !== "assistant") {
        role = "user";
      }
      result.push({ role, content });
    }
    return result;
  }

  private flattenContent(content: string | ContentBlock[]): string {
    if (typeof content === "string") return content;
    return content
      .map((block) => {
        if (block.type === "text") return block.text;
        if (block.type === "tool_result") return block.content;
        return "";
      })
      .join("");
  }
}
