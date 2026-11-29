/**
 * OllamaProvider: local LLM via Ollama.
 *
 * Ollama exposes two APIs: a native REST interface at /api/chat and
 * /api/generate, and an OpenAI-compatible interface at /v1/chat/completions.
 * This provider uses the native interface because it gives finer control
 * over streaming and model management.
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
  ToolCall,
} from "./types";
import { resilientFetch } from "./http-resilience";
import {
  extractNumCtxFromParameters,
  resolveEffectiveContextWindow,
} from "@/config/context-window";
import { mergeEffectiveDecode } from "@/config/decode-profile";

const DEFAULT_BASE_URL = "http://localhost:11434";

/** Native tool-call arguments must be a JSON object on the StreamDelta contract. */
function normalizeArguments(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

/** Wire shape accepted by Ollama's /api/chat for native tool-call turns. */
interface OllamaWireMessage {
  role: "system" | "user" | "assistant" | "tool";
  content: string;
  tool_calls?: Array<{
    id: string;
    type: "function";
    function: { name: string; arguments: Record<string, unknown> };
  }>;
  tool_name?: string;
}

/**
 * Fallback set of models known to support Ollama's native tool calling API
 * (not just text-based tool tokens). Used only when the /api/show response
 * does not include a `capabilities` field (Ollama < v0.4).
 *
 * Qwen models use their own special token format (<｜tool▁calls▁begin｜>)
 * which our prompt-based parser handles — they should NOT be in this list.
 */
const TOOL_CALLING_MODELS_FALLBACK = new Set([
  "llama3.1",
  "llama3.1:8b",
  "llama3.1:70b",
  "llama3.2",
  "llama3.3",
  "mistral-nemo",
  "mistral-large",
  "command-r",
  "command-r-plus",
  "firefunction-v2",
]);

export class OllamaProvider implements LLMProvider {
  readonly name = "ollama";
  readonly config: LLMProviderConfig;

  constructor(config: LLMProviderConfig) {
    this.config = {
      ...config,
      baseUrl: config.baseUrl ?? DEFAULT_BASE_URL,
    };
  }

  private buildHeaders(): Record<string, string> {
    const headers: Record<string, string> = {
      "Content-Type": "application/json",
    };
    if (this.config.apiKey)
      headers["Authorization"] = `Bearer ${this.config.apiKey}`;
    return headers;
  }

  supportsToolUse(): boolean {
    if (this.detectedToolSupport !== null) {
      return this.detectedToolSupport;
    }
    // Fall back to name-based heuristic (used before detection resolves or if API fails)
    const model = this.config.model.toLowerCase();
    const baseModel = model.split(":")[0];
    return (
      TOOL_CALLING_MODELS_FALLBACK.has(model) ||
      TOOL_CALLING_MODELS_FALLBACK.has(baseModel)
    );
  }

  supportsStreaming(): boolean {
    return true;
  }

  countTokens(text: string): number {
    // Rough approximation for tokens. Ollama exposes /api/tokenize in some
    // versions, but hitting it per-call would be too expensive for context
    // decisions. Character-based estimate is accurate enough.
    if (!text) return 0;
    return Math.max(1, Math.ceil(text.length / 4));
  }

  private detectedContextWindow: number | null = null;
  private detectedToolSupport: boolean | null = null;
  private contextDetectionPromise: Promise<void> | null = null;
  private inThinkingBlock = false;
  private toolCallCounter = 0;

  /**
   * Separate <think>...</think> reasoning blocks produced by Qwen3, DeepSeek-R1,
   * and similar reasoning models from visible answer text. Tracks state across
   * streaming chunks so reasoning can be emitted as dedicated `reasoning`
   * deltas without ever leaking into assistant prose.
   */
  private splitThinkingTokens(chunk: string): {
    text: string;
    reasoning: string;
  } {
    let remaining = chunk;
    let text = "";
    let reasoning = "";

    while (remaining.length > 0) {
      if (this.inThinkingBlock) {
        const closeIdx = remaining.indexOf("</think>");
        if (closeIdx === -1) {
          reasoning += remaining;
          remaining = "";
        } else {
          reasoning += remaining.slice(0, closeIdx);
          remaining = remaining.slice(closeIdx + "</think>".length);
          this.inThinkingBlock = false;
        }
      } else {
        const openIdx = remaining.indexOf("<think>");
        if (openIdx === -1) {
          // Handle a stray closing tag safely if a provider skipped the opener.
          const strayClose = remaining.indexOf("</think>");
          if (strayClose !== -1) {
            text += remaining.slice(strayClose + "</think>".length);
          } else {
            text += remaining;
          }
          remaining = "";
        } else {
          text += remaining.slice(0, openIdx);
          remaining = remaining.slice(openIdx + "<think>".length);
          this.inThinkingBlock = true;
        }
      }
    }

    return { text, reasoning };
  }

  modelInfo(): ModelInfo {
    if (this.detectedContextWindow === null && !this.contextDetectionPromise) {
      this.contextDetectionPromise = this.detectModelCapabilities();
    }
    return {
      id: this.config.model,
      name: this.config.model,
      provider: "ollama",
      contextWindow: this.detectedContextWindow ?? 8192,
      maxOutputTokens: this.config.maxTokens,
      supportsToolUse: this.supportsToolUse(),
      supportsImages: false,
      supportsStreaming: true,
    };
  }

  /**
   * Query Ollama's /api/show endpoint for model metadata including
   * the context length and tool support capability. Returns something like:
   *   { model_info: { "llama.context_length": 32768, ... }, capabilities: ["completion", "tools"] }
   */
  private async detectModelCapabilities(): Promise<void> {
    try {
      const res = await resilientFetch(
        `${this.config.baseUrl}/api/show`,
        {
          method: "POST",
          headers: this.buildHeaders(),
          body: JSON.stringify({ name: this.config.model }),
        },
        { timeoutMs: this.config.requestTimeoutMs },
      );
      if (res.ok) {
        const data = (await res.json()) as {
          model_info?: Record<string, unknown>;
          capabilities?: string[];
          parameters?: string;
          modelfile?: string;
        };

        // Parse context window — key prefix varies: llama.context_length, qwen2.context_length, etc.
        let modelInfoContextLength: number | undefined;
        if (data.model_info) {
          for (const [key, value] of Object.entries(data.model_info)) {
            if (key.endsWith(".context_length") && typeof value === "number") {
              modelInfoContextLength = value;
              break;
            }
          }
        }

        // Runtime num_ctx (parameters/modelfile) overrides model_info: it is
        // the window the server actually runs with (ticket #119).
        this.detectedContextWindow = resolveEffectiveContextWindow({
          numCtxParam: extractNumCtxFromParameters(data.parameters),
          numCtxModelfile: extractNumCtxFromParameters(data.modelfile),
          modelInfoContextLength,
          capWindow: this.config.contextWindow,
          fallback: 8192,
        });
        console.log(
          `Champ: detected Ollama context window ${this.detectedContextWindow} from /api/show`,
        );

        // Parse tool support from capabilities (Ollama v0.4+)
        if (Array.isArray(data.capabilities)) {
          this.detectedToolSupport = data.capabilities.includes("tools");
          console.log(
            `Champ: Ollama model ${this.config.model} tool support from API: ${this.detectedToolSupport}`,
          );
        }
        // If capabilities absent, detectedToolSupport stays null → fallback to name-based check
      }
    } catch {
      // Fallback to defaults.
    }

    // Ensure context window is set (may be null if API didn't provide it)
    if (this.detectedContextWindow === null) {
      this.detectedContextWindow = resolveEffectiveContextWindow({
        capWindow: this.config.contextWindow,
        fallback: 8192,
      });
    }
    // detectedToolSupport stays null if API didn't report capabilities → fallback used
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

    if (this.detectedContextWindow === null) {
      if (!this.contextDetectionPromise) {
        this.contextDetectionPromise = this.detectModelCapabilities();
      }
      await this.contextDetectionPromise;
    }

    // Reset per-request state so thinking-block tracking doesn't leak between calls.
    this.inThinkingBlock = false;

    const url = `${this.config.baseUrl}/api/chat`;
    const dec = mergeEffectiveDecode({
      explicit: options,
      configOptions: this.config.options,
      taskHint: options?.taskHint,
      base: { temperature: this.config.temperature },
    });
    const body = {
      model: this.config.model,
      messages: this.convertMessages(messages),
      stream: true,
      options: {
        ...(dec.temperature !== undefined && { temperature: dec.temperature }),
        ...(dec.topP !== undefined && { top_p: dec.topP }),
        ...(dec.topK !== undefined && { top_k: dec.topK }),
        ...(dec.minP !== undefined && { min_p: dec.minP }),
        ...(dec.repeatPenalty !== undefined && {
          repeat_penalty: dec.repeatPenalty,
        }),
        ...(dec.seed !== undefined && { seed: dec.seed }),
        ...(dec.stop !== undefined && { stop: dec.stop }),
        num_predict: options?.maxTokens ?? this.config.maxTokens,
        // KV/prompt-cache persistence (#121): keep the processed prompt
        // across turns instead of recomputing the full prefix each request.
        ...(this.config.cachePrompt && { cache_prompt: true }),
      },
      tools: options?.tools?.map((t) => ({
        type: "function",
        function: {
          name: t.name,
          description: t.description,
          parameters: t.parameters,
        },
      })),
      // Structured output (#121): explicit request-level jsonFormat or the
      // provider-config structuredOutput opt-in. Never constrains tool-call
      // turns — the XML tool prompt needs free text.
      ...((options?.jsonFormat ||
        (this.config.structuredOutput && options?.taskHint !== "toolcall")) && {
        format: "json",
      }),
    };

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
        },
      );

      if (!response.ok) {
        let errorDetail = `${response.status} ${response.statusText}`;
        try {
          const body = await response.text();
          const parsed = JSON.parse(body) as { error?: string };
          if (parsed.error) errorDetail = parsed.error;
        } catch {
          /* keep status text */
        }
        yield { type: "error", error: `Ollama request failed: ${errorDetail}` };
        yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
        return;
      }
      if (!response.body) {
        yield { type: "error", error: "Ollama: empty response body" };
        yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
        return;
      }

      yield* this.parseChatStream(response.body, options?.abortSignal);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      yield { type: "error", error: message };
      yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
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

    const url = `${this.config.baseUrl}/api/generate`;
    const dec = mergeEffectiveDecode({
      explicit: options,
      configOptions: this.config.options,
      taskHint: options?.taskHint,
      base: { temperature: this.config.temperature },
    });
    const body = {
      model: this.config.model,
      prompt,
      stream: true,
      options: {
        ...(dec.temperature !== undefined && { temperature: dec.temperature }),
        ...(dec.topP !== undefined && { top_p: dec.topP }),
        ...(dec.topK !== undefined && { top_k: dec.topK }),
        ...(dec.minP !== undefined && { min_p: dec.minP }),
        ...(dec.seed !== undefined && { seed: dec.seed }),
        ...(dec.stop !== undefined && { stop: dec.stop }),
        num_predict: options?.maxTokens ?? this.config.maxTokens,
      },
    };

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
        },
      );

      if (!response.ok) {
        let errorDetail = `${response.status} ${response.statusText}`;
        try {
          const body = await response.text();
          const parsed = JSON.parse(body) as { error?: string };
          if (parsed.error) errorDetail = parsed.error;
        } catch {
          /* keep status text */
        }
        yield { type: "error", error: `Ollama request failed: ${errorDetail}` };
        yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
        return;
      }
      if (!response.body) {
        yield { type: "error", error: "Ollama: empty response body" };
        yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
        return;
      }

      yield* this.parseGenerateStream(response.body, options?.abortSignal);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      yield { type: "error", error: message };
      yield { type: "done", usage: { inputTokens: 0, outputTokens: 0 } };
    }
  }

  /**
   * Query Ollama's /api/tags endpoint for all locally available models.
   */
  async listModels(
    signal?: AbortSignal,
  ): Promise<Array<{ id: string; name: string }>> {
    try {
      const res = await resilientFetch(
        `${this.config.baseUrl}/api/tags`,
        undefined,
        {
          signal,
          timeoutMs: this.config.requestTimeoutMs ?? 30_000,
          maxRetries: 0,
        },
      );
      if (!res.ok) return [];
      const data = (await res.json()) as {
        models?: Array<{ name: string }>;
      };
      return (data.models ?? []).map((m) => ({ id: m.name, name: m.name }));
    } catch {
      return [];
    }
  }

  withModel(modelId: string): OllamaProvider {
    return new OllamaProvider({ ...this.config, model: modelId });
  }

  dispose(): void {
    // No resources to release; fetch is stateless.
  }

  private async *parseChatStream(
    body: ReadableStream<Uint8Array>,
    abortSignal?: AbortSignal,
  ): AsyncIterable<StreamDelta> {
    const reader = body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    let inputTokens = 0;
    let outputTokens = 0;

    try {
      while (true) {
        if (abortSignal?.aborted) {
          yield { type: "error", error: "Request aborted" };
          break;
        }

        const { done, value } = await reader.read();
        if (done) break;

        buffer += decoder.decode(value, { stream: true });
        const lines = buffer.split("\n");
        buffer = lines.pop() ?? "";

        for (const line of lines) {
          const trimmed = line.trim();
          if (!trimmed) continue;

          try {
            const json = JSON.parse(trimmed) as {
              message?: {
                content?: string;
                tool_calls?: Array<{
                  function?: {
                    name: string;
                    arguments: Record<string, unknown>;
                  };
                }>;
              };
              prompt_eval_count?: number;
              eval_count?: number;
              done?: boolean;
            };

            if (json.message?.content) {
              // Separate Qwen3 / DeepSeek thinking blocks from visible prose
              // and emit them as dedicated reasoning deltas.
              const { text: cleaned, reasoning } = this.splitThinkingTokens(
                json.message.content,
              );
              if (reasoning) yield { type: "reasoning", text: reasoning };
              if (cleaned) yield { type: "text", text: cleaned };
            }

            if (json.message?.tool_calls) {
              for (const call of json.message.tool_calls) {
                if (call.function) {
                  const toolCall: ToolCall = {
                    id: `call_${Date.now().toString(36)}_${(this.toolCallCounter++).toString(36)}`,
                    name: call.function.name,
                    arguments: normalizeArguments(call.function.arguments),
                  };
                  yield { type: "tool_call_start", toolCall };
                  yield { type: "tool_call_end", toolCallId: toolCall.id };
                }
              }
            }

            if (json.prompt_eval_count) inputTokens = json.prompt_eval_count;
            if (json.eval_count) outputTokens = json.eval_count;

            if (json.done) {
              yield { type: "done", usage: { inputTokens, outputTokens } };
              return;
            }
          } catch {
            // Skip malformed JSON lines.
          }
        }
      }
    } finally {
      await reader.cancel().catch(() => {});
      reader.releaseLock();
    }

    yield { type: "done", usage: { inputTokens, outputTokens } };
  }

  private async *parseGenerateStream(
    body: ReadableStream<Uint8Array>,
    abortSignal?: AbortSignal,
  ): AsyncIterable<StreamDelta> {
    const reader = body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    let inputTokens = 0;
    let outputTokens = 0;

    try {
      while (true) {
        if (abortSignal?.aborted) {
          yield { type: "error", error: "Request aborted" };
          break;
        }

        const { done, value } = await reader.read();
        if (done) break;

        buffer += decoder.decode(value, { stream: true });
        const lines = buffer.split("\n");
        buffer = lines.pop() ?? "";

        for (const line of lines) {
          const trimmed = line.trim();
          if (!trimmed) continue;

          try {
            const json = JSON.parse(trimmed) as {
              response?: string;
              prompt_eval_count?: number;
              eval_count?: number;
              done?: boolean;
            };

            if (json.response) {
              yield { type: "text", text: json.response };
            }

            if (json.prompt_eval_count) inputTokens = json.prompt_eval_count;
            if (json.eval_count) outputTokens = json.eval_count;

            if (json.done) {
              yield { type: "done", usage: { inputTokens, outputTokens } };
              return;
            }
          } catch {
            // Skip malformed JSON lines.
          }
        }
      }
    } finally {
      await reader.cancel().catch(() => {});
      reader.releaseLock();
    }

    yield { type: "done", usage: { inputTokens, outputTokens } };
  }

  private convertMessages(messages: LLMMessage[]): OllamaWireMessage[] {
    // Trim for context window first (Ollama returns 500 on overflow).
    const trimmed = this.trimForContext(messages);

    // Ollama expects tool responses to carry the tool NAME, while our history
    // identifies them by call id. Resolve ids from prior assistant turns.
    const toolNames = new Map<string, string>();
    for (const msg of trimmed) {
      if (msg.role !== "assistant") continue;
      for (const call of msg.toolCalls ?? []) {
        toolNames.set(call.id, call.name);
      }
      if (Array.isArray(msg.content)) {
        for (const block of msg.content) {
          if (block.type === "tool_use") toolNames.set(block.id, block.name);
        }
      }
    }

    const result: OllamaWireMessage[] = [];
    for (const msg of trimmed) {
      const content = this.flattenContent(msg.content);
      let role = msg.role;
      if (role !== "system" && role !== "user" && role !== "assistant") {
        role = "tool";
      }
      const wire: OllamaWireMessage = { role, content };

      if (role === "assistant") {
        const calls = [...(msg.toolCalls ?? [])];
        if (Array.isArray(msg.content)) {
          for (const block of msg.content) {
            if (block.type === "tool_use") {
              calls.push({
                id: block.id,
                name: block.name,
                arguments: normalizeArguments(block.input),
              });
            }
          }
        }
        if (calls.length > 0) {
          wire.tool_calls = calls.map((call) => ({
            id: call.id,
            type: "function",
            function: {
              name: call.name,
              arguments: normalizeArguments(call.arguments),
            },
          }));
        }
      }
      if (role === "tool") {
        wire.tool_name =
          (msg.toolCallId && toolNames.get(msg.toolCallId)) || "tool";
      }

      // An assistant tool-call turn has empty prose but must still be sent.
      if (!content.trim() && !wire.tool_calls && role !== "tool") continue;
      result.push(wire);
    }
    return result;
  }

  private trimForContext(messages: LLMMessage[]): LLMMessage[] {
    const estimate = (m: LLMMessage): number => {
      const content =
        typeof m.content === "string" ? m.content : JSON.stringify(m.content);
      const toolCalls = m.toolCalls ? JSON.stringify(m.toolCalls) : "";
      return Math.ceil((content.length + toolCalls.length) / 4) + 10;
    };
    const ctxWindow = this.modelInfo().contextWindow || 8192;
    const budget = Math.floor(ctxWindow * 0.75);

    let totalTokens = 0;
    const kept: LLMMessage[] = [];
    let startIdx = 0;
    if (messages[0]?.role === "system") {
      kept.push(messages[0]);
      totalTokens += estimate(messages[0]);
      startIdx = 1;
    }
    const recent: LLMMessage[] = [];
    for (let i = messages.length - 1; i >= startIdx; i--) {
      const tokens = estimate(messages[i]);
      if (totalTokens + tokens > budget) break;
      totalTokens += tokens;
      recent.unshift(messages[i]);
    }
    // Always keep the last non-system message even when it exceeds the budget.
    // Without this, a large file attachment causes the user's message to be
    // silently dropped and the LLM only sees the system prompt.
    if (recent.length === 0 && messages.length > startIdx) {
      recent.push(messages[messages.length - 1]);
    }
    return [...kept, ...recent];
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
