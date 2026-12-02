/**
 * Budgets and versioned pricing.
 *
 * All costs are computed from actual provider usage (never from token
 * estimates) and a versioned rate table. Providers without a published rate
 * are NOT free: their quote is unknown and budgets fail closed.
 */
export const PRICING_TABLE_VERSION = "2026-11-01";

export interface PriceQuote {
  usd: number | null;
  known: boolean;
  pricingVersion: string;
  source: "local" | "table" | "unknown";
}

type Rates = {
  input: number;
  output: number;
  cacheRead?: number;
  cacheWrite?: number;
};

const TABLE: Record<string, Array<{ pattern: RegExp; rates: Rates }>> = {
  anthropic: [
    { pattern: /haiku/i, rates: { input: 0.25, output: 1.25 } },
    { pattern: /opus/i, rates: { input: 15, output: 75 } },
    { pattern: /sonnet|claude/i, rates: { input: 3, output: 15 } },
  ],
  openai: [
    { pattern: /4o-mini|gpt-4\.1-mini/i, rates: { input: 0.15, output: 0.6 } },
    { pattern: /o[134]/i, rates: { input: 15, output: 60 } },
    { pattern: /gpt-[34]|chatgpt/i, rates: { input: 5, output: 15 } },
  ],
  gemini: [
    { pattern: /flash/i, rates: { input: 0.075, output: 0.3 } },
    { pattern: /pro|ultra|gemini/i, rates: { input: 1.25, output: 5 } },
  ],
};

const UNAMBIGUOUSLY_LOCAL_PROVIDERS = new Set([
  "ollama",
  "llamacpp",
  "llama.cpp",
]);

const LOCAL_PROVIDERS = new Set([
  "ollama",
  "llamacpp",
  "llama.cpp",
  "vllm",
  "openai-compatible",
  "custom",
  "local",
]);

export interface UsageRecord {
  provider: string;
  model: string;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  /** Endpoint URL used to distinguish local servers from paid compatible APIs. */
  baseUrl?: string;
}

function isLocalEndpoint(baseUrl: string | undefined): boolean {
  if (!baseUrl) return false;
  try {
    const url = new URL(baseUrl);
    const host = url.hostname.toLowerCase().replace(/^\[|\]$/g, "");
    if (host === "localhost" || host === "::1" || host.endsWith(".local")) {
      return true;
    }
    if (/^127\./.test(host)) return true;
    const octets = host.split(".").map(Number);
    if (
      octets.length === 4 &&
      octets.every((n) => Number.isInteger(n) && n >= 0 && n <= 255) &&
      (octets[0] === 10 ||
        (octets[0] === 172 && octets[1] >= 16 && octets[1] <= 31) ||
        (octets[0] === 192 && octets[1] === 168))
    ) {
      return true;
    }
    return false;
  } catch {
    return false;
  }
}

export function quoteCost(
  provider: string,
  model: string,
  inputTokens: number,
  outputTokens: number,
  cacheReadTokens = 0,
  cacheWriteTokens = 0,
  baseUrl?: string,
): PriceQuote {
  const key = provider.toLowerCase();
  if (key === "claude")
    return quoteFromTable(
      "anthropic",
      model,
      inputTokens,
      outputTokens,
      cacheReadTokens,
      cacheWriteTokens,
    );
  const table = TABLE[key];
  if (table)
    return quoteFromTable(
      key,
      model,
      inputTokens,
      outputTokens,
      cacheReadTokens,
      cacheWriteTokens,
    );
  if (LOCAL_PROVIDERS.has(key)) {
    const unambiguous =
      UNAMBIGUOUSLY_LOCAL_PROVIDERS.has(key) || isLocalEndpoint(baseUrl);
    if (unambiguous) {
      return {
        usd: 0,
        known: true,
        pricingVersion: PRICING_TABLE_VERSION,
        source: "local",
      };
    }
    // An arbitrary remote URL behind a "compatible" provider is not free.
    return {
      usd: null,
      known: false,
      pricingVersion: PRICING_TABLE_VERSION,
      source: "unknown",
    };
  }
  return {
    usd: null,
    known: false,
    pricingVersion: PRICING_TABLE_VERSION,
    source: "unknown",
  };
}

