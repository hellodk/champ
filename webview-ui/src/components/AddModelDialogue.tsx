// webview-ui/src/components/AddModelDialogue.tsx
import { useEffect, useState } from "preact/hooks";

type LocalProviderKey = "ollama" | "vllm" | "mlx" | "openai-compatible";

interface DiscoveredModelItem {
  name: string;
  size?: string;
}

export interface AddModelDialogueProps {
  onClose?: () => void;
  onSaved?: (payload: {
    provider: string;
    model: string;
    baseUrl: string;
  }) => void;
}

const PROVIDER_DEFAULTS: Record<
  LocalProviderKey,
  {
    label: string;
    sub: string;
    url: string;
    bg: string;
    color: string;
  }
> = {
  ollama: {
    label: "Ollama",
    sub: "Local inference",
    url: "http://localhost:11434",
    bg: "rgba(37,99,235,0.08)",
    color: "#2563EB",
  },
  vllm: {
    label: "vLLM",
    sub: "High-throughput serving",
    url: "http://localhost:8000",
    bg: "rgba(22,163,74,0.08)",
    color: "#16A34A",
  },
  mlx: {
    label: "Apple MLX",
    sub: "Apple Silicon",
    url: "http://192.168.1.19:8080",
    bg: "rgba(109,40,217,0.08)",
    color: "#6D28D9",
  },
  "openai-compatible": {
    label: "OpenAI-compatible",
    sub: "LM Studio, llama.cpp",
    url: "",
    bg: "rgba(217,119,6,0.08)",
    color: "#D97706",
  },
};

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

function IconCheck(): JSX.Element {
  return (
    <svg width="13" height="13" viewBox="0 0 13 13" fill="none">
      <path
        d="M2 6.5l3.2 3.2 5.8-5.8"
        stroke="currentColor"
        stroke-width="1.8"
        stroke-linecap="round"
        stroke-linejoin="round"
      />
    </svg>
  );
}

function IconClose(): JSX.Element {
  return (
    <svg width="12" height="12" viewBox="0 0 12 12" fill="none">
      <line
        x1="1.5"
        y1="1.5"
        x2="10.5"
        y2="10.5"
        stroke="currentColor"
        stroke-width="1.6"
        stroke-linecap="round"
      />
      <line
        x1="10.5"
        y1="1.5"
        x2="1.5"
        y2="10.5"
        stroke="currentColor"
        stroke-width="1.6"
        stroke-linecap="round"
      />
    </svg>
  );
}

