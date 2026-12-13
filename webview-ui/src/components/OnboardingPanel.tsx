// webview-ui/src/components/OnboardingPanel.tsx
import { useEffect, useState } from "preact/hooks";
import type {
  FirstRunTemplate,
  OnboardingDetectedEndpoint,
  OnboardingDiscoveredModel,
  OnboardingPermissionProfile,
  OnboardingProviderKind,
  OnboardingSourceKind,
  OnboardingVerificationSnapshot,
} from "../types";

export interface OnboardingPanelProps {
  templates?: FirstRunTemplate[];
  onDismiss?: () => void;
  onComplete?: () => void;
}

interface SourceOption {
  kind: OnboardingSourceKind;
  label: string;
  description: string;
  providers: readonly OnboardingProviderKind[];
}

export const ONBOARDING_SOURCES: readonly SourceOption[] = [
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
];

export const PROVIDER_DEFAULTS: Record<
  OnboardingProviderKind,
  {
    label: string;
    defaultBaseUrl: string;
    defaultModel: string;
    requiresKey: boolean;
  }
> = {
  ollama: {
    label: "Ollama",
    defaultBaseUrl: "http://localhost:11434",
    defaultModel: "llama3.1:8b",
    requiresKey: false,
  },
  llamacpp: {
    label: "llama.cpp",
    defaultBaseUrl: "http://localhost:8080/v1",
    defaultModel: "local-model",
    requiresKey: false,
  },
  vllm: {
    label: "vLLM",
    defaultBaseUrl: "http://localhost:8000/v1",
    defaultModel: "local-model",
    requiresKey: false,
  },
  "openai-compatible": {
    label: "OpenAI-compatible / LM Studio / MLX",
    defaultBaseUrl: "http://localhost:1234/v1",
    defaultModel: "local-model",
    requiresKey: false,
  },
  claude: {
    label: "Anthropic Claude",
    defaultBaseUrl: "https://api.anthropic.com",
    defaultModel: "claude-sonnet-4-20250514",
    requiresKey: true,
  },
  openai: {
    label: "OpenAI",
    defaultBaseUrl: "https://api.openai.com/v1",
    defaultModel: "gpt-4o",
    requiresKey: true,
  },
  gemini: {
    label: "Google Gemini",
    defaultBaseUrl: "https://generativelanguage.googleapis.com",
    defaultModel: "gemini-2.5-flash",
    requiresKey: true,
  },
};

export const SECURITY_PROFILES: ReadonlyArray<{
  profile: OnboardingPermissionProfile;
  label: string;
  description: string;
}> = [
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
];

function getVsCode(): { postMessage: (msg: unknown) => void } {
  const win = window as unknown as {
    vscode?: { postMessage: (msg: unknown) => void };
    acquireVsCodeApi?: () => { postMessage: (msg: unknown) => void };
  };
  if (typeof win.vscode !== "undefined") {
    return win.vscode;
  }
  if (typeof win.acquireVsCodeApi === "function") {
    return win.acquireVsCodeApi();
  }
  return { postMessage: () => {} };
}

export function validateBaseUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return "Base URL cannot be empty";
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return "Base URL must use http:// or https://";
    }
    return null;
  } catch {
    return "Base URL must be a valid URL";
  }
}

export function formatModelFactSummary(
  model: OnboardingDiscoveredModel,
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
  return `context: ${ctx} · tools: ${tools}`;
}