function quoteFromTable(
  provider: string,
  model: string,
  input: number,
  output: number,
  cacheRead: number,
  cacheWrite: number,
): PriceQuote {
  const entry = TABLE[provider]?.find((candidate) =>
    candidate.pattern.test(model),
  );
  const rates = entry?.rates;
  if (!rates) {
    return {
      usd: null,
      known: false,
      pricingVersion: PRICING_TABLE_VERSION,
      source: "unknown",
    };
  }
  const usd =
    (input / 1_000_000) * rates.input +
    (output / 1_000_000) * rates.output +
    (cacheRead / 1_000_000) * (rates.cacheRead ?? rates.input) +
    (cacheWrite / 1_000_000) * (rates.cacheWrite ?? rates.input);
  return {
    usd,
    known: true,
    pricingVersion: PRICING_TABLE_VERSION,
    source: "table",
  };
}

export interface BudgetLimits {
  maxTokensPerRun?: number;
  maxInputTokensPerRun?: number;
  maxOutputTokensPerRun?: number;
  maxUsdPerRun?: number;
  maxTokensPerDay?: number;
  maxUsdPerDay?: number;
  /** Caps applied to the scoped daily ledger (project/agent). */
  maxUsdPerProject?: number;
  maxUsdPerAgent?: number;
}

export interface BudgetDecision {
  allowed: boolean;
  reason?: string;
}

export interface Totals {
  inputTokens: number;
  outputTokens: number;
  usd: number;
}

function emptyTotals(): Totals {
  return { inputTokens: 0, outputTokens: 0, usd: 0 };
}

export interface BudgetSnapshot {
  run: Totals;
  day: Totals;
  dayKey: string;
  pricingVersion: string;
}

export interface BudgetRemaining {
  consumedTokens: number;
  remainingTokens: number | null;
  consumedUsd: number;
  remainingUsd: number | null;
  limitLabel?: string;
}

export interface BudgetEnforcerOptions {
  now?: () => number;
  /** Shared durable daily ledger. Without one, daily spend is process-local. */
  ledger?: import("./budget-ledger").BudgetLedger;
  project?: string;
  agent?: string;
}

export class BudgetEnforcer {
  private run = emptyTotals();
  private day = emptyTotals();
  private dayKey: string;
  private readonly ledger?: import("./budget-ledger").BudgetLedger;
  private readonly scopeKey: string;

  constructor(
    private readonly limits: BudgetLimits,
    private readonly opts: BudgetEnforcerOptions = {},
  ) {
    this.dayKey = this.todayKey();
    this.ledger = opts.ledger;
    const scope = [
      opts.project ? `project=${opts.project}` : "",
      opts.agent ? `agent=${opts.agent}` : "",
    ]
      .filter(Boolean)
      .join(";");
    this.scopeKey = scope || "default";
    this.syncLedger();
  }

  private todayKey(): string {
    const now = this.opts.now?.() ?? Date.now();
    return new Date(now).toISOString().slice(0, 10);
  }

  private ledgerKey(): string {
    return `${this.dayKey}|${this.scopeKey}`;
  }

  /** Refresh daily totals written by other CLI invocations / extensions. */
  private syncLedger(): void {
    if (!this.ledger) return;
    this.day = this.ledger.read(this.ledgerKey()) ?? emptyTotals();
  }

  private rollDay(): void {
    const key = this.todayKey();
    if (key === this.dayKey) {
      this.syncLedger();
      return;
    }
    this.dayKey = key;
    this.day = emptyTotals();
    this.syncLedger();
  }

  private price(usage: UsageRecord): PriceQuote {
    return quoteCost(
      usage.provider,
      usage.model,
      usage.inputTokens,
      usage.outputTokens,
      usage.cacheReadTokens,
      usage.cacheWriteTokens,
      usage.baseUrl,
    );
  }

