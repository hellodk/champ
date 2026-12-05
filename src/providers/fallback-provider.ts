/**
 * FallbackProvider: wraps multiple LLMProviders and tries them in order.
 * If the primary provider fails (throws or emits an error delta) before any
 * answer content has been committed, it automatically retries with the next
 * provider in the chain. After the first real text / reasoning / tool-call
 * delta, the active provider owns the response: no later provider output is
 * concatenated onto a partial answer.
 */
import { classifyFailure } from "../config/runtime-status";
import type {
  LLMProvider,
  LLMMessage,
  ChatOptions,
  StreamDelta,
  LLMProviderConfig,
  ModelInfo,
  CompleteOptions,
} from "./types";

function isNonRetryableFallbackError(error: unknown): boolean {
  const kind = classifyFailure(error);
  return (
    kind === "auth" || kind === "model_not_found" || kind === "memory_admission"
  );
}

/** A delta that makes the response visible to the caller and therefore final. */
function isCommittedDelta(delta: StreamDelta): boolean {
  switch (delta.type) {
    case "text":
    case "reasoning":
      return delta.text.length > 0;
    case "tool_call_start":
    case "tool_call_delta":
    case "tool_call_end":
      return true;
    default:
      return false;
  }
}

function toError(err: unknown): Error {
  return err instanceof Error ? err : new Error(String(err));
}

export class FallbackProvider implements LLMProvider {
  constructor(
    private readonly providers: LLMProvider[],
    private readonly maxRetries: number = 1,
  ) {
    if (providers.length === 0)
      throw new Error("FallbackProvider requires at least one provider");
  }

  get name(): string {
    return `fallback(${this.providers.map((p) => p.name).join(",")})`;
  }

  get config(): LLMProviderConfig {
    return this.providers[0]!.config;
  }

  async *chat(
    messages: LLMMessage[],
    options?: ChatOptions,
  ): AsyncIterable<StreamDelta> {
    yield* this.run((provider) => provider.chat(messages, options), {
      abortSignal: options?.abortSignal,
      requireTools: Boolean(options?.tools && options.tools.length > 0),
    });
  }

  async *complete(
    prompt: string,
    options?: CompleteOptions,
  ): AsyncIterable<StreamDelta> {
    yield* this.run((provider) => provider.complete(prompt, options), {
      abortSignal: options?.abortSignal,
      requireTools: false,
    });
  }

  /**
   * Probe each candidate until it produces real content. Only trivial deltas
   * are buffered, so switching providers before commit can never duplicate or
   * concatenate partial answers.
   */
  private async *run(
    invoke: (provider: LLMProvider) => AsyncIterable<StreamDelta>,
    opts: { abortSignal?: AbortSignal; requireTools?: boolean } = {},
  ): AsyncIterable<StreamDelta> {
    let lastError: Error | undefined;
    let lastTrivialDeltas: StreamDelta[] = [];
    const primarySupportsTools = this.providers[0]?.supportsToolUse() ?? false;
    for (let idx = 0; idx < this.providers.length; idx++) {
      const provider = this.providers[idx]!;
      if (opts.abortSignal?.aborted) {
        throw lastError ?? new Error("Request aborted");
      }
      // Never silently downgrade a tool-capable primary to a fallback without tool support.
      if (
        idx > 0 &&
        opts.requireTools &&
        primarySupportsTools &&
        !provider.supportsToolUse()
      ) {
        continue;
      }
      for (let attempt = 0; attempt < Math.max(1, this.maxRetries); attempt++) {
        if (opts.abortSignal?.aborted) {
          throw lastError ?? new Error("Request aborted");
        }
        let iterator: AsyncIterator<StreamDelta> | undefined;
        const buffered: StreamDelta[] = [];
        let probeError: Error | undefined;
        let committed = false;

        try {
          iterator = invoke(provider)[Symbol.asyncIterator]();
          while (true) {
            const { value, done } = await iterator.next();
            if (done) break;
            buffered.push(value);
            if (isCommittedDelta(value)) {
              committed = true;
              break;
            }
          }
        } catch (err) {
          probeError = toError(err);
        }

        if (!committed) {
          const errorDelta = buffered.find(
            (d): d is Extract<StreamDelta, { type: "error" }> =>
              d.type === "error",
          );
          try {
            await iterator?.return?.();
          } catch {
            /* best-effort cleanup */
          }
          if (errorDelta) {
            const message = errorDelta.error ?? "provider error";
            if (isNonRetryableFallbackError(message)) {
              for (const delta of buffered) yield delta;
              return;
            }
            lastError = new Error(message);
            break; // error delta → move to the next provider, no retry
          }
          if (probeError) {
            if (
              opts.abortSignal?.aborted ||
              isNonRetryableFallbackError(probeError)
            ) {
              throw probeError;
            }
            lastError = probeError;
            continue; // thrown error → retry this provider, then move on
          }
          // Stream ended before any answer content. Keep the trivial deltas
          // as a last resort but give the next provider a chance to answer.
          lastTrivialDeltas = buffered;
          continue;
        }

        // First real delta seen: commit to this provider and stream it
        // through. A later failure belongs to this response, not a new one.
        try {
          for (const delta of buffered) yield delta;
          while (iterator) {
            const next = await iterator.next();
            if (next.done) break;
            yield next.value;
          }
          return;
        } catch (err) {
          throw toError(err);
        }
      }
    }
    if (lastTrivialDeltas.length > 0) {
      for (const delta of lastTrivialDeltas) yield delta;
      return;
    }
    throw lastError ?? new Error("All providers in fallback chain failed");
  }

  supportsToolUse(): boolean {
    return this.providers[0]?.supportsToolUse() ?? false;
  }

  supportsStreaming(): boolean {
    return this.providers.every((p) => p.supportsStreaming());
  }

  countTokens(text: string): number {
    return this.providers[0]?.countTokens(text) ?? Math.ceil(text.length / 4);
  }

  modelInfo(): ModelInfo {
    return (
      this.providers[0]!.modelInfo() ?? {
        id: "unknown",
        name: "unknown",
        provider: "fallback",
        contextWindow: 4096,
        maxOutputTokens: 4096,
        supportsToolUse: false,
        supportsImages: false,
        supportsStreaming: false,
      }
    );
  }

  dispose(): void {
    for (const p of this.providers) p.dispose?.();
  }

  withModel(modelId: string): FallbackProvider {
    return new FallbackProvider(
      this.providers.map((p) => p.withModel(modelId)),
      this.maxRetries,
    );
  }
}
