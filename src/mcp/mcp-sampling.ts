/**
 * Budget- and metrics-aware handler for MCP sampling/createMessage requests.
 */
import type { BudgetEnforcer } from "../config/budget";
import type { MetricsCollector } from "../observability/metrics-collector";
import type { AuditLog } from "../observability/audit-log";
import type { LLMMessage, LLMProvider } from "../providers/types";

export interface McpSamplingOptions {
  provider: LLMProvider;
  serverName: string;
  messages: Array<{ role: "user" | "assistant"; content: string }>;
  maxTokens: number;
  budget?: BudgetEnforcer;
  metrics?: MetricsCollector;
  auditLog?: AuditLog;
  onUsage?: (usage: { inputTokens: number; outputTokens: number }) => void;
}

const MAX_SAMPLING_TOKENS = 16_384;

export async function executeMcpSampling(
  opts: McpSamplingOptions,
): Promise<string> {
  const {
    provider,
    serverName,
    messages,
    maxTokens,
    budget,
    metrics,
    auditLog,
  } = opts;
  if (!provider || provider.name === "not-configured") {
    throw new Error("No provider configured");
  }

  if (budget) {
    const decision = budget.checkCurrent();
    if (!decision.allowed) {
      throw new Error(`MCP sampling blocked by budget: ${decision.reason}`);
    }
  }

  const boundedMaxTokens = Math.min(
    Math.max(1, Math.floor(maxTokens || 1000)),
    MAX_SAMPLING_TOKENS,
  );
  const llmMessages: LLMMessage[] = messages.map((m) => ({
    role: m.role,
    content: m.content,
  }));

  const start = Date.now();
  let result = "";
  let inputTokens = 0;
  let outputTokens = 0;
  let cacheReadTokens = 0;
  let cacheWriteTokens = 0;

  for await (const delta of provider.chat(llmMessages, {
    maxTokens: boundedMaxTokens,
  })) {
    if (delta.type === "text" && delta.text) {
      result += delta.text;
    } else if (delta.type === "error") {
      throw new Error(delta.error);
    } else if (delta.type === "done" && delta.usage) {
      inputTokens = delta.usage.inputTokens ?? 0;
      outputTokens = delta.usage.outputTokens ?? 0;
      cacheReadTokens =
        delta.usage.cacheReadTokens ?? delta.usage.cachedInputTokens ?? 0;
      cacheWriteTokens = delta.usage.cacheWriteTokens ?? 0;
    }
  }

  const modelId = provider.modelInfo().id ?? provider.config.model;
  budget?.record({
    provider: provider.name,
    model: modelId,
    inputTokens,
    outputTokens,
    cacheReadTokens,
    cacheWriteTokens,
  });

  metrics?.recordRequest({
    requestLatency: 0,
    totalLatency: Date.now() - start,
    inputTokens,
    outputTokens,
  });

  auditLog?.record(
    "llm_call",
    `mcp-sampling:${serverName} model:${modelId} in:${inputTokens} out:${outputTokens}`,
  );

  opts.onUsage?.({ inputTokens, outputTokens });
  return result;
}