  /**
   * Whether the next call may start, based only on usage already recorded.
   * No future output is predicted: a model's maxTokens is a ceiling, not an
   * expectation, so treating it as spend would block legitimate work.
   */
  checkCurrent(): BudgetDecision {
    this.rollDay();
    const runTokens = this.run.inputTokens + this.run.outputTokens;
    const dayTokens = this.day.inputTokens + this.day.outputTokens;
    if (
      this.limits.maxInputTokensPerRun !== undefined &&
      this.run.inputTokens > this.limits.maxInputTokensPerRun
    ) {
      return { allowed: false, reason: "per-run input token budget exhausted" };
    }
    if (
      this.limits.maxOutputTokensPerRun !== undefined &&
      this.run.outputTokens > this.limits.maxOutputTokensPerRun
    ) {
      return {
        allowed: false,
        reason: "per-run output token budget exhausted",
      };
    }
    if (
      this.limits.maxTokensPerRun !== undefined &&
      runTokens >= this.limits.maxTokensPerRun
    ) {
      return { allowed: false, reason: "per-run token budget exhausted" };
    }
    if (
      this.limits.maxTokensPerDay !== undefined &&
      dayTokens >= this.limits.maxTokensPerDay
    ) {
      return { allowed: false, reason: "daily token budget exhausted" };
    }
    if (
      this.limits.maxUsdPerRun !== undefined &&
      this.run.usd >= this.limits.maxUsdPerRun
    ) {
      return { allowed: false, reason: "per-run USD budget exhausted" };
    }
    if (
      this.limits.maxUsdPerDay !== undefined &&
      this.day.usd >= this.limits.maxUsdPerDay
    ) {
      return { allowed: false, reason: "daily USD budget exhausted" };
    }
    if (
      this.limits.maxUsdPerProject !== undefined &&
      this.day.usd >= this.limits.maxUsdPerProject
    ) {
      return { allowed: false, reason: "project USD budget exhausted" };
    }
    if (
      this.limits.maxUsdPerAgent !== undefined &&
      this.day.usd >= this.limits.maxUsdPerAgent
    ) {
      return { allowed: false, reason: "agent USD budget exhausted" };
    }
    return { allowed: true };
  }

  check(usage: UsageRecord): BudgetDecision {
    this.rollDay();
    const quote = this.price(usage);
    if (!quote.known || quote.usd === null) {
      return {
        allowed: false,
        reason: `no pricing entry for ${usage.provider}/${usage.model} (${PRICING_TABLE_VERSION})`,
      };
    }
    const runTokens =
      this.run.inputTokens +
      this.run.outputTokens +
      usage.inputTokens +
      usage.outputTokens;
    const dayTokens =
      this.day.inputTokens +
      this.day.outputTokens +
      usage.inputTokens +
      usage.outputTokens;
    const runUsd = this.run.usd + quote.usd;
    const dayUsd = this.day.usd + quote.usd;

    if (
      this.limits.maxInputTokensPerRun !== undefined &&
      this.run.inputTokens + usage.inputTokens >
        this.limits.maxInputTokensPerRun
    ) {
      return { allowed: false, reason: "per-run input token budget exceeded" };
    }
    if (
      this.limits.maxOutputTokensPerRun !== undefined &&
      this.run.outputTokens + usage.outputTokens >
        this.limits.maxOutputTokensPerRun
    ) {
      return { allowed: false, reason: "per-run output token budget exceeded" };
    }
    if (
      this.limits.maxTokensPerRun !== undefined &&
      runTokens > this.limits.maxTokensPerRun
    ) {
      return { allowed: false, reason: "per-run token budget exceeded" };
    }
    if (
      this.limits.maxTokensPerDay !== undefined &&
      dayTokens > this.limits.maxTokensPerDay
    ) {
      return { allowed: false, reason: "daily token budget exceeded" };
    }
    if (
      this.limits.maxUsdPerRun !== undefined &&
      runUsd > this.limits.maxUsdPerRun
    ) {
      return { allowed: false, reason: "per-run USD budget exceeded" };
    }
    if (
      this.limits.maxUsdPerDay !== undefined &&
      dayUsd > this.limits.maxUsdPerDay
    ) {
      return { allowed: false, reason: "daily USD budget exceeded" };
    }
    if (
      this.limits.maxUsdPerProject !== undefined &&
      dayUsd > this.limits.maxUsdPerProject
    ) {
      return { allowed: false, reason: "project USD budget exceeded" };
    }
    if (
      this.limits.maxUsdPerAgent !== undefined &&
      dayUsd > this.limits.maxUsdPerAgent
    ) {
      return { allowed: false, reason: "agent USD budget exceeded" };
    }
    return { allowed: true };
  }

