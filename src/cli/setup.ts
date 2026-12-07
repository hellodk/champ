/**
 * Interactive CLI setup flow (`champ setup`), reusing `runWizard` from
 * `src/config/setup-wizard.ts` and persisting via `EndpointRegistry`.
 */
import * as readline from "readline";
import {
  fallbackEnvVarForId,
  type CredentialWriteStatus,
} from "../config/credential-store";
import type { EndpointRegistry } from "../config/endpoint-registry";
import {
  discoverModels,
  testToolCalling,
  type EndpointTestResult,
  type ToolCallingProbeResult,
  type ToolCallingStatus,
} from "../config/model-discovery";
import {
  catalogEntry,
  legacySecretIdForProvider,
  PROVIDER_CATALOG,
} from "../config/provider-catalog";
import type {
  CredentialRef,
  DiscoveredModel,
  ProviderKind,
  TaskAssignment,
} from "../config/provider-model";
import { runWizard } from "../config/setup-wizard";
import {
  buildVerificationSnapshot,
  detectKnownLocalEndpoints,
  formatModelFactLine,
  ONBOARDING_SECURITY_PROFILES,
  ONBOARDING_SOURCE_OPTIONS,
  type DetectedLocalEndpoint,
  type OnboardingSourceKind,
  type OnboardingVerificationSnapshot,
} from "../config/onboarding-flow";
import type { PermissionProfile } from "../policy/profiles";
import { resilientFetch } from "../providers/http-resilience";
import { buildProbeUrl } from "../utils/probe-url";

export interface SetupPrompts {
  choose(
    list: Array<{ label: string; value: string }>,
  ): Promise<string | undefined>;
  input(label: string, initial?: string): Promise<string | undefined>;
  secret(label: string): Promise<string | undefined>;
  confirm(label: string, initial?: boolean): Promise<boolean>;
  pickModel(models: DiscoveredModel[]): Promise<string | undefined>;
  /** Optional Step 1 source picker (local / cloud / custom / existing). */
  chooseSource?(
    hasExisting: boolean,
    detectLocal: () => Promise<DetectedLocalEndpoint[]>,
  ): Promise<
    | {
        source: OnboardingSourceKind;
        detectedEndpoint?: DetectedLocalEndpoint;
      }
    | undefined
  >;
  /** Optional task-assignment step. Omitted by callers that keep the default routing. */
  pickTasks?(
    tasks: readonly TaskAssignment[],
  ): Promise<readonly TaskAssignment[] | undefined>;
  /** Optional confirmation for running the tool-calling capability probe. */
  confirmToolProbe?(): Promise<boolean>;
  /** Optional Step 4 security profile picker. */
  chooseSecurityProfile?(): Promise<PermissionProfile | undefined>;
  /** Optional Step 4 semantic indexing opt-in. */
  toggleSemanticIndexing?(): Promise<boolean>;
}

export interface RunSetupDeps {
  registry: EndpointRegistry;
  prompts: SetupPrompts;
  writeLine: (line: string) => void;
  probeFetch?: typeof fetch;
  discover?: typeof discoverModels;
  runToolCallTest?: typeof testToolCalling;
  verifyToolCalling?: boolean;
  persistSecuritySettings?: (input: {
    permissionProfile: PermissionProfile;
    indexingEnabled: boolean;
  }) => Promise<void>;
  now?: () => string;
}

export interface SetupVerificationSummary {
  connectivityOk: boolean;
  authOk: boolean;
  connectionOk: boolean;
  discoveryOk: boolean;
  discovery: "discovered" | "manual";
  discoveredCount: number;
  inferenceOk: boolean;
  inferenceTested: boolean;
  toolCalling: ToolCallingStatus;
  readiness: "ready" | "partial" | "not_ready";
}

