/**
 * Live model discovery and connectivity testing for configured endpoints.
 *
 * Reuses `buildProbeUrl` and `resilientFetch`, sends `Authorization: Bearer`
 * when a credential is present, enforces strict per-request and total deadlines,
 * and reports timeouts/errors cleanly rather than throwing or marking timeouts healthy.
 */
import { resilientFetch } from "../providers/http-resilience";
import { buildProbeUrl } from "../utils/probe-url";
import { readCappedJson, readCappedText } from "../utils/http-body-limits";
import { catalogEntry } from "./provider-catalog";
import type { DiscoveredModel, Endpoint } from "./provider-model";

export const MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES = 1024 * 1024;

const DEFAULT_REQUEST_TIMEOUT_MS = 5_000;
const DEFAULT_DISCOVERY_DEADLINE_MS = 15_000;
const DEFAULT_TEST_DEADLINE_MS = 10_000;
const MAX_PROBE_CONCURRENCY = 4;

export interface DiscoveryDeps {
  fetch: typeof fetch;
  now: () => string;
  requestTimeoutMs?: number;
  discoveryDeadlineMs?: number;
  testDeadlineMs?: number;
  /** Optional caller cancellation, shared by discovery and onboarding. */
  signal?: AbortSignal;
}

export interface EndpointTestResult {
  ok: boolean;
  mode?: "connectivity+auth" | "inference";
  statusCode?: number;
  modelsCount?: number;
  detail?: string;
  latencyMs?: number;
  error?: string;
}

export type ToolCallingStatus =
  | "passed"
  | "unsupported"
  | "unknown"
  | "skipped"
  | "error";

export interface ToolCallingProbeResult {
  ok: boolean;
  supported: boolean;
  status: ToolCallingStatus;
  statusCode?: number;
  latencyMs?: number;
  detail?: string;
  error?: string;
}

export interface TestEndpointOptions {
  inference?: boolean;
  model?: string;
}

function buildAuthHeaders(
  endpoint: Endpoint,
  secret: string | undefined,
): Record<string, string> {
  if (!secret) return {};
  if (endpoint.provider === "claude") {
    return {
      "x-api-key": secret,
      "anthropic-version": "2023-06-01",
    };
  }
  if (endpoint.provider === "gemini") {
    return {
      "x-goog-api-key": secret,
    };
  }
  return { Authorization: `Bearer ${secret}` };
}

function parseFiniteContext(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? value
    : undefined;
}

function parseCapabilities(value: unknown): string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const caps = value.filter((v): v is string => typeof v === "string");
  return caps.length > 0 ? caps : undefined;
}

const CAPABILITY_ALIASES: Record<
  string,
  "chat" | "tools" | "embeddings" | "images" | "structuredOutput"
> = {
  chat: "chat",
  general: "chat",
  instruct: "chat",
  tools: "tools",
  tool_calling: "tools",
  "tool-calling": "tools",
  embedding: "embeddings",
  embeddings: "embeddings",
  images: "images",
  vision: "images",
  multimodal: "images",
  structured_output: "structuredOutput",
  "structured-output": "structuredOutput",
  json: "structuredOutput",
};

/** Attach only capabilities the server explicitly reported. */
function applyServerCapabilities(
  labels: string[] | undefined,
  model: DiscoveredModel,
  seenAt: string,
): void {
  if (!labels || labels.length === 0) return;
  model.capabilities = labels;
  model.capabilitySet = {};
  model.capabilityEvidence = {};
  for (const label of labels) {
    const key = CAPABILITY_ALIASES[label.trim().toLowerCase()];
    if (!key) continue;
    model.capabilitySet[key] = "yes";
    model.capabilityEvidence[key] = { source: "server", observedAt: seenAt };
  }
  if (Object.keys(model.capabilitySet).length === 0) {
    delete model.capabilitySet;
    delete model.capabilityEvidence;
  }
}