export function OnboardingPanel({
  templates = [],
  onDismiss,
  onComplete,
}: OnboardingPanelProps): JSX.Element {
  const [step, setStep] = useState<1 | 2 | 3 | 4>(1);
  const [source, setSource] = useState<OnboardingSourceKind>("local");
  const [detectingLocal, setDetectingLocal] = useState(false);
  const [detectedLocal, setDetectedLocal] = useState<
    OnboardingDetectedEndpoint[]
  >([]);

  const [provider, setProvider] = useState<OnboardingProviderKind>("ollama");
  const [baseUrl, setBaseUrl] = useState(
    PROVIDER_DEFAULTS.ollama.defaultBaseUrl,
  );
  const [apiKey, setApiKey] = useState("");
  const [endpointName, setEndpointName] = useState(
    PROVIDER_DEFAULTS.ollama.label,
  );

  const [testingConnection, setTestingConnection] = useState(false);
  const [stepError, setStepError] = useState<string | null>(null);
  const [verification, setVerification] =
    useState<OnboardingVerificationSnapshot | null>(null);
  const [discoveredModels, setDiscoveredModels] = useState<
    OnboardingDiscoveredModel[]
  >([]);

  const [selectedModel, setSelectedModel] = useState(
    PROVIDER_DEFAULTS.ollama.defaultModel,
  );
  const [manualModel, setManualModel] = useState("");
  const [tasks, setTasks] = useState<Record<string, boolean>>({ chat: true });

  const [permissionProfile, setPermissionProfile] =
    useState<OnboardingPermissionProfile>("supervised");
  const [enableIndexing, setEnableIndexing] = useState(false);

  useEffect(() => {
    const onLocalDetected = (e: Event): void => {
      const detail = (
        e as CustomEvent<{ endpoints?: OnboardingDetectedEndpoint[] }>
      ).detail;
      setDetectingLocal(false);
      if (Array.isArray(detail?.endpoints)) {
        setDetectedLocal(detail.endpoints);
      }
    };
    const onVerification = (e: Event): void => {
      const detail = (
        e as CustomEvent<{
          verification?: OnboardingVerificationSnapshot;
          models?: OnboardingDiscoveredModel[];
        }>
      ).detail;
      setTestingConnection(false);
      if (detail?.verification) {
        setVerification(detail.verification);
      }
      if (Array.isArray(detail?.models)) {
        setDiscoveredModels(detail.models);
        if (detail.models.length > 0 && !manualModel) {
          setSelectedModel(detail.models[0].id);
        }
      }
    };
    window.addEventListener("champ:onboardingLocalDetected", onLocalDetected);
    window.addEventListener("champ:onboardingVerification", onVerification);
    return () => {
      window.removeEventListener(
        "champ:onboardingLocalDetected",
        onLocalDetected,
      );
      window.removeEventListener(
        "champ:onboardingVerification",
        onVerification,
      );
    };
  }, [manualModel]);

  const availableProviders: readonly OnboardingProviderKind[] =
    ONBOARDING_SOURCES.find((s) => s.kind === source)?.providers ?? [];

  function handleSelectSource(nextSource: OnboardingSourceKind): void {
    setSource(nextSource);
    const candidates =
      ONBOARDING_SOURCES.find((s) => s.kind === nextSource)?.providers ?? [];
    if (candidates.length > 0 && !candidates.includes(provider)) {
      const nextProvider = candidates[0];
      const def = PROVIDER_DEFAULTS[nextProvider];
      setProvider(nextProvider);
      setBaseUrl(def.defaultBaseUrl);
      setEndpointName(def.label);
      setSelectedModel(def.defaultModel);
      setVerification(null);
    }
  }

  function handleSelectProvider(nextProvider: OnboardingProviderKind): void {
    const def = PROVIDER_DEFAULTS[nextProvider];
    setProvider(nextProvider);
    setBaseUrl(def.defaultBaseUrl);
    setEndpointName(def.label);
    setSelectedModel(def.defaultModel);
    setVerification(null);
    setDiscoveredModels([]);
  }

  function handleDetectLocal(): void {
    setDetectingLocal(true);
    getVsCode().postMessage({ type: "detectLocalEndpoints" });
  }

  function handleApplyDetected(ep: OnboardingDetectedEndpoint): void {
    setSource("local");
    setProvider(ep.provider);
    setBaseUrl(ep.baseUrl);
    setEndpointName(ep.label);
    setDiscoveredModels(ep.models);
    if (ep.models.length > 0) {
      setSelectedModel(ep.models[0].id);
    }
    setStep(2);
  }

  function handleVerifyConnection(): void {
    const urlError = validateBaseUrl(baseUrl);
    if (urlError) {
      setStepError(urlError);
      return;
    }
    setStepError(null);
    setTestingConnection(true);
    getVsCode().postMessage({
      type: "verifyOnboardingProvider",
      provider,
      baseUrl: baseUrl.trim(),
      apiKey: apiKey.trim() || undefined,
      model: manualModel.trim() || selectedModel || undefined,
      runToolProbe: true,
    });
  }

  function handleSkip(): void {
    getVsCode().postMessage({ type: "firstRunDismissRequest" });
    onDismiss?.();
  }

  function handleFinish(): void {
    const finalModel =
      manualModel.trim() ||
      selectedModel ||
      PROVIDER_DEFAULTS[provider].defaultModel;
    const enabledTasks = Object.entries(tasks)
      .filter(([, checked]) => checked)
      .map(([task]) => task);
    getVsCode().postMessage({
      type: "completeOnboarding",
      provider,
      model: finalModel,
      baseUrl: baseUrl.trim() || undefined,
      apiKey: apiKey.trim() || undefined,
      endpointName: endpointName.trim() || undefined,
      tasks: enabledTasks,
      permissionProfile,
      enableIndexing,
    });
    onComplete?.();
  }

  const effectiveModel =
    manualModel.trim() ||
    selectedModel ||
    PROVIDER_DEFAULTS[provider].defaultModel;

  const stepTitles: Record<1 | 2 | 3 | 4, string> = {
    1: "Step 1 of 4 — Inference source",
    2: "Step 2 of 4 — Connect provider",
    3: "Step 3 of 4 — Model selection",
    4: "Step 4 of 4 — Security & execution",
  };

  return (
    <div
      class="onboarding-panel"
      data-testid="onboarding-panel"
      data-step={step}
    >
      <div class="onboarding-title">Welcome to Champ</div>
      <div class="onboarding-subtitle">{stepTitles[step]}</div>

      {step === 1 && (
        <div>
          <div class="onboarding-radios">
            {ONBOARDING_SOURCES.map((opt) => (
              <label key={opt.kind} class="onboarding-radio-row">
                <input
                  type="radio"
                  name="onboarding-source"
                  value={opt.kind}
                  checked={source === opt.kind}
                  onChange={() => handleSelectSource(opt.kind)}
                />
                <div class="onboarding-radio-text">
                  <div class="onboarding-radio-label">{opt.label}</div>
                  <div class="onboarding-radio-desc">{opt.description}</div>
                </div>
              </label>
            ))}
          </div>

          {source === "local" && (
            <div style="margin-top:8px;">
              <button
                type="button"
                class="onboarding-skip secondary"
                onClick={handleDetectLocal}
                disabled={detectingLocal}
              >
                {detectingLocal
                  ? "Scanning localhost…"
                  : "Detect local endpoints"}
              </button>
              {detectedLocal.length > 0 && (
                <div style="margin-top:8px; display:flex; flex-direction:column; gap:4px;">
                  {detectedLocal.map((ep) => (
                    <button
                      key={ep.baseUrl}
                      type="button"
                      class="onboarding-radio-row"
                      onClick={() => handleApplyDetected(ep)}
                    >
                      <div class="onboarding-radio-text">
                        <div class="onboarding-radio-label">
                          {ep.label} ({ep.baseUrl})
                        </div>
                        <div class="onboarding-radio-desc">
                          {ep.models.length} model(s) discovered
                        </div>
                      </div>
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}

          {templates.length > 0 && source === "existing" && (
            <div style="margin-top:8px;">
              <div class="onboarding-subtitle">Starter templates:</div>
              <div style="display:flex; flex-wrap:wrap; gap:6px;">
                {templates.map((t) => (
                  <button
                    key={t.id}
                    type="button"
                    class="onboarding-skip secondary"
                    onClick={() => {
                      getVsCode().postMessage({
                        type: "firstRunSelectRequest",
                        templateId: t.id,
                      });
                      onComplete?.();
                    }}
                  >
                    {t.label}
                  </button>
                ))}
              </div>
            </div>
          )}

          <div class="onboarding-actions">
            <button
              type="button"
              class="onboarding-create"
              onClick={() => {
                if (source === "existing") {
                  handleSkip();
                } else {
                  setStep(2);
                }
              }}
            >
              {source === "existing" ? "Keep Existing & Continue" : "Next →"}
            </button>
            <button
              type="button"
              class="onboarding-skip secondary"
              onClick={handleSkip}
            >
              Skip
            </button>
          </div>
        </div>
      )}

      {step === 2 && (
        <div style="display:flex; flex-direction:column; gap:8px;">
          <label style="display:flex; flex-direction:column; gap:4px; font-size:12px;">
            <span>Provider</span>
            <select
              value={provider}
              onChange={(e) =>
                handleSelectProvider(
                  (e.target as HTMLSelectElement)
                    .value as OnboardingProviderKind,
                )
              }
              style="padding:4px 6px; background:var(--vscode-input-background); color:var(--vscode-input-foreground); border:1px solid var(--vscode-input-border);"
            >
              {availableProviders.map((p) => (
                <option key={p} value={p}>
                  {PROVIDER_DEFAULTS[p].label}
                </option>
              ))}
            </select>
          </label>

          <label style="display:flex; flex-direction:column; gap:4px; font-size:12px;">
            <span>Base URL</span>
            <input
              type="text"
              value={baseUrl}
              onInput={(e) => {
                setStepError(null);
                setBaseUrl((e.target as HTMLInputElement).value);
              }}
              style="padding:4px 6px; background:var(--vscode-input-background); color:var(--vscode-input-foreground); border:1px solid var(--vscode-input-border);"
            />
          </label>

          <label style="display:flex; flex-direction:column; gap:4px; font-size:12px;">
            <span>
              API Key{" "}
              {PROVIDER_DEFAULTS[provider].requiresKey
                ? "(required)"
                : "(optional)"}
            </span>
            <input
              type="password"
              value={apiKey}
              placeholder={
                PROVIDER_DEFAULTS[provider].requiresKey
                  ? "Enter provider API key"
                  : "Optional for local endpoints"
              }
              onInput={(e) => setApiKey((e.target as HTMLInputElement).value)}
              style="padding:4px 6px; background:var(--vscode-input-background); color:var(--vscode-input-foreground); border:1px solid var(--vscode-input-border);"
            />
          </label>

          <label style="display:flex; flex-direction:column; gap:4px; font-size:12px;">
            <span>Endpoint Name</span>
            <input
              type="text"
              value={endpointName}
              onInput={(e) =>
                setEndpointName((e.target as HTMLInputElement).value)
              }
              style="padding:4px 6px; background:var(--vscode-input-background); color:var(--vscode-input-foreground); border:1px solid var(--vscode-input-border);"
            />
          </label>

          <div>
            <button
              type="button"
              class="onboarding-skip secondary"
              onClick={handleVerifyConnection}
              disabled={testingConnection}
            >
              {testingConnection ? "Verifying…" : "Verify Connection"}
            </button>
          </div>

          {stepError && (
            <div
              role="alert"
              class="onboarding-error"
              style="font-size:11px; color:var(--vscode-errorForeground); padding:6px; border:1px solid var(--vscode-errorForeground); border-radius:4px;"
            >
              {stepError}
            </div>
          )}

          {verification && (
            <div
              data-testid="onboarding-verification"
              style="font-size:11px; padding:8px; border:1px solid var(--vscode-panel-border); border-radius:4px; display:flex; flex-direction:column; gap:3px;"
            >
              <div>Connectivity: {verification.connectivity}</div>
              <div>
                Authentication:{" "}
                {verification.authentication === "not_required"
                  ? "not required"
                  : verification.authentication}
              </div>
              <div>
                Model discovery: {verification.discovery.status} (
                {verification.discovery.count})
              </div>
              <div>Inference test: {verification.inference}</div>
              <div>Tool calling: {verification.toolCalling}</div>
              <div style="font-weight:600;">
                Readiness: {verification.readiness}
              </div>
              {verification.readiness === "partial" && (
                <div>
                  Partial readiness: endpoint is reachable, but inference or
                  model verification has not passed yet.
                </div>
              )}
              {verification.readiness === "not_ready" && (
                <div>
                  Endpoint not ready: check URL, server process, or API key.
                </div>
              )}
              {verification.detail && <div>Detail: {verification.detail}</div>}
            </div>
          )}

          <div class="onboarding-actions">
            <button
              type="button"
              class="onboarding-skip secondary"
              onClick={() => {
                setStepError(null);
                setStep(1);
              }}
            >
              ← Back
            </button>
            <button
              type="button"
              class="onboarding-create"
              onClick={() => {
                const urlError = validateBaseUrl(baseUrl);
                if (urlError) {
                  setStepError(urlError);
                  return;
                }
                setStepError(null);
                setStep(3);
              }}
            >
              Next →
            </button>
          </div>
        </div>
      )}

      {step === 3 && (
        <div style="display:flex; flex-direction:column; gap:8px;">
          {discoveredModels.length > 0 && (
            <div class="onboarding-radios">
              {discoveredModels.map((m) => (
                <label key={m.id} class="onboarding-radio-row">
                  <input
                    type="radio"
                    name="onboarding-model"
                    value={m.id}
                    checked={!manualModel.trim() && selectedModel === m.id}
                    onChange={() => {
                      setManualModel("");
                      setSelectedModel(m.id);
                    }}
                  />
                  <div class="onboarding-radio-text">
                    <div class="onboarding-radio-label">{m.id}</div>
                    <div class="onboarding-radio-desc">
                      {formatModelFactSummary(m)}
                    </div>
                  </div>
                </label>
              ))}
            </div>
          )}

          <label style="display:flex; flex-direction:column; gap:4px; font-size:12px;">
            <span>
              {discoveredModels.length > 0
                ? "Or enter model ID manually"
                : "Model ID"}
            </span>
            <input
              type="text"
              value={manualModel || selectedModel}
              placeholder={PROVIDER_DEFAULTS[provider].defaultModel}
              onInput={(e) => {
                const val = (e.target as HTMLInputElement).value;
                setManualModel(val);
                setSelectedModel(val);
              }}
              style="padding:4px 6px; background:var(--vscode-input-background); color:var(--vscode-input-foreground); border:1px solid var(--vscode-input-border);"
            />
          </label>

          <div style="font-size:12px; display:flex; gap:12px; flex-wrap:wrap;">
            <span>Task assignments:</span>
            {(["chat", "embedding", "completion"] as const).map((task) => (
              <label
                key={task}
                style="display:inline-flex; align-items:center; gap:4px;"
              >
                <input
                  type="checkbox"
                  checked={Boolean(tasks[task])}
                  onChange={(e) =>
                    setTasks((prev) => ({
                      ...prev,
                      [task]: (e.target as HTMLInputElement).checked,
                    }))
                  }
                />
                <span>{task}</span>
              </label>
            ))}
          </div>

          <div class="onboarding-actions">
            <button
              type="button"
              class="onboarding-skip secondary"
              onClick={() => setStep(2)}
            >
              ← Back
            </button>
            <button
              type="button"
              class="onboarding-create"
              disabled={!effectiveModel}
              onClick={() => setStep(4)}
            >
              Next →
            </button>
          </div>
        </div>
      )}

      {step === 4 && (
        <div style="display:flex; flex-direction:column; gap:8px;">
          <div class="onboarding-radios">
            {SECURITY_PROFILES.map((opt) => (
              <label key={opt.profile} class="onboarding-radio-row">
                <input
                  type="radio"
                  name="onboarding-security"
                  value={opt.profile}
                  checked={permissionProfile === opt.profile}
                  onChange={() => setPermissionProfile(opt.profile)}
                />
                <div class="onboarding-radio-text">
                  <div class="onboarding-radio-label">{opt.label}</div>
                  <div class="onboarding-radio-desc">{opt.description}</div>
                </div>
              </label>
            ))}
          </div>

          <label style="display:inline-flex; align-items:center; gap:6px; font-size:12px;">
            <input
              type="checkbox"
              checked={enableIndexing}
              onChange={(e) =>
                setEnableIndexing((e.target as HTMLInputElement).checked)
              }
            />
            <span>Index workspace after setup</span>
          </label>

          <div style="font-size:11px; color:var(--vscode-descriptionForeground);">
            Summary: {PROVIDER_DEFAULTS[provider].label} · {effectiveModel} ·{" "}
            {permissionProfile}
          </div>

          <div class="onboarding-actions">
            <button
              type="button"
              class="onboarding-skip secondary"
              onClick={() => setStep(3)}
            >
              ← Back
            </button>
            <button
              type="button"
              class="onboarding-create"
              onClick={handleFinish}
            >
              Save &amp; Finish
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
