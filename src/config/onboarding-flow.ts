/**
 * Shared 4-step onboarding logic reused across CLI (`champ setup`) and Ink TUI.
 *
 * Step 1: Inference source (+ optional explicit localhost-only detection)
 * Step 2: Connect provider + separate verification checks (connectivity, auth,
 *         model discovery, inference, tool-calling — never "ready" on ping alone)
 * Step 3: Model selection (truthful capability facts; unknown stays "unknown")
 * Step 4: Security & execution (permission profile + optional indexing/MCP)
 */
import type { PermissionProfile } from "../policy/profiles";
import { readCappedJson } from "../utils/http-body-limits";
import { buildProbeUrl } from "../utils/probe-url";
import { resilientFetch } from "../providers/http-resilience";
import {
  discoverModels,
  MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES,
  parseOllamaTags,
  parseOpenAIModels,
  testEndpoint,
  testToolCalling,
  type DiscoveryDeps,
  type ToolCallingStatus,
} from "./model-discovery";
import { catalogEntry } from "./provider-catalog";
import type {
  DiscoveredModel,
  Endpoint,
  ProviderKind,
  TaskAssignment,
} from "./provider-model";

export type OnboardingSourceKind = "local" | "cloud" | "custom" | "existing";

export interface OnboardingSourceOption {
  kind: OnboardingSourceKind;
  label: string;
  description: string;
  providers: readonly ProviderKind[];
}

export const ONBOARDING_SOURCE_OPTIONS: readonly OnboardingSourceOption[] = [
  {
    kind: "local",
    label: "Local inference",
    description: "Ollama, MLX, llama.cpp, vLLM, LM Studio",
    providers: ["ollama", "llamacpp", "vllm", "openai-compatible"],
  },
  {
    kind: "cloud",
    label: "Cloud provider",
    description: "Anthropic, OpenAI, Gemini",
    providers: ["claude", "openai", "gemini"],
  },
  {
    kind: "custom",
    label: "Custom OpenAI-compatible endpoint",
    description: "Any server exposing /v1/chat/completions",
    providers: ["openai-compatible"],
  },
  {
    kind: "existing",
    label: "Use existing configuration",
    description: "Keep already-configured endpoints",
    providers: [],
  },
] as const;

export interface KnownLocalEndpoint {
  provider: ProviderKind;
  label: string;
  baseUrl: string;
}

/** Well-known localhost inference ports only — never arbitrary network scans. */
export const KNOWN_LOCAL_ENDPOINTS: readonly KnownLocalEndpoint[] = [
  { provider: "ollama", label: "Ollama", baseUrl: "http://localhost:11434" },
  { provider: "vllm", label: "vLLM", baseUrl: "http://localhost:8000/v1" },
  {
    provider: "llamacpp",
    label: "llama.cpp",
    baseUrl: "http://localhost:8080/v1",
  },
  {
    provider: "openai-compatible",
    label: "LM Studio / MLX",
    baseUrl: "http://localhost:1234/v1",
  },
] as const;

export interface DetectedLocalEndpoint {
  provider: ProviderKind;
  label: string;
  baseUrl: string;
  models: DiscoveredModel[];
}

/**
 * Probe only known localhost ports when explicitly invoked by the user.
 * Never scans arbitrary subnets or remote hosts.
 */
export async function detectKnownLocalEndpoints(
  deps: Pick<DiscoveryDeps, "fetch" | "now"> & { timeoutMs?: number },
): Promise<DetectedLocalEndpoint[]> {
  const timeoutMs = deps.timeoutMs ?? 800;
  const detected: DetectedLocalEndpoint[] = [];
  const seenAt = deps.now();

  await Promise.all(
    KNOWN_LOCAL_ENDPOINTS.map(async (candidate) => {
      const probeUrl = buildProbeUrl(candidate.baseUrl, candidate.provider);
      try {
        const res = await resilientFetch(
          probeUrl,
          { method: "GET" },
          { timeoutMs, maxRetries: 0 },
          deps.fetch,
        );
        if (!res.ok) return;
        const body = await readCappedJson(
          res,
          MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES,
        );
        const models =
          body === null
            ? []
            : candidate.provider === "ollama"
              ? parseOllamaTags(body, seenAt)
              : parseOpenAIModels(body, seenAt);
        detected.push({
          provider: candidate.provider,
          label: candidate.label,
          baseUrl: candidate.baseUrl,
          models,
        });
      } catch {
        // Local service not listening on this port; ignore cleanly.
      }
    }),
  );

  return detected.sort((left, right) => {
    const order = (p: ProviderKind) =>
      KNOWN_LOCAL_ENDPOINTS.findIndex((item) => item.provider === p);
    return order(left.provider) - order(right.provider);
  });
}

export interface OnboardingVerificationSnapshot {
  connectivity: "reachable" | "unreachable" | "not_run";
  authentication: "ok" | "not_required" | "failed" | "not_run";
  discovery: {
    status: "ok" | "manual" | "none" | "not_run";
    count: number;
  };
  inference: "passed" | "failed" | "not_run";
  toolCalling: ToolCallingStatus;
  readiness: "ready" | "partial" | "not_ready";
  detail?: string;
}

export interface VerifyProviderInput {
  provider: ProviderKind;
  baseUrl: string;
  apiKey?: string;
  model?: string;
  runToolProbe?: boolean;
}