function parseGeminiModels(
  payload: unknown,
  seenAt: string,
): DiscoveredModel[] {
  if (!payload || typeof payload !== "object") return [];
  const rawModels = (payload as { models?: unknown }).models;
  if (!Array.isArray(rawModels)) return [];
  const result: DiscoveredModel[] = [];
  for (const raw of rawModels) {
    if (!raw || typeof raw !== "object") continue;
    const item = raw as Record<string, unknown>;
    if (typeof item.name !== "string" || !item.name.trim()) continue;
    const model: DiscoveredModel = { id: item.name, lastSeenAt: seenAt };
    if (typeof item.displayName === "string")
      model.displayName = item.displayName;
    const context = parseFiniteContext(item.inputTokenLimit);
    if (context !== undefined) {
      model.contextWindow = context;
      model.contextWindowEvidence = { source: "server", observedAt: seenAt };
    }
    if (
      typeof item.outputTokenLimit === "number" &&
      Number.isFinite(item.outputTokenLimit)
    ) {
      model.maxOutputTokens = item.outputTokenLimit;
    }
    applyServerCapabilities(
      parseCapabilities(item.capabilities),
      model,
      seenAt,
    );
    result.push(model);
  }
  return result;
}

export function parseOllamaTags(
  payload: unknown,
  seenAt: string,
): DiscoveredModel[] {
  if (!payload || typeof payload !== "object") return [];
  const rawModels = (payload as { models?: unknown }).models;
  if (!Array.isArray(rawModels)) return [];

  const result: DiscoveredModel[] = [];
  for (const raw of rawModels) {
    if (!raw || typeof raw !== "object") continue;
    const item = raw as Record<string, unknown>;
    const id =
      typeof item.model === "string" && item.model.trim()
        ? item.model
        : typeof item.name === "string" && item.name.trim()
          ? item.name
          : "";
    if (!id) continue;

    const model: DiscoveredModel = { id, lastSeenAt: seenAt };
    if (typeof item.name === "string" && item.name !== id) {
      model.displayName = item.name;
    }
    const ctx =
      parseFiniteContext(item.context_length) ??
      parseFiniteContext(item.contextWindow);
    if (ctx !== undefined) model.contextWindow = ctx;
    applyServerCapabilities(
      parseCapabilities(item.capabilities),
      model,
      seenAt,
    );
    result.push(model);
  }
  return result;
}

export function parseOpenAIModels(
  payload: unknown,
  seenAt: string,
): DiscoveredModel[] {
  if (!payload || typeof payload !== "object") return [];
  const rawList = (payload as { data?: unknown }).data;
  if (!Array.isArray(rawList)) return [];

  const result: DiscoveredModel[] = [];
  for (const raw of rawList) {
    if (!raw || typeof raw !== "object") continue;
    const item = raw as Record<string, unknown>;
    if (typeof item.id !== "string" || !item.id.trim()) continue;

    const model: DiscoveredModel = { id: item.id, lastSeenAt: seenAt };
    if (typeof item.display_name === "string") {
      model.displayName = item.display_name;
    }
    const meta =
      item.meta && typeof item.meta === "object"
        ? (item.meta as Record<string, unknown>)
        : undefined;
    const ctx =
      parseFiniteContext(item.context_length) ??
      parseFiniteContext(item.context_window) ??
      parseFiniteContext(item.max_model_len) ??
      parseFiniteContext(meta?.n_ctx_train);
    if (ctx !== undefined) model.contextWindow = ctx;
    applyServerCapabilities(
      parseCapabilities(item.capabilities),
      model,
      seenAt,
    );
    result.push(model);
  }
  return result;
}

export { parseGeminiModels };

async function runWithDeadline<T>(
  deadlineMs: number,
  fn: (signal: AbortSignal) => Promise<T>,
  onTimeout: () => T,
): Promise<T> {
  const controller = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeoutPromise = new Promise<T>((resolve) => {
    timer = setTimeout(() => {
      controller.abort();
      resolve(onTimeout());
    }, deadlineMs);
  });

  try {
    return await Promise.race([fn(controller.signal), timeoutPromise]);
  } finally {
    if (timer !== undefined) clearTimeout(timer);
    controller.abort();
  }
}

