// webview-ui/src/components/SettingsPanel.tsx
import { useEffect, useState } from "preact/hooks";

export const KNOWN_PROVIDERS = [
  "claude",
  "openai",
  "gemini",
  "ollama",
  "llamacpp",
  "vllm",
  "openai-compatible",
] as const;

export interface SettingsRegistryItem {
  key: string;
  label: string;
  category: string;
  description?: string;
  help?: string;
  default?: unknown;
  advanced?: boolean;
  restartRequired?: boolean;
  sensitive?: boolean;
}

export interface SettingsPanelProps {
  providerStatus?: {
    providerName?: string;
    modelName?: string;
  } | null;
  yoloMode?: boolean;
  autocompleteEnabled?: boolean;
  settingsRegistry?: {
    settings?: SettingsRegistryItem[];
    values?: Record<string, unknown>;
  } | null;
  showAdvancedSettings?: boolean;
  onSaved?: () => void;
  onYoloChange?: (enabled: boolean) => void;
  onAutocompleteChange?: (enabled: boolean) => void;
  onShowAdvancedChange?: (show: boolean) => void;
}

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

export function SettingsPanel({
  providerStatus,
  yoloMode = false,
  autocompleteEnabled = true,
  settingsRegistry,
  showAdvancedSettings = false,
  onSaved,
  onYoloChange,
  onAutocompleteChange,
  onShowAdvancedChange,
}: SettingsPanelProps): JSX.Element {
  const [provider, setProvider] = useState<string>(
    providerStatus?.providerName || KNOWN_PROVIDERS[0],
  );
  const [model, setModel] = useState<string>(providerStatus?.modelName || "");

  useEffect(() => {
    if (providerStatus?.providerName) {
      setProvider(providerStatus.providerName);
    }
    if (providerStatus?.modelName !== undefined) {
      setModel(providerStatus.modelName || "");
    }
  }, [providerStatus?.providerName, providerStatus?.modelName]);

  const handleSave = () => {
    const trimmed = model.trim();
    if (!trimmed) return;
    getVsCode().postMessage({ type: "saveSettings", provider, model: trimmed });
    onSaved?.();
  };

  const handleToggleYolo = () => {
    const next = !yoloMode;
    getVsCode().postMessage({ type: "setYoloMode", enabled: next });
    onYoloChange?.(next);
  };

  const handleToggleAutocomplete = () => {
    const next = autocompleteEnabled === false;
    getVsCode().postMessage({ type: "setAutocomplete", enabled: next });
    onAutocompleteChange?.(next);
  };

  const registrySettings = settingsRegistry?.settings;
  const registryValues = settingsRegistry?.values || {};
  const visibleSettings = Array.isArray(registrySettings)
    ? registrySettings.filter((s) => showAdvancedSettings || !s.advanced)
    : [];

  return (
    <>
      <div class="settings-section">
        <div class="settings-section-title">Provider &amp; Model</div>
        <div class="settings-row">
          <label class="settings-label" for="sp-provider">
            Provider
          </label>
          <select
            id="sp-provider"
            class="settings-input"
            value={provider}
            onChange={(e) => setProvider((e.target as HTMLSelectElement).value)}
          >
            {KNOWN_PROVIDERS.map((p) => (
              <option key={p} value={p}>
                {p}
              </option>
            ))}
          </select>
        </div>

        <div class="settings-row">
          <label class="settings-label" for="sp-model">
            Model
          </label>
          <input
            id="sp-model"
            class="settings-input"
            type="text"
            placeholder="e.g. claude-sonnet-4-20250514"
            value={model}
            onInput={(e) => setModel((e.target as HTMLInputElement).value)}
          />
        </div>

        <div class="settings-row settings-actions">
          <button
            type="button"
            class="settings-action-btn settings-save-btn"
            onClick={handleSave}
          >
            Save &amp; Reload
          </button>
          <button
            type="button"
            class="settings-action-btn"
            onClick={() =>
              getVsCode().postMessage({ type: "openSettingsRequest" })
            }
          >
            Advanced…
          </button>
        </div>
      </div>

      <div class="settings-row">
        <span class="settings-label">YOLO mode</span>
        <span class="settings-desc">Skip approval prompts</span>
        <button
          type="button"
          class={`settings-toggle ${yoloMode ? "settings-toggle-on" : ""}`}
          onClick={handleToggleYolo}
        >
          {yoloMode ? "ON" : "OFF"}
        </button>
      </div>

      <div class="settings-row">
        <span class="settings-label">Autocomplete</span>
        <span class="settings-desc">Inline code suggestions</span>
        <button
          type="button"
          class={`settings-toggle ${autocompleteEnabled !== false ? "settings-toggle-on" : ""}`}
          onClick={handleToggleAutocomplete}
        >
          {autocompleteEnabled !== false ? "ON" : "OFF"}
        </button>
      </div>

      {Array.isArray(registrySettings) && (
        <div class="settings-section settings-registry-section">
          <div class="settings-row">
            <div class="settings-section-title">All Settings</div>
            <button
              type="button"
              class="settings-action-btn"
              onClick={() => onShowAdvancedChange?.(!showAdvancedSettings)}
            >
              {showAdvancedSettings ? "Hide Advanced" : "Show Advanced"}
            </button>
          </div>
          {visibleSettings.map((s) => {
            const rawVal = Object.prototype.hasOwnProperty.call(
              registryValues,
              s.key,
            )
              ? registryValues[s.key]
              : s.default;
            const displayVal = s.sensitive
              ? rawVal
                ? "••••••••"
                : "(unset)"
              : rawVal === "" || rawVal === undefined
                ? "(unset)"
                : String(rawVal);
            return (
              <div key={s.key} class="settings-row">
                <span
                  class="settings-label"
                  title={s.help || s.description || ""}
                >
                  {s.restartRequired ? `${s.label} (restart)` : s.label}
                </span>
                <span class="settings-desc">
                  {`${s.category} · ${displayVal}`}
                </span>
              </div>
            );
          })}
        </div>
      )}
    </>
  );
}