export interface RunSetupResult {
  saved: boolean;
  endpointId?: string;
  /** True when user opted to keep existing endpoint configuration in Step 1. */
  keptExisting?: boolean;
  /** True only when both connectivity+auth and inference verification succeeded. */
  verified?: boolean;
  verification?: SetupVerificationSummary;
  verificationDetail?: OnboardingVerificationSnapshot;
  permissionProfile?: PermissionProfile;
  indexingEnabled?: boolean;
}

/**
 * Format the post-save probe result without implying generation was tested.
 * `testEndpoint()` defaults to connectivity+auth, so an unqualified
 * "Verification: ok" would overstate what actually happened (issue #184).
 */
export function formatVerificationLine(result: EndpointTestResult): string {
  const mode = result.mode === "inference" ? "inference" : "connectivity+auth";
  return `Verification: ${mode} ${result.ok ? "ok" : "FAIL"}${
    result.statusCode ? ` status=${result.statusCode}` : ""
  }${result.latencyMs ? ` ${result.latencyMs}ms` : ""}${
    result.detail || result.error ? ` (${result.detail ?? result.error})` : ""
  }`;
}

export async function runSetup(deps: RunSetupDeps): Promise<RunSetupResult> {
  const fetchFn = deps.probeFetch ?? fetch;
  const discoverFn = deps.discover ?? discoverModels;
  const nowFn = deps.now ?? (() => new Date().toISOString());

  let capturedKey: string | undefined;
  let userLeftBlankClaudeUrl = false;
  let lastDiscovered: DiscoveredModel[] = [];
  let userCancelledModelPick = false;

  const existingBefore = await deps.registry.list();
  let allowedProviders: readonly ProviderKind[] | undefined;
  let detectedEndpoint: DetectedLocalEndpoint | undefined;

  if (deps.prompts.chooseSource) {
    const sourceChoice = await deps.prompts.chooseSource(
      existingBefore.length > 0,
      () => detectKnownLocalEndpoints({ fetch: fetchFn, now: nowFn }),
    );
    if (!sourceChoice) {
      return { saved: false };
    }
    if (sourceChoice.source === "existing") {
      const current =
        existingBefore.find((ep) => ep.isDefault) ?? existingBefore[0];
      deps.writeLine(
        current
          ? `Keeping existing endpoint ${current.id} (${current.name}).`
          : "No existing endpoints found.",
      );
      return {
        saved: Boolean(current),
        endpointId: current?.id,
        keptExisting: Boolean(current),
      };
    }
    detectedEndpoint = sourceChoice.detectedEndpoint;
    const option = ONBOARDING_SOURCE_OPTIONS.find(
      (item) => item.kind === sourceChoice.source,
    );
    if (option && option.providers.length > 0) {
      allowedProviders = option.providers;
    }
  }

  const catalogSlice = allowedProviders
    ? PROVIDER_CATALOG.filter((entry) => allowedProviders!.includes(entry.kind))
    : PROVIDER_CATALOG;

  const outcome = await runWizard({
    providers: catalogSlice.map((entry) => ({
      id: entry.kind,
      cloud: entry.cloud,
      auth: entry.auth,
    })),
    pickProvider: async () => {
      if (detectedEndpoint) return detectedEndpoint.provider;
      if (catalogSlice.length === 1) return catalogSlice[0].kind;
      return deps.prompts.choose(
        catalogSlice.map((entry) => ({
          label: entry.label,
          value: entry.kind,
        })),
      );
    },
    inputBaseUrl: async (providerId) => {
      const entry = catalogEntry(providerId as ProviderKind);
      const initial =
        detectedEndpoint && detectedEndpoint.provider === providerId
          ? detectedEndpoint.baseUrl
          : (entry.defaultBaseUrl ?? "");
      const entered = await deps.prompts.input("Base URL", initial);
      if (entered === undefined) return undefined;
      const trimmed = entered.trim();
      if (!trimmed) {
        if (entry.kind === "claude") {
          userLeftBlankClaudeUrl = true;
          return "https://api.anthropic.com/v1";
        }
        return entry.defaultBaseUrl;
      }
      return trimmed;
    },
    probeEndpoint: async (providerId, baseUrl) => {
      const entry = catalogEntry(providerId as ProviderKind);
      if (entry.discovery === "none") {
        return capturedKey ? { status: 200 } : { status: 401 };
      }
      try {
        const res = await resilientFetch(
          buildProbeUrl(baseUrl, providerId),
          { method: "GET" },
          { timeoutMs: 5_000, maxRetries: 0 },
          fetchFn,
        );
        return { status: res.status };
      } catch {
        return { status: undefined, ok: false };
      }
    },
    hasStoredApiKey: async (providerId) =>
      Boolean(capturedKey) ||
      deps.registry.hasStoredCredentialForProvider(providerId as ProviderKind),
    promptForApiKey: async (providerId) =>
      deps.prompts.secret(
        `API key for ${providerId} (stored in OS keyring/env, never in JSON)`,
      ),
    storeKey: async (_providerId, apiKey) => {
      capturedKey = apiKey;
    },
    fetchModels: async (providerId, baseUrl) => {
      const kind = providerId as ProviderKind;
      lastDiscovered = await discoverFn(
        {
          id: "ep_probe",
          name: providerId,
          provider: kind,
          baseUrl,
          credential: null,
          enabled: true,
          isDefault: false,
          models: [],
        },
        capturedKey,
        { fetch: fetchFn, now: nowFn },
      );
      return lastDiscovered.map((m) => m.id);
    },
    pickModel: async () => {
      const picked = await deps.prompts.pickModel(lastDiscovered);
      if (!picked) {
        userCancelledModelPick = true;
      }
      return picked;
    },
  });

  if (outcome.status === "cancelled" || userCancelledModelPick) {
    return { saved: false };
  }

  const kind = outcome.providerId as ProviderKind;
  const entry = catalogEntry(kind);
  let chosenModel = outcome.model;

  if (!chosenModel) {
    deps.writeLine(
      "Warning: could not discover models automatically; enter a model name manually.",
    );
    const manual = await deps.prompts.input("Model name");
    if (manual === undefined || !manual.trim()) {
      return { saved: false };
    }
    chosenModel = manual.trim();
  }

  const existing = await deps.registry.list();
  const endpointName = await deps.prompts.input("Endpoint name", entry.label);
  if (endpointName === undefined || !endpointName.trim()) {
    return { saved: false };
  }

  const makeDefault = await deps.prompts.confirm(
    "Make default?",
    existing.length === 0,
  );

  const keyringUnavailable = deps.registry.credentialsUnavailableReason?.();
  let explicitCredential: CredentialRef | undefined;
  let useEnvReference = false;

  if (keyringUnavailable && (capturedKey || entry.auth === "required")) {
    const suggestedEnvVar = fallbackEnvVarForId(
      legacySecretIdForProvider(kind),
    );
    const preferEnv = await deps.prompts.confirm(
      `OS keyring unavailable (${keyringUnavailable}). Store an explicit environment variable reference (${suggestedEnvVar}) instead?`,
      true,
    );
    if (preferEnv) {
      const enteredEnv = await deps.prompts.input(
        "Environment variable name",
        suggestedEnvVar,
      );
      const envName = (enteredEnv ?? "").trim() || suggestedEnvVar;
      if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(envName)) {
        explicitCredential = { kind: "env", name: envName };
        useEnvReference = true;
      } else {
        deps.writeLine(
          `Warning: invalid environment variable name "${envName}"; falling back to process-only env.`,
        );
      }
    }
  }

  const savedEndpoint = await deps.registry.add({
    name: endpointName.trim(),
    provider: kind,
    baseUrl: userLeftBlankClaudeUrl ? undefined : outcome.baseUrl,
    isDefault: makeDefault,
    ...(explicitCredential !== undefined
      ? { credential: explicitCredential }
      : {}),
    models: lastDiscovered.length > 0 ? lastDiscovered : [{ id: chosenModel }],
  });

  let credStatus: CredentialWriteStatus | undefined;
  if (capturedKey) {
    credStatus = await deps.registry.setCredential(
      savedEndpoint.id,
      capturedKey,
    );
  }

  if (savedEndpoint.isDefault) {
    await deps.registry.setAssignment("default", savedEndpoint.id, chosenModel);
  }

  const assignableTasks: TaskAssignment[] = [
    "coding",
    "chat",
    "completion",
    "embedding",
  ];
  const selectedTasks = await deps.prompts.pickTasks?.(assignableTasks);
  if (selectedTasks) {
    for (const task of selectedTasks) {
      if (!assignableTasks.includes(task)) continue;
      await deps.registry.setAssignment(task, savedEndpoint.id, chosenModel);
    }
  }

  let permissionProfile: PermissionProfile | undefined;
  let indexingEnabled = false;
  if (deps.prompts.chooseSecurityProfile) {
    permissionProfile = await deps.prompts.chooseSecurityProfile();
    if (!permissionProfile) {
      permissionProfile = "supervised";
    }
    if (deps.prompts.toggleSemanticIndexing) {
      indexingEnabled = await deps.prompts.toggleSemanticIndexing();
    }
    if (deps.persistSecuritySettings) {
      await deps.persistSecuritySettings({
        permissionProfile,
        indexingEnabled,
      });
    }
    deps.writeLine(
      `Security: profile=${permissionProfile}, semantic_indexing=${indexingEnabled ? "enabled" : "disabled"}`,
    );
  }

  let connectionResult: EndpointTestResult;
  try {
    connectionResult = await deps.registry.test(savedEndpoint.id, {
      model: chosenModel,
    });
  } catch (err) {
    connectionResult = {
      ok: false,
      mode: "connectivity+auth",
      error: err instanceof Error ? err.message : String(err),
    };
  }
  deps.writeLine(formatVerificationLine(connectionResult));
  deps.writeLine(
    lastDiscovered.length > 0
      ? `Discovery: ${lastDiscovered.length} model(s) discovered (selected ${chosenModel})`
      : `Discovery: manual model selected (${chosenModel})`,
  );

  let inferenceResult: EndpointTestResult | undefined;
  if (connectionResult.ok) {
    try {
      inferenceResult = await deps.registry.test(savedEndpoint.id, {
        inference: true,
        model: chosenModel,
      });
    } catch (err) {
      inferenceResult = {
        ok: false,
        mode: "inference",
        error: err instanceof Error ? err.message : String(err),
      };
    }
    deps.writeLine(formatVerificationLine(inferenceResult));
  } else {
    deps.writeLine(
      "Verification: inference skipped (connectivity+auth check failed)",
    );
  }

  let toolCallingStatus: SetupVerificationSummary["toolCalling"] = "skipped";
  if (inferenceResult?.ok) {
    const shouldProbeTools =
      deps.verifyToolCalling ??
      (deps.prompts.confirmToolProbe
        ? await deps.prompts.confirmToolProbe()
        : false);
    if (shouldProbeTools) {
      const toolProbeFn = deps.runToolCallTest ?? testToolCalling;
      let toolResult: ToolCallingProbeResult;
      try {
        toolResult = await toolProbeFn(
          { ...savedEndpoint, models: [{ id: chosenModel }] },
          chosenModel,
          capturedKey,
          { fetch: fetchFn, now: nowFn },
        );
      } catch (err) {
        toolResult = {
          ok: false,
          supported: false,
          status: "error",
          error: err instanceof Error ? err.message : String(err),
        };
      }
      toolCallingStatus = toolResult.status;
      const toolLabel =
        toolResult.status === "passed"
          ? "ok"
          : toolResult.status === "unsupported"
            ? "UNSUPPORTED"
            : toolResult.status;
      deps.writeLine(
        `Verification: tool-calling ${toolLabel}${
          toolResult.statusCode ? ` status=${toolResult.statusCode}` : ""
        }${toolResult.latencyMs ? ` ${toolResult.latencyMs}ms` : ""}${
          toolResult.detail || toolResult.error
            ? ` (${toolResult.detail ?? toolResult.error})`
            : ""
        }`,
      );
    } else {
      deps.writeLine("Verification: tool-calling skipped (optional)");
    }
  } else {
    deps.writeLine("Verification: tool-calling skipped");
  }

  const connectivityOk =
    connectionResult.ok ||
    (connectionResult.statusCode !== undefined &&
      connectionResult.statusCode > 0);
  const authOk =
    connectionResult.ok &&
    connectionResult.statusCode !== 401 &&
    connectionResult.statusCode !== 403;
  const discoveryOk = lastDiscovered.length > 0;
  const inferenceOk = Boolean(inferenceResult?.ok);
  const readiness: SetupVerificationSummary["readiness"] =
    connectivityOk && authOk && inferenceOk
      ? "ready"
      : connectivityOk && authOk
        ? "partial"
        : "not_ready";
  const verification: SetupVerificationSummary = {
    connectivityOk,
    authOk,
    connectionOk: connectivityOk && authOk,
    discoveryOk,
    discovery: lastDiscovered.length > 0 ? "discovered" : "manual",
    discoveredCount: lastDiscovered.length,
    inferenceOk,
    inferenceTested: Boolean(inferenceResult),
    toolCalling: toolCallingStatus,
    readiness,
  };
  const verified =
    verification.connectivityOk &&
    verification.authOk &&
    verification.inferenceOk;
  const verificationDetail = buildVerificationSnapshot({
    connectivityOk,
    authOk,
    authMode: entry.auth,
    hasApiKey: Boolean(capturedKey),
    discoveredCount: lastDiscovered.length,
    inferenceTested: Boolean(inferenceResult),
    inferenceOk,
    toolCalling: toolCallingStatus,
    detail: connectionResult.error ?? inferenceResult?.error,
  });
  deps.writeLine(
    `Readiness: ${readiness} (connectivity=${verification.connectivityOk ? "pass" : "fail"}, auth=${verification.authOk ? "pass" : "fail"}, discovery=${verification.discoveryOk ? `ok(${verification.discoveredCount})` : "manual"}, inference=${
      verification.inferenceTested
        ? verification.inferenceOk
          ? "pass"
          : "fail"
        : "skipped"
    }, tool_calling=${verification.toolCalling})`,
  );

  deps.writeLine(
    `Saved endpoint ${savedEndpoint.id} (${savedEndpoint.name}: ${savedEndpoint.provider} -> ${savedEndpoint.baseUrl ?? "default"}, model ${chosenModel})`,
  );

  if (useEnvReference && explicitCredential?.kind === "env") {
    deps.writeLine(
      `Credential configured as env reference ${explicitCredential.name} (NOT written to disk — add \`export ${explicitCredential.name}=...\` to your shell profile).`,
    );
  } else if (credStatus) {
    if (credStatus.persisted) {
      deps.writeLine(
        `Credential persisted in ${credStatus.storage} (ref: ${savedEndpoint.id}).`,
      );
    } else {
      deps.writeLine(
        `Warning: credential was NOT persisted (${credStatus.reason ?? "OS keyring unavailable"}); active for this process only. Export ${credStatus.envVar ?? "the API key"} in your shell before next run.`,
      );
    }
  }

  return {
    saved: true,
    endpointId: savedEndpoint.id,
    verified,
    verification,
    verificationDetail,
    ...(permissionProfile !== undefined ? { permissionProfile } : {}),
    ...(deps.prompts.chooseSecurityProfile ? { indexingEnabled } : {}),
  };
}