export async function discoverModels(
  endpoint: Endpoint,
  secret: string | undefined,
  deps: DiscoveryDeps,
): Promise<DiscoveredModel[]> {
  const entry = catalogEntry(endpoint.provider);
  if (entry.discovery === "none") return [];

  const baseUrl = endpoint.baseUrl ?? entry.defaultBaseUrl;
  if (!baseUrl) return [];

  const url = buildProbeUrl(baseUrl, endpoint.provider);
  const requestTimeoutMs = deps.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS;
  const deadlineMs = deps.discoveryDeadlineMs ?? DEFAULT_DISCOVERY_DEADLINE_MS;

  return runWithDeadline<DiscoveredModel[]>(
    deadlineMs,
    async (signal) => {
      try {
        const res = await resilientFetch(
          url,
          { method: "GET", headers: buildAuthHeaders(endpoint, secret) },
          { signal, timeoutMs: requestTimeoutMs, maxRetries: 0 },
          deps.fetch,
        );
        if (!res.ok) return [];
        const body = await readCappedJson(
          res,
          MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES,
        );
        if (body === null) return [];
        const seenAt = deps.now();
        return entry.discovery === "ollama-tags"
          ? parseOllamaTags(body, seenAt)
          : parseOpenAIModels(body, seenAt);
      } catch {
        return [];
      }
    },
    () => [],
  );
}

export async function testEndpoint(
  endpoint: Endpoint,
  secret: string | undefined,
  deps: DiscoveryDeps,
  opts?: TestEndpointOptions,
): Promise<EndpointTestResult> {
  const entry = catalogEntry(endpoint.provider);
  const mode: EndpointTestResult["mode"] = opts?.inference
    ? "inference"
    : "connectivity+auth";

  if (entry.auth === "required" && !secret) {
    return {
      ok: false,
      mode,
      error: `No API key configured for ${endpoint.name}`,
    };
  }

  const baseUrl = endpoint.baseUrl ?? entry.defaultBaseUrl;
  if (!baseUrl) {
    return {
      ok: false,
      mode,
      error: `No baseUrl configured for ${endpoint.name}`,
    };
  }

  const requestTimeoutMs = deps.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS;
  const deadlineMs = deps.testDeadlineMs ?? DEFAULT_TEST_DEADLINE_MS;
  const startedAt = Date.now();

  if (opts?.inference) {
    const model =
      opts.model?.trim() || endpoint.models[0]?.id || entry.defaultModel || "";
    if (!model) {
      return {
        ok: false,
        mode,
        error: `No model configured for ${endpoint.name} inference smoke test`,
      };
    }
    const { url, headers, body } = buildInferenceProbeRequest(
      endpoint,
      baseUrl,
      model,
      secret,
    );
    return runWithDeadline<EndpointTestResult>(
      deadlineMs,
      async (signal) => {
        try {
          const res = await resilientFetch(
            url,
            {
              method: "POST",
              headers: { "content-type": "application/json", ...headers },
              body: JSON.stringify(body),
            },
            { signal, timeoutMs: requestTimeoutMs, maxRetries: 0 },
            deps.fetch,
          );
          const latencyMs = Date.now() - startedAt;
          if (!res.ok) {
            return {
              ok: false,
              mode,
              statusCode: res.status,
              latencyMs,
              error: `HTTP ${res.status}`,
            };
          }
          return {
            ok: true,
            mode,
            statusCode: res.status,
            latencyMs,
            detail: `inference ok (${model})`,
          };
        } catch (err) {
          return {
            ok: false,
            mode,
            error: err instanceof Error ? err.message : String(err),
          };
        }
      },
      () => ({
        ok: false,
        mode,
        error: `Timed out after ${deadlineMs}ms`,
      }),
    );
  }

  const url = buildProbeUrl(baseUrl, endpoint.provider);

  return runWithDeadline<EndpointTestResult>(
    deadlineMs,
    async (signal) => {
      try {
        const res = await resilientFetch(
          url,
          { method: "GET", headers: buildAuthHeaders(endpoint, secret) },
          { signal, timeoutMs: requestTimeoutMs, maxRetries: 0 },
          deps.fetch,
        );
        const latencyMs = Date.now() - startedAt;
        if (!res.ok) {
          return {
            ok: false,
            mode,
            statusCode: res.status,
            latencyMs,
            error: `HTTP ${res.status}`,
          };
        }
        let modelsCount: number | undefined;
        const capped = await readCappedText(
          res,
          MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES,
        );
        if (capped.truncated) {
          return {
            ok: false,
            mode,
            statusCode: res.status,
            latencyMs,
            error: "Response exceeds the provider response limit (1MB)",
          };
        }
        try {
          const payload = JSON.parse(capped.text) as Record<string, unknown>;
          if (Array.isArray(payload.models))
            modelsCount = payload.models.length;
          else if (Array.isArray(payload.data))
            modelsCount = payload.data.length;
        } catch {
          // Non-JSON or empty body still counts as reachable HTTP 2xx.
        }
        return {
          ok: true,
          mode,
          statusCode: res.status,
          latencyMs,
          ...(modelsCount !== undefined ? { modelsCount } : {}),
          detail:
            modelsCount !== undefined
              ? `${modelsCount} model(s) listed (use --inference to test generation)`
              : "reachable (use --inference to test generation)",
        };
      } catch (err) {
        return {
          ok: false,
          mode,
          error: err instanceof Error ? err.message : String(err),
        };
      }
    },
    () => ({
      ok: false,
      mode,
      error: `Timed out after ${deadlineMs}ms`,
    }),
  );
}