function ProviderIcon({ kind }: { kind: LocalProviderKey }): JSX.Element {
  if (kind === "ollama") {
    return (
      <svg width="18" height="18" viewBox="0 0 18 18" fill="none">
        <rect
          x="2"
          y="3"
          width="14"
          height="10"
          rx="2"
          stroke="currentColor"
          stroke-width="1.5"
          fill="none"
        />
        <rect x="4" y="5" width="3" height="2" rx="0.5" fill="currentColor" />
        <rect x="8" y="5" width="3" height="2" rx="0.5" fill="currentColor" />
        <rect
          x="4"
          y="8.5"
          width="7"
          height="1.5"
          rx="0.5"
          fill="currentColor"
          opacity="0.4"
        />
        <line
          x1="5"
          y1="13"
          x2="5"
          y2="15"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linecap="round"
        />
        <line
          x1="13"
          y1="13"
          x2="13"
          y2="15"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linecap="round"
        />
        <line
          x1="4"
          y1="15"
          x2="14"
          y2="15"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linecap="round"
        />
      </svg>
    );
  }
  if (kind === "vllm") {
    return (
      <svg width="18" height="18" viewBox="0 0 18 18" fill="none">
        <rect
          x="2"
          y="2"
          width="14"
          height="14"
          rx="2"
          stroke="currentColor"
          stroke-width="1.5"
          fill="none"
        />
        <rect x="5" y="5" width="2" height="2" rx="0.4" fill="currentColor" />
        <rect x="8.5" y="5" width="2" height="2" rx="0.4" fill="currentColor" />
        <rect
          x="12"
          y="5"
          width="1"
          height="2"
          rx="0.4"
          fill="currentColor"
          opacity="0.4"
        />
        <rect
          x="5"
          y="8.5"
          width="2"
          height="2"
          rx="0.4"
          fill="currentColor"
          opacity="0.4"
        />
        <rect
          x="8.5"
          y="8.5"
          width="2"
          height="2"
          rx="0.4"
          fill="currentColor"
        />
        <rect
          x="12"
          y="8.5"
          width="1"
          height="2"
          rx="0.4"
          fill="currentColor"
        />
        <rect x="5" y="12" width="2" height="1" rx="0.4" fill="currentColor" />
        <rect
          x="8.5"
          y="12"
          width="2"
          height="1"
          rx="0.4"
          fill="currentColor"
          opacity="0.4"
        />
        <rect x="12" y="12" width="1" height="1" rx="0.4" fill="currentColor" />
      </svg>
    );
  }
  if (kind === "mlx") {
    return (
      <svg width="18" height="18" viewBox="0 0 18 18" fill="none">
        <circle
          cx="9"
          cy="9"
          r="6.5"
          stroke="currentColor"
          stroke-width="1.5"
          fill="none"
        />
        <circle
          cx="9"
          cy="9"
          r="2.5"
          stroke="currentColor"
          stroke-width="1.5"
          fill="none"
        />
        <line
          x1="9"
          y1="2.5"
          x2="9"
          y2="6.5"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linecap="round"
        />
        <line
          x1="9"
          y1="11.5"
          x2="9"
          y2="15.5"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linecap="round"
        />
        <line
          x1="2.5"
          y1="9"
          x2="6.5"
          y2="9"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linecap="round"
        />
        <line
          x1="11.5"
          y1="9"
          x2="15.5"
          y2="9"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linecap="round"
        />
      </svg>
    );
  }
  return (
    <svg width="18" height="18" viewBox="0 0 18 18" fill="none">
      <circle
        cx="5"
        cy="9"
        r="2"
        stroke="currentColor"
        stroke-width="1.5"
        fill="none"
      />
      <circle
        cx="13"
        cy="9"
        r="2"
        stroke="currentColor"
        stroke-width="1.5"
        fill="none"
      />
      <line
        x1="7"
        y1="9"
        x2="11"
        y2="9"
        stroke="currentColor"
        stroke-width="1.5"
        stroke-linecap="round"
      />
      <line
        x1="5"
        y1="3"
        x2="5"
        y2="7"
        stroke="currentColor"
        stroke-width="1.5"
        stroke-linecap="round"
      />
      <line
        x1="5"
        y1="11"
        x2="5"
        y2="15"
        stroke="currentColor"
        stroke-width="1.5"
        stroke-linecap="round"
      />
      <line
        x1="13"
        y1="3"
        x2="13"
        y2="7"
        stroke="currentColor"
        stroke-width="1.5"
        stroke-linecap="round"
      />
      <line
        x1="13"
        y1="11"
        x2="13"
        y2="15"
        stroke="currentColor"
        stroke-width="1.5"
        stroke-linecap="round"
      />
    </svg>
  );
}

const STEPS = ["Provider", "Connect", "Pick model"] as const;