function askLine(question: string): Promise<string | undefined> {
  return new Promise((resolve) => {
    const rl = readline.createInterface({
      input: process.stdin,
      output: process.stderr,
    });
    let settled = false;
    rl.on("SIGINT", () => {
      if (!settled) {
        settled = true;
        rl.close();
        resolve(undefined);
      }
    });
    rl.on("close", () => {
      if (!settled) {
        settled = true;
        resolve(undefined);
      }
    });
    rl.question(question, (answer) => {
      if (!settled) {
        settled = true;
        rl.close();
        resolve(answer);
      }
    });
  });
}

function askSecret(label: string): Promise<string | undefined> {
  if (!process.stdin.isTTY || !process.stdin.setRawMode) {
    return askLine(`${label}: `);
  }
  return new Promise((resolve) => {
    process.stderr.write(`${label}: `);
    const stdin = process.stdin;
    const wasRaw = Boolean(stdin.isRaw);
    stdin.setRawMode(true);
    stdin.resume();
    stdin.setEncoding("utf8");
    let buf = "";

    const finish = (result: string | undefined) => {
      stdin.removeListener("data", onData);
      stdin.setRawMode(wasRaw);
      stdin.pause();
      process.stderr.write("\n");
      resolve(result);
    };

    const onData = (chunk: string) => {
      for (const ch of chunk) {
        if (ch === "\u0003") {
          finish(undefined);
          return;
        }
        if (ch === "\r" || ch === "\n") {
          finish(buf.trim() || undefined);
          return;
        }
        if (ch === "\u007f" || ch === "\b") {
          buf = buf.slice(0, -1);
          continue;
        }
        buf += ch;
      }
    };

    stdin.on("data", onData);
  });
}