function buildInferenceProbeRequest(
  endpoint: Endpoint,
  baseUrl: string,
  model: string,
  secret: string | undefined,
): {
  url: string;
  headers: Record<string, string>;
  body: Record<string, unknown>;
} {
  const headers = buildAuthHeaders(endpoint, secret);
  const trimmed = baseUrl.replace(/\/+$/, "");

  if (endpoint.provider === "claude") {
    const base = trimmed.replace(/\/v1$/, "");
    return {
      url: `${base}/v1/messages`,
      headers,
      body: {
        model,
        max_tokens: 1,
        messages: [{ role: "user", content: "ping" }],
      },
    };
  }
  if (endpoint.provider === "gemini") {
    const base = /\/v1beta$/i.test(trimmed) ? trimmed : `${trimmed}/v1beta`;
    return {
      url: `${base}/models/${encodeURIComponent(model)}:generateContent`,
      headers,
      body: {
        contents: [{ parts: [{ text: "ping" }] }],
        generationConfig: { maxOutputTokens: 1 },
      },
    };
  }
  if (endpoint.provider === "ollama") {
    const base = trimmed.replace(/\/v1$/, "");
    return {
      url: `${base}/api/generate`,
      headers,
      body: {
        model,
        prompt: "ping",
        stream: false,
        options: { num_predict: 1 },
      },
    };
  }
  const base = trimmed.replace(/\/v1$/, "");
  return {
    url: `${base}/v1/chat/completions`,
    headers,
    body: {
      model,
      max_tokens: 1,
      stream: false,
      messages: [{ role: "user", content: "ping" }],
    },
  };
}

/**
 * Optional 1-turn tool-calling capability check used during setup verification.
 * Reports `"passed"` only when a tool call is returned, `"unsupported"` when
 * the server rejects tool schemas, `"unknown"` when 200 JSON omits a tool call,
 * `"skipped"` when preconditions are missing, and `"error"` on transport/5xx failure.
 */