  /** Record usage actually reported by the provider after a completed call. */
  record(usage: UsageRecord): void {
    this.rollDay();
    const quote = this.price(usage);
    const usdBudgetActive =
      this.limits.maxUsdPerRun !== undefined ||
      this.limits.maxUsdPerDay !== undefined ||
      this.limits.maxUsdPerProject !== undefined ||
      this.limits.maxUsdPerAgent !== undefined;
    if (usdBudgetActive && (!quote.known || quote.usd === null)) {
      throw new Error(
        `no pricing entry for ${usage.provider}/${usage.model} (${PRICING_TABLE_VERSION}); ` +
          "cannot record spend against a USD budget",
      );
    }
    const usd = quote.usd ?? 0;
    this.run.inputTokens += usage.inputTokens;
    this.run.outputTokens += usage.outputTokens;
    this.run.usd += usd;
    if (this.ledger) {
      this.day = this.ledger.update(this.ledgerKey(), (current) => ({
        inputTokens: current.inputTokens + usage.inputTokens,
        outputTokens: current.outputTokens + usage.outputTokens,
        usd: current.usd + usd,
      }));
    } else {
      this.day.inputTokens += usage.inputTokens;
      this.day.outputTokens += usage.outputTokens;
      this.day.usd += usd;
    }
  }

  snapshot(): BudgetSnapshot {
    this.rollDay();
    return {
      run: { ...this.run },
      day: { ...this.day },
      dayKey: this.dayKey,
      pricingVersion: PRICING_TABLE_VERSION,
    };
  }

  /** Report consumed and remaining token/USD headroom across active caps. */
  remaining(): BudgetRemaining {
    this.rollDay();
    const runTokens = this.run.inputTokens + this.run.outputTokens;
    const dayTokens = this.day.inputTokens + this.day.outputTokens;

    const tokenCandidates: Array<{ remaining: number; label: string }> = [];
    if (this.limits.maxTokensPerRun !== undefined) {
      tokenCandidates.push({
        remaining: Math.max(0, this.limits.maxTokensPerRun - runTokens),
        label: `run<=${this.limits.maxTokensPerRun.toLocaleString()} tok`,
      });
    }
    if (this.limits.maxTokensPerDay !== undefined) {
      tokenCandidates.push({
        remaining: Math.max(0, this.limits.maxTokensPerDay - dayTokens),
        label: `day<=${this.limits.maxTokensPerDay.toLocaleString()} tok`,
      });
    }
    if (this.limits.maxInputTokensPerRun !== undefined) {
      tokenCandidates.push({
        remaining: Math.max(
          0,
          this.limits.maxInputTokensPerRun - this.run.inputTokens,
        ),
        label: `in<=${this.limits.maxInputTokensPerRun.toLocaleString()}`,
      });
    }
    if (this.limits.maxOutputTokensPerRun !== undefined) {
      tokenCandidates.push({
        remaining: Math.max(
          0,
          this.limits.maxOutputTokensPerRun - this.run.outputTokens,
        ),
        label: `out<=${this.limits.maxOutputTokensPerRun.toLocaleString()}`,
      });
    }

    const usdCandidates: Array<{ remaining: number; label: string }> = [];
    if (this.limits.maxUsdPerRun !== undefined) {
      usdCandidates.push({
        remaining: Math.max(0, this.limits.maxUsdPerRun - this.run.usd),
        label: `run<=$${this.limits.maxUsdPerRun.toFixed(2)}`,
      });
    }
    if (this.limits.maxUsdPerDay !== undefined) {
      usdCandidates.push({
        remaining: Math.max(0, this.limits.maxUsdPerDay - this.day.usd),
        label: `day<=$${this.limits.maxUsdPerDay.toFixed(2)}`,
      });
    }
    if (this.limits.maxUsdPerProject !== undefined) {
      usdCandidates.push({
        remaining: Math.max(0, this.limits.maxUsdPerProject - this.day.usd),
        label: `project<=$${this.limits.maxUsdPerProject.toFixed(2)}`,
      });
    }
    if (this.limits.maxUsdPerAgent !== undefined) {
      usdCandidates.push({
        remaining: Math.max(0, this.limits.maxUsdPerAgent - this.day.usd),
        label: `agent<=$${this.limits.maxUsdPerAgent.toFixed(2)}`,
      });
    }

    const minTokens =
      tokenCandidates.length > 0
        ? Math.min(...tokenCandidates.map((c) => c.remaining))
        : null;
    const minUsd =
      usdCandidates.length > 0
        ? Math.min(...usdCandidates.map((c) => c.remaining))
        : null;
    const labels = [...tokenCandidates, ...usdCandidates].map((c) => c.label);

    return {
      consumedTokens: runTokens,
      remainingTokens: minTokens,
      consumedUsd: this.run.usd,
      remainingUsd: minUsd,
      ...(labels.length > 0 ? { limitLabel: labels.join(", ") } : {}),
    };
  }
}