export function createTerminalSetupPrompts(): SetupPrompts {
  return {
    async choose(list) {
      for (let i = 0; i < list.length; i++) {
        process.stderr.write(`  ${i + 1}) ${list[i].label}\n`);
      }
      const raw = await askLine(`Select [1-${list.length}]: `);
      if (raw === undefined) return undefined;
      const num = Number.parseInt(raw.trim(), 10);
      if (Number.isInteger(num) && num >= 1 && num <= list.length) {
        return list[num - 1].value;
      }
      const match = list.find(
        (item) =>
          item.value.toLowerCase() === raw.trim().toLowerCase() ||
          item.label.toLowerCase() === raw.trim().toLowerCase(),
      );
      return match?.value;
    },
    async input(label, initial) {
      const suffix = initial ? ` [${initial}]` : "";
      const raw = await askLine(`${label}${suffix}: `);
      if (raw === undefined) return undefined;
      return raw.trim() || initial || "";
    },
    secret: (label) => askSecret(label),
    async confirm(label, initial = true) {
      const hint = initial ? "[Y/n]" : "[y/N]";
      const raw = await askLine(`${label} ${hint}: `);
      if (raw === undefined) return initial;
      const trimmed = raw.trim().toLowerCase();
      if (!trimmed) return initial;
      return trimmed === "y" || trimmed === "yes";
    },
    async chooseSource(hasExisting, detectLocal) {
      process.stderr.write("\nStep 1 — Inference source\n");
      const options = ONBOARDING_SOURCE_OPTIONS.filter(
        (opt) => opt.kind !== "existing" || hasExisting,
      );
      for (let i = 0; i < options.length; i++) {
        process.stderr.write(
          `  ${i + 1}) ${options[i].label} — ${options[i].description}\n`,
        );
      }
      process.stderr.write("  d) Detect local endpoints (localhost only)\n");
      const localOption = options.find((opt) => opt.kind === "local");
      const raw = await askLine(
        `Select [1-${options.length} or d, Enter=${localOption ? "local" : "cancel"}]: `,
      );
      if (raw === undefined) return undefined;
      const trimmed = raw.trim().toLowerCase();
      if (!trimmed) {
        return localOption ? { source: "local" } : undefined;
      }
      if (trimmed === "d") {
        const found = await detectLocal();
        if (found.length === 0) {
          process.stderr.write(
            "  No local endpoints detected on known ports.\n",
          );
          return { source: "local" };
        }
        for (let i = 0; i < found.length; i++) {
          process.stderr.write(
            `  ${i + 1}) ${found[i].label} (${found[i].baseUrl}, ${found[i].models.length} models)\n`,
          );
        }
        const pick = await askLine(
          `Use detected endpoint [1-${found.length}, or Enter for manual]: `,
        );
        const idx = Number.parseInt((pick ?? "").trim(), 10);
        if (Number.isInteger(idx) && idx >= 1 && idx <= found.length) {
          return { source: "local", detectedEndpoint: found[idx - 1] };
        }
        return { source: "local" };
      }
      const num = Number.parseInt(trimmed, 10);
      if (Number.isInteger(num) && num >= 1 && num <= options.length) {
        return { source: options[num - 1].kind };
      }
      const match = options.find((opt) => opt.kind === trimmed);
      return match ? { source: match.kind } : undefined;
    },
    async pickModel(models) {
      for (let i = 0; i < models.length; i++) {
        process.stderr.write(
          `  ${i + 1}) ${models[i].id}\n     ${formatModelFactLine(models[i], "discovered")}\n`,
        );
      }
      const raw = await askLine(`Select model [1-${models.length}]: `);
      if (raw === undefined) return undefined;
      const num = Number.parseInt(raw.trim(), 10);
      if (Number.isInteger(num) && num >= 1 && num <= models.length) {
        return models[num - 1].id;
      }
      const trimmed = raw.trim();
      return trimmed || undefined;
    },
    async chooseSecurityProfile() {
      process.stderr.write("\nStep 4 — Security & execution\n");
      for (let i = 0; i < ONBOARDING_SECURITY_PROFILES.length; i++) {
        const opt = ONBOARDING_SECURITY_PROFILES[i];
        process.stderr.write(`  ${i + 1}) ${opt.label} — ${opt.description}\n`);
      }
      const raw = await askLine(
        `Default permission profile [1-${ONBOARDING_SECURITY_PROFILES.length}, Enter=1]: `,
      );
      if (raw === undefined || !raw.trim()) return "supervised";
      const num = Number.parseInt(raw.trim(), 10);
      if (
        Number.isInteger(num) &&
        num >= 1 &&
        num <= ONBOARDING_SECURITY_PROFILES.length
      ) {
        return ONBOARDING_SECURITY_PROFILES[num - 1].profile;
      }
      const match = ONBOARDING_SECURITY_PROFILES.find(
        (opt) => opt.profile === raw.trim().toLowerCase(),
      );
      return match?.profile ?? "supervised";
    },
    async toggleSemanticIndexing() {
      const raw = await askLine("Enable semantic indexing now? [y/N]: ");
      if (raw === undefined) return false;
      const trimmed = raw.trim().toLowerCase();
      return trimmed === "y" || trimmed === "yes";
    },
    async pickTasks(tasks) {
      for (let i = 0; i < tasks.length; i++) {
        process.stderr.write(`  ${i + 1}) ${tasks[i]}\n`);
      }
      const raw = await askLine(
        "Assign tasks (comma-separated numbers or names, blank for none): ",
      );
      if (raw === undefined || !raw.trim()) return [];
      const chosen = new Set<TaskAssignment>();
      for (const part of raw
        .split(",")
        .map((p) => p.trim())
        .filter(Boolean)) {
        const num = Number.parseInt(part, 10);
        const match =
          Number.isInteger(num) && num >= 1 && num <= tasks.length
            ? tasks[num - 1]
            : tasks.find((task) => task === part);
        if (match) chosen.add(match);
      }
      return [...chosen];
    },
    async confirmToolProbe() {
      const raw = await askLine(
        "Run optional tool-calling capability test? [y/N]: ",
      );
      if (raw === undefined) return false;
      const trimmed = raw.trim().toLowerCase();
      return trimmed === "y" || trimmed === "yes";
    },
  };
}