function hasToolCallInPayload(
  provider: Endpoint["provider"],
  payload: unknown,
): boolean {
  if (!payload || typeof payload !== "object") return false;
  if (provider === "claude") {
    const content = (payload as { content?: Array<{ type?: unknown }> })
      .content;
    return (
      Array.isArray(content) && content.some((b) => b?.type === "tool_use")
    );
  }
  if (provider === "gemini") {
    const parts = (
      payload as {
        candidates?: Array<{
          content?: { parts?: Array<{ functionCall?: unknown }> };
        }>;
      }
    ).candidates?.[0]?.content?.parts;
    return (
      Array.isArray(parts) && parts.some((p) => p?.functionCall !== undefined)
    );
  }
  const obj = payload as {
    choices?: Array<{ message?: { tool_calls?: unknown } }>;
    message?: { tool_calls?: unknown };
  };
  const toolCalls =
    obj.choices?.[0]?.message?.tool_calls ?? obj.message?.tool_calls;
  return Array.isArray(toolCalls) && toolCalls.length > 0;
}

export async function testToolCalling(
  endpoint: Endpoint,
  model: string,
  secret: string | undefined,
  deps: DiscoveryDeps,
): Promise<ToolCallingProbeResult> {
  const entry = catalogEntry(endpoint.provider);
  if (entry.auth === "required" && !secret) {
    return {
      ok: false,
      supported: false,
      status: "skipped",
      error: `No API key configured for ${endpoint.name}`,
    };
  }
  const baseUrl = endpoint.baseUrl ?? entry.defaultBaseUrl;
  if (!baseUrl) {
    return {
      ok: false,
      supported: false,
      status: "skipped",
      error: `No baseUrl configured for ${endpoint.name}`,
    };
  }
  const requestTimeoutMs = deps.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS;
  const deadlineMs = deps.testDeadlineMs ?? DEFAULT_TEST_DEADLINE_MS;
  const startedAt = Date.now();
  const headers = buildAuthHeaders(endpoint, secret);
  const trimmed = baseUrl.replace(/\/+$/, "");

  const toolDef = {
    type: "function",
    function: {
      name: "ping_tool",
      description: "Verification ping",
      parameters: { type: "object", properties: {}, required: [] },
    },
  };

  let url: string;
  let body: Record<string, unknown>;
  if (endpoint.provider === "claude") {
    const base = trimmed.replace(/\/v1$/, "");
    url = `${base}/v1/messages`;
    body = {
      model,
      max_tokens: 32,
      messages: [{ role: "user", content: "Call ping_tool." }],
      tools: [
        {
          name: "ping_tool",
          description: "Verification ping",
          input_schema: { type: "object", properties: {}, required: [] },
        },
      ],
    };
  } else if (endpoint.provider === "gemini") {
    const base = /\/v1beta$/i.test(trimmed) ? trimmed : `${trimmed}/v1beta`;
    url = `${base}/models/${encodeURIComponent(model)}:generateContent`;
    body = {
      contents: [{ parts: [{ text: "Call ping_tool." }] }],
      tools: [
        {
          functionDeclarations: [
            {
              name: "ping_tool",
              description: "Verification ping",
              parameters: { type: "object", properties: {} },
            },
          ],
        },
      ],
      generationConfig: { maxOutputTokens: 32 },
    };
  } else if (endpoint.provider === "ollama") {
    const base = trimmed.replace(/\/v1$/, "");
    url = `${base}/api/chat`;
    body = {
      model,
      stream: false,
      messages: [{ role: "user", content: "Call ping_tool." }],
      tools: [toolDef],
      options: { num_predict: 32 },
    };
  } else {
    const base = trimmed.replace(/\/v1$/, "");
    url = `${base}/v1/chat/completions`;
    body = {
      model,
      max_tokens: 32,
      stream: false,
      messages: [{ role: "user", content: "Call ping_tool." }],
      tools: [toolDef],
      tool_choice: "auto",
    };
  }

  return runWithDeadline<ToolCallingProbeResult>(
    deadlineMs,
    async (signal) => {
      try {
        const res = await resilientFetch(
          url,
          {
            method: "POST",
            headers: { "content-type": "application/json", ...headers },
            body: JSON.stringify(body),
          },
          { signal, timeoutMs: requestTimeoutMs, maxRetries: 0 },
          deps.fetch,
        );
        const latencyMs = Date.now() - startedAt;
        if (!res.ok) {
          let errorSnippet = "";
          try {
            const cappedErr = await readCappedText(res, 8 * 1024);
            errorSnippet = cappedErr.text;
          } catch {
            // Keep HTTP status classification even if body read fails.
          }
          const isUnsupported =
            res.status === 501 ||
            ((res.status === 400 || res.status === 404 || res.status === 422) &&
              /tool|function|unsupported|not\s+support/i.test(errorSnippet));
          return {
            ok: false,
            supported: false,
            status: isUnsupported ? "unsupported" : "error",
            statusCode: res.status,
            latencyMs,
            error: `HTTP ${res.status}`,
          };
        }
        const capped = await readCappedText(
          res,
          MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES,
        );
        if (capped.truncated) {
          return {
            ok: false,
            supported: false,
            status: "error",
            statusCode: res.status,
            latencyMs,
            error: "Response exceeds the provider response limit (1MB)",
          };
        }
        let payload: unknown;
        try {
          payload = JSON.parse(capped.text);
        } catch {
          return {
            ok: false,
            supported: false,
            status: "unknown",
            statusCode: res.status,
            latencyMs,
            detail: "Non-JSON response from tool-calling probe",
          };
        }
        if (hasToolCallInPayload(endpoint.provider, payload)) {
          return {
            ok: true,
            supported: true,
            status: "passed",
            statusCode: res.status,
            latencyMs,
            detail: `tool call returned (${model})`,
          };
        }
        return {
          ok: false,
          supported: false,
          status: "unknown",
          statusCode: res.status,
          latencyMs,
          detail: `tool schema accepted without tool call (${model})`,
        };
      } catch (err) {
        return {
          ok: false,
          supported: false,
          status: "error",
          latencyMs: Date.now() - startedAt,
          error: err instanceof Error ? err.message : String(err),
        };
      }
    },
    () => ({
      ok: false,
      supported: false,
      status: "error",
      latencyMs: Date.now() - startedAt,
      error: `Timed out after ${deadlineMs}ms`,
    }),
  );
}