export interface VerifyProviderOutput {
  verification: OnboardingVerificationSnapshot;
  models: DiscoveredModel[];
}

export function buildVerificationSnapshot(input: {
  connectivityOk: boolean;
  authOk: boolean;
  authMode: "none" | "optional" | "required";
  hasApiKey: boolean;
  discoveredCount: number;
  inferenceTested: boolean;
  inferenceOk: boolean;
  toolCalling: ToolCallingStatus;
  detail?: string;
}): OnboardingVerificationSnapshot {
  const connectivity = input.connectivityOk ? "reachable" : "unreachable";
  const authentication = !input.authOk
    ? "failed"
    : input.authMode === "none" ||
        (!input.hasApiKey && input.authMode === "optional")
      ? "not_required"
      : "ok";
  const discoveryStatus =
    input.discoveredCount > 0
      ? "ok"
      : input.connectivityOk && input.authOk
        ? "manual"
        : "none";
  const inference = !input.inferenceTested
    ? "not_run"
    : input.inferenceOk
      ? "passed"
      : "failed";
  const readiness: OnboardingVerificationSnapshot["readiness"] =
    input.connectivityOk && input.authOk && input.inferenceOk
      ? "ready"
      : input.connectivityOk && input.authOk
        ? "partial"
        : "not_ready";
  return {
    connectivity,
    authentication,
    discovery: { status: discoveryStatus, count: input.discoveredCount },
    inference,
    toolCalling: input.toolCalling,
    readiness,
    ...(input.detail ? { detail: input.detail } : {}),
  };
}

/**
 * Run separate connectivity+auth, model discovery, inference, and optional
 * tool-calling checks. Never reports "ready" from connectivity alone.
 */
export async function verifyProviderConnection(
  input: VerifyProviderInput,
  deps: DiscoveryDeps,
): Promise<VerifyProviderOutput> {
  const entry = catalogEntry(input.provider);
  const trimmedUrl = input.baseUrl.trim() || entry.defaultBaseUrl || "";
  const probeEndpoint: Endpoint = {
    id: "ep_onboard_probe",
    name: entry.label,
    provider: input.provider,
    baseUrl: trimmedUrl || undefined,
    credential: null,
    enabled: true,
    isDefault: false,
    models: input.model?.trim() ? [{ id: input.model.trim() }] : [],
  };
  const secret = input.apiKey?.trim() || undefined;

  const conn = await testEndpoint(probeEndpoint, secret, deps);
  const connectivityOk =
    conn.ok || (conn.statusCode !== undefined && conn.statusCode > 0);
  const authOk = conn.ok && conn.statusCode !== 401 && conn.statusCode !== 403;

  let models: DiscoveredModel[] = [];
  if (connectivityOk && authOk) {
    models = await discoverModels(probeEndpoint, secret, deps);
  }

  const probeModel =
    input.model?.trim() || models[0]?.id || entry.defaultModel || "";
  let inferenceTested = false;
  let inferenceOk = false;
  let inferenceError: string | undefined;
  if (connectivityOk && authOk && probeModel) {
    inferenceTested = true;
    const inf = await testEndpoint(
      { ...probeEndpoint, models: [{ id: probeModel }] },
      secret,
      deps,
      { inference: true, model: probeModel },
    );
    inferenceOk = inf.ok;
    inferenceError = inf.error;
  }

  let toolCalling: ToolCallingStatus = "skipped";
  if (inferenceOk && input.runToolProbe && probeModel) {
    const toolRes = await testToolCalling(
      { ...probeEndpoint, models: [{ id: probeModel }] },
      probeModel,
      secret,
      deps,
    );
    toolCalling = toolRes.status;
  }

  const detail = conn.error ?? inferenceError;
  return {
    verification: buildVerificationSnapshot({
      connectivityOk,
      authOk,
      authMode: entry.auth,
      hasApiKey: Boolean(secret),
      discoveredCount: models.length,
      inferenceTested,
      inferenceOk,
      toolCalling,
      detail,
    }),
    models,
  };
}

/** Render only known model facts; unknown capabilities stay explicitly "unknown". */
export function formatModelFactLine(
  model: DiscoveredModel,
  providerLabel: string,
): string {
  const ctx = model.contextWindow
    ? model.contextWindow >= 1024
      ? `${Math.round(model.contextWindow / 1024)}k (reported)`
      : `${model.contextWindow} (reported)`
    : "unknown";
  const toolsState = model.capabilitySet?.tools;
  const tools =
    toolsState === "yes"
      ? "supported"
      : toolsState === "no"
        ? "not supported"
        : "unknown";
  return `provider: ${providerLabel}  context: ${ctx}  tools: ${tools}  status: available`;
}

export interface OnboardingSecurityOption {
  profile: PermissionProfile;
  label: string;
  description: string;
}

export const ONBOARDING_SECURITY_PROFILES: readonly OnboardingSecurityOption[] =
  [
    {
      profile: "supervised",
      label: "Supervised (recommended)",
      description: "Ask before sensitive file/command/git/MCP actions",
    },
    {
      profile: "read-only",
      label: "Read-only",
      description: "Inspect and explain only; no file or command mutations",
    },
    {
      profile: "autonomous",
      label: "Autonomous",
      description: "Allow within configured permissions and policy rules",
    },
  ] as const;

export const OPTIONAL_ONBOARDING_TASKS: readonly TaskAssignment[] = [
  "chat",
  "embedding",
  "completion",
] as const;
