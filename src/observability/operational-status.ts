/**
 * Unified operational status contract shared across VS Code Webview, Ink TUI,
 * and CLI diagnostics. Every field surfaces live runtime truth rather than
 * inferred defaults — especially execution isolation.
 */
import {
  createExecutionBackend,
  executionBackendOptionsFromEnv,
  type ExecutionIsolation,
} from "../safety/execution-backend";

export type ProviderOperationalState =
  | "connected"
  | "loading"
  | "unavailable"
  | "auth_error";

export type IndexOperationalState =
  | "ready"
  | "indexing"
  | "unavailable"
  | "persistence_failed";

export type CompactionOperationalState = "idle" | "compacting" | "compacted";

export type TaskOperationalState =
  | "idle"
  | "running"
  | "cancelling"
  | "cancelled";

export type PermissionOperationalProfile =
  | "read-only"
  | "supervised"
  | "autonomous"
  | "default";

export interface OperationalStatusSnapshot {
  provider: {
    state: ProviderOperationalState;
    name?: string;
    detail?: string;
  };
  model: {
    id: string;
    provider: string;
    configuredId?: string;
    isFailover?: boolean;
  };
  routing: {
    mode: "manual" | "auto";
    reason?: string;
  };
  context: {
    usedTokens: number;
    limitTokens: number;
    remainingTokens: number;
    compactionState: CompactionOperationalState;
    compactions: number;
  };
  index: {
    state: IndexOperationalState;
    detail?: string;
    filesIndexed?: number;
  };
  execution: {
    isolated: boolean;
    level: "os" | "none";
    mechanism?: string;
    reason?: string;
    label: string;
  };
  permissions: {
    profile: PermissionOperationalProfile;
    yoloMode?: boolean;
  };
  budget: {
    consumedTokens: number;
    remainingTokens: number | null;
    consumedUsd: number;
    remainingUsd: number | null;
    knownCost: boolean;
    limitLabel?: string;
  };
  task: {
    state: TaskOperationalState;
    iteration: number;
    maxIterations: number;
    currentTool?: string;
    startedAt?: number;
    elapsedMs?: number;
  };
}

export function executionStatusFromIsolation(
  isolation: ExecutionIsolation,
): OperationalStatusSnapshot["execution"] {
  const isolated = isolation.level === "os" && isolation.verified;
  return {
    isolated,
    level: isolation.level === "os" ? "os" : "none",
    ...(isolation.mechanism ? { mechanism: isolation.mechanism } : {}),
    ...(isolation.reason ? { reason: isolation.reason } : {}),
    label: isolated
      ? `OS-isolated (${isolation.mechanism ?? "sandbox"})`
      : `Non-isolated (${isolation.reason ?? isolation.mechanism ?? "local"})`,
  };
}

export function probeExecutionStatus(
  env: Record<string, string | undefined> = process.env,
): OperationalStatusSnapshot["execution"] {
  try {
    const backend = createExecutionBackend(executionBackendOptionsFromEnv(env));
    return executionStatusFromIsolation(backend.isolation);
  } catch (err) {
    const reason = err instanceof Error ? err.message : String(err);
    return {
      isolated: false,
      level: "none",
      reason,
      label: `Non-isolated (${reason})`,
    };
  }
}

export function classifyProviderFailureState(
  errorMessage?: string,
): "auth_error" | "unavailable" {
  if (!errorMessage) return "unavailable";
  if (
    /unauthorized|forbidden|401|403|api.?key|authentication|invalid.?key|credential/i.test(
      errorMessage,
    )
  ) {
    return "auth_error";
  }
  return "unavailable";
}

export function createDefaultOperationalStatus(
  overrides: Partial<OperationalStatusSnapshot> = {},
): OperationalStatusSnapshot {
  const execution = overrides.execution ?? probeExecutionStatus();
  return {
    provider: overrides.provider ?? { state: "loading" },
    model: overrides.model ?? { id: "none", provider: "unconfigured" },
    routing: overrides.routing ?? { mode: "auto", reason: "default" },
    context: overrides.context ?? {
      usedTokens: 0,
      limitTokens: 0,
      remainingTokens: 0,
      compactionState: "idle",
      compactions: 0,
    },
    index: overrides.index ?? { state: "unavailable" },
    execution,
    permissions: overrides.permissions ?? { profile: "supervised" },
    budget: overrides.budget ?? {
      consumedTokens: 0,
      remainingTokens: null,
      consumedUsd: 0,
      remainingUsd: null,
      knownCost: false,
    },
    task: overrides.task ?? {
      state: "idle",
      iteration: 0,
      maxIterations: 50,
    },
  };
}

export function formatBudgetSummary(
  budget: OperationalStatusSnapshot["budget"],
): string {
  const tokensPart =
    budget.remainingTokens !== null
      ? `${budget.consumedTokens.toLocaleString()} used / ${budget.remainingTokens.toLocaleString()} left`
      : `${budget.consumedTokens.toLocaleString()} tok`;
  const usdConsumed = `$${budget.consumedUsd.toFixed(4)}`;
  const usdPart =
    budget.remainingUsd !== null
      ? `${usdConsumed} / $${budget.remainingUsd.toFixed(4)} left`
      : usdConsumed;
  return `${tokensPart} (${usdPart})`;
}