/**
 * Probe a list of endpoints with bounded concurrency (`<= 4`) under a shared deadline.
 */
export async function probeEndpoints(
  endpoints: readonly Endpoint[],
  getSecret: (endpoint: Endpoint) => Promise<string | undefined>,
  deps: DiscoveryDeps,
): Promise<Map<string, EndpointTestResult>> {
  const results = new Map<string, EndpointTestResult>();
  if (endpoints.length === 0) return results;

  const deadlineMs = deps.discoveryDeadlineMs ?? DEFAULT_DISCOVERY_DEADLINE_MS;
  return runWithDeadline<Map<string, EndpointTestResult>>(
    deadlineMs,
    async (signal) => {
      let nextIdx = 0;
      const workerCount = Math.min(MAX_PROBE_CONCURRENCY, endpoints.length);
      const workers = Array.from({ length: workerCount }, async () => {
        while (!signal.aborted) {
          const idx = nextIdx++;
          if (idx >= endpoints.length) break;
          const ep = endpoints[idx];
          const secret = await getSecret(ep);
          if (signal.aborted) break;
          const outcome = await testEndpoint(ep, secret, deps);
          if (!signal.aborted) {
            results.set(ep.id, outcome);
          }
        }
      });
      await Promise.all(workers);
      return results;
    },
    () => {
      for (const ep of endpoints) {
        if (!results.has(ep.id)) {
          results.set(ep.id, {
            ok: false,
            error: `Timed out after ${deadlineMs}ms`,
          });
        }
      }
      return results;
    },
  );
}