export function AddModelDialogue({
  onClose,
  onSaved,
}: AddModelDialogueProps): JSX.Element {
  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [selectedProvider, setSelectedProvider] =
    useState<LocalProviderKey>("ollama");
  const [baseUrl, setBaseUrl] = useState<string>(PROVIDER_DEFAULTS.ollama.url);
  const [discoveredModels, setDiscoveredModels] = useState<
    DiscoveredModelItem[]
  >([]);
  const [selectedModel, setSelectedModel] = useState<string | null>(null);
  const [discoverError, setDiscoverError] = useState<string | null>(null);
  const [manualMode, setManualMode] = useState(false);

  useEffect(() => {
    const listener = (event: MessageEvent) => {
      const data = event.data as
        | {
            type?: string;
            error?: string;
            models?: DiscoveredModelItem[];
          }
        | undefined;
      if (!data || data.type !== "discoveredModels") return;
      if (data.error) {
        setDiscoverError(data.error);
      } else {
        setDiscoveredModels(data.models || []);
      }
      setStep(3);
    };
    window.addEventListener("message", listener);
    return () => window.removeEventListener("message", listener);
  }, []);

  const doDiscover = () => {
    setStep(3);
    setDiscoverError(null);
    setDiscoveredModels([]);
    setSelectedModel(null);
    setManualMode(false);
    getVsCode().postMessage({
      type: "discoverModels",
      provider: selectedProvider,
      baseUrl,
    });
  };

  const handleAdd = () => {
    if (!selectedModel) return;
    const providerKey =
      selectedProvider === "mlx" ? "openai-compatible" : selectedProvider;
    getVsCode().postMessage({
      type: "saveSettings",
      provider: providerKey,
      model: selectedModel,
      baseUrl,
    });
    onSaved?.({ provider: providerKey, model: selectedModel, baseUrl });
    onClose?.();
  };

  return (
    <div
      class="add-model-overlay"
      onClick={(ev) => {
        if (ev.target === ev.currentTarget) {
          onClose?.();
        }
      }}
    >
      <div class="add-model-dialogue">
        <div class="amd-header">
          <span class="amd-title">Add local model</span>
          <button type="button" class="amd-close" onClick={() => onClose?.()}>
            <IconClose />
          </button>
        </div>

        <div class="amd-steps">
          {STEPS.map((label, i) => {
            const idx = i + 1;
            const cls =
              "amd-step" +
              (idx < step ? " done" : idx === step ? " active" : "");
            return (
              <>
                <div key={label} class={cls}>
                  <div class="amd-step-num">
                    {idx < step ? <IconCheck /> : <span>{idx}</span>}
                  </div>
                  {label}
                </div>
                {i < STEPS.length - 1 && <div class="amd-connector" />}
              </>
            );
          })}
        </div>

        <div class="amd-body">
          {step === 1 && (
            <>
              <div class="amd-provider-grid">
                {(Object.keys(PROVIDER_DEFAULTS) as LocalProviderKey[]).map(
                  (key) => {
                    const def = PROVIDER_DEFAULTS[key];
                    return (
                      <button
                        key={key}
                        type="button"
                        class={
                          "amd-provider-card" +
                          (selectedProvider === key ? " active" : "")
                        }
                        onClick={() => {
                          setSelectedProvider(key);
                          setBaseUrl(def.url);
                        }}
                      >
                        <div
                          class="amd-provider-icon"
                          style={{ background: def.bg, color: def.color }}
                        >
                          <ProviderIcon kind={key} />
                        </div>
                        <div>
                          <div class="amd-provider-name">{def.label}</div>
                          <div class="amd-provider-sub">{def.sub}</div>
                        </div>
                      </button>
                    );
                  },
                )}
              </div>

              <div class="amd-field">
                <label class="amd-label">Base URL</label>
                <input
                  class="amd-input"
                  type="text"
                  value={baseUrl}
                  placeholder="http://localhost:11434"
                  onInput={(e) =>
                    setBaseUrl((e.target as HTMLInputElement).value.trim())
                  }
                />
                <div class="amd-hint">
                  {selectedProvider === "openai-compatible"
                    ? "Enter your server URL."
                    : "Change only if using a non-default port."}
                </div>
              </div>
            </>
          )}

          {step === 2 && (
            <>
              <div class="amd-status loading">
                <span>Connecting to {baseUrl}…</span>
              </div>
              <div class="amd-field">
                <label class="amd-label">Base URL</label>
                <div class="amd-field-row">
                  <input
                    class="amd-input"
                    type="text"
                    value={baseUrl}
                    onInput={(e) =>
                      setBaseUrl((e.target as HTMLInputElement).value.trim())
                    }
                  />
                </div>
              </div>
            </>
          )}

          {step === 3 && discoverError && (
            <>
              <div class="amd-status err">
                <IconClose /> Could not reach {baseUrl}
              </div>
              <div class="amd-field">
                <label class="amd-label">Base URL</label>
                <div class="amd-field-row">
                  <input
                    class="amd-input"
                    type="text"
                    value={baseUrl}
                    style={{
                      borderColor:
                        "var(--vscode-inputValidation-errorBorder, #f14c4c)",
                    }}
                    onInput={(e) =>
                      setBaseUrl((e.target as HTMLInputElement).value.trim())
                    }
                  />
                </div>
                <div class="amd-hint error">{discoverError}</div>
              </div>
              <button
                type="button"
                class="amd-manual-link"
                onClick={() => {
                  setManualMode(true);
                  setDiscoverError(null);
                  setDiscoveredModels([]);
                }}
              >
                Enter model ID manually →
              </button>
            </>
          )}

          {step === 3 && !discoverError && manualMode && (
            <div class="amd-field">
              <label class="amd-label">Model ID</label>
              <input
                class="amd-input"
                type="text"
                placeholder="e.g. llama3.2:latest or BAAI/bge-base-en"
                value={selectedModel || ""}
                onInput={(e) =>
                  setSelectedModel(
                    (e.target as HTMLInputElement).value.trim() || null,
                  )
                }
              />
              <div class="amd-hint">
                Enter the model name as reported by your provider.
              </div>
            </div>
          )}

          {step === 3 && !discoverError && !manualMode && (
            <>
              <div class="amd-status ok">
                <IconCheck /> Connected · {discoveredModels.length} model
                {discoveredModels.length !== 1 ? "s" : ""} found
              </div>
              {discoveredModels.map((m) => (
                <button
                  key={m.name}
                  type="button"
                  class={
                    "amd-model-row" +
                    (selectedModel === m.name ? " active" : "")
                  }
                  onClick={() => setSelectedModel(m.name)}
                >
                  <div style={{ flex: 1 }}>
                    <div class="amd-model-name">{m.name}</div>
                    {m.size && <div class="amd-model-size">{m.size}</div>}
                  </div>
                  <div class="amd-model-check">
                    {selectedModel === m.name ? <IconCheck /> : null}
                  </div>
                </button>
              ))}
              {discoveredModels.length === 0 && (
                <div
                  style={{
                    textAlign: "center",
                    padding: "20px 0",
                    color: "var(--vscode-descriptionForeground)",
                    fontSize: "12px",
                  }}
                >
                  No models found at this endpoint.
                </div>
              )}
            </>
          )}
        </div>

        <div class="amd-footer">
          {step === 1 && (
            <>
              <button
                type="button"
                class="amd-btn amd-btn-secondary"
                onClick={() => onClose?.()}
              >
                Cancel
              </button>
              <button
                type="button"
                class="amd-btn amd-btn-primary"
                onClick={doDiscover}
              >
                Connect →
              </button>
            </>
          )}

          {step === 2 && (
            <>
              <button
                type="button"
                class="amd-btn amd-btn-secondary"
                onClick={() => setStep(1)}
              >
                ← Back
              </button>
              <button
                type="button"
                class="amd-btn amd-btn-primary"
                disabled={!discoverError}
                onClick={doDiscover}
              >
                {discoverError ? "Retry" : "Connecting…"}
              </button>
            </>
          )}

          {step === 3 && (
            <>
              <button
                type="button"
                class="amd-btn amd-btn-secondary"
                onClick={() => setStep(1)}
              >
                ← Back
              </button>
              <button
                type="button"
                class="amd-btn amd-btn-primary"
                disabled={!selectedModel}
                onClick={handleAdd}
              >
                {selectedModel ? `Add ${selectedModel}` : "Select a model"}
              </button>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
