// Registry-backed settings editor. Secret material remains in the extension host.
import { useEffect, useMemo, useState } from "preact/hooks";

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
  type?: "string" | "boolean" | "number" | "enum";
  control?: "toggle" | "select" | "text" | "number" | "secret";
  options?: readonly string[];
  store?: "config.yaml" | "providers.json";
  scope?: "global" | "workspace" | "session";
}
export interface SettingsPanelProps {
  providerStatus?: { providerName?: string; modelName?: string } | null;
  yoloMode?: boolean;
  autocompleteEnabled?: boolean;
  settingsRegistry?: {
    categories?: readonly string[];
    settings?: SettingsRegistryItem[];
    values?: Record<string, unknown>;
  } | null;
  showAdvancedSettings?: boolean;
  onSaved?: () => void;
  onYoloChange?: (enabled: boolean) => void;
  onAutocompleteChange?: (enabled: boolean) => void;
  onShowAdvancedChange?: (show: boolean) => void;
  onSettingSave?: (key: string, value: string) => void;
}
function getVsCode(): { postMessage: (msg: unknown) => void } {
  const win = window as unknown as {
    vscode?: { postMessage: (msg: unknown) => void };
    acquireVsCodeApi?: () => { postMessage: (msg: unknown) => void };
  };
  if (typeof win.vscode !== "undefined") return win.vscode;
  if (typeof win.acquireVsCodeApi === "function") return win.acquireVsCodeApi();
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
  onSettingSave,
}: SettingsPanelProps): JSX.Element {
  const [provider, setProvider] = useState<string>(
    providerStatus?.providerName || KNOWN_PROVIDERS[0],
  );
  const [model, setModel] = useState<string>(providerStatus?.modelName || "");
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState("All");
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [results, setResults] = useState<
    Record<string, { ok: boolean; message: string }>
  >({});
  useEffect(() => {
    if (providerStatus?.providerName) setProvider(providerStatus.providerName);
    if (providerStatus?.modelName !== undefined)
      setModel(providerStatus.modelName || "");
  }, [providerStatus?.providerName, providerStatus?.modelName]);
  useEffect(() => {
    const handler = (event: Event) => {
      const detail = (
        event as CustomEvent<{
          key: string;
          success: boolean;
          value?: unknown;
          error?: string;
          restartRequired?: boolean;
        }>
      ).detail;
      if (!detail || typeof detail.key !== "string") return;
      const okMsg = detail.restartRequired
        ? "Saved (restart required)"
        : "Saved";
      setResults((prev) => ({
        ...prev,
        [detail.key]: {
          ok: detail.success,
          message: detail.success ? okMsg : detail.error || "Save failed",
        },
      }));
      if (detail.success && detail.value !== undefined)
        setDrafts((prev) => ({ ...prev, [detail.key]: String(detail.value) }));
    };
    window.addEventListener("champ:settingUpdateResult", handler);
    return () =>
      window.removeEventListener("champ:settingUpdateResult", handler);
  }, []);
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
  const registrySettings = settingsRegistry?.settings ?? [];
  const registryValues = settingsRegistry?.values ?? {};
  const categories = [
    "All",
    ...(settingsRegistry?.categories ??
      Array.from(new Set(registrySettings.map((s) => s.category)))),
  ];
  const visibleSettings = useMemo(
    () =>
      registrySettings.filter(
        (s) =>
          (showAdvancedSettings || !s.advanced) &&
          (category === "All" || s.category === category) &&
          (!query.trim() ||
            `${s.key} ${s.label} ${s.category} ${s.description ?? ""} ${s.help ?? ""}`
              .toLowerCase()
              .includes(query.trim().toLowerCase())),
      ),
    [registrySettings, showAdvancedSettings, category, query],
  );
  const currentValue = (s: SettingsRegistryItem): string =>
    drafts[s.key] ??
    String(
      Object.prototype.hasOwnProperty.call(registryValues, s.key)
        ? registryValues[s.key]
        : (s.default ?? ""),
    );
  const canEdit = (s: SettingsRegistryItem): boolean =>
    !s.sensitive &&
    s.control !== "secret" &&
    s.store !== "providers.json" &&
    s.scope !== "session" &&
    Boolean(onSettingSave);
  const change = (key: string, value: string) => {
    setDrafts((prev) => ({ ...prev, [key]: value }));
    setResults((prev) => {
      const next = { ...prev };
      delete next[key];
      return next;
    });
  };
  const save = (s: SettingsRegistryItem) => {
    if (!canEdit(s)) return;
    const value = currentValue(s);
    if (
      s.type === "number" &&
      (value.trim() === "" || !Number.isFinite(Number(value)))
    ) {
      setResults((prev) => ({
        ...prev,
        [s.key]: { ok: false, message: "Enter a valid number" },
      }));
      return;
    }
    if (s.type === "enum" && s.options && !s.options.includes(value)) {
      setResults((prev) => ({
        ...prev,
        [s.key]: { ok: false, message: "Select a supported option" },
      }));
      return;
    }
    if (s.type === "boolean" && value !== "true" && value !== "false") {
      setResults((prev) => ({
        ...prev,
        [s.key]: { ok: false, message: "Choose true or false" },
      }));
      return;
    }
    onSettingSave?.(s.key, value);
  };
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
            value={model}
            onInput={(e) => setModel((e.target as HTMLInputElement).value)}
          />
        </div>
        <div class="settings-row settings-actions">
          <button
            type="button"
            class="settings-action-btn settings-save-btn"
            disabled={!model.trim()}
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
      <div class="settings-section settings-registry-section">
        <div class="settings-row">
          <div class="settings-section-title">Configuration settings</div>
          <button
            type="button"
            class="settings-action-btn"
            onClick={() => onShowAdvancedChange?.(!showAdvancedSettings)}
          >
            {showAdvancedSettings ? "Hide Advanced" : "Show Advanced"}
          </button>
        </div>
        <div class="settings-row">
          <input
            class="settings-input"
            type="search"
            aria-label="Search settings"
            placeholder="Search settings…"
            value={query}
            onInput={(e) => setQuery((e.target as HTMLInputElement).value)}
          />
        </div>
        <div class="settings-row">
          <label class="settings-label" for="settings-category">
            Category
          </label>
          <select
            id="settings-category"
            class="settings-input"
            value={category}
            onChange={(e) => setCategory((e.target as HTMLSelectElement).value)}
          >
            {categories.map((c) => (
              <option key={c} value={c}>
                {c}
              </option>
            ))}
          </select>
        </div>
        {visibleSettings.map((s) => {
          const value = currentValue(s);
          const editable = canEdit(s);
          const result = results[s.key];
          const label = s.restartRequired ? `${s.label} (restart)` : s.label;
          return (
            <div key={s.key} class="settings-row" data-setting-key={s.key}>
              <label
                class="settings-label"
                title={s.help || s.description || ""}
              >
                {label}
                <small>
                  {s.category} · {s.scope ?? "global"}
                </small>
              </label>
              {s.sensitive || s.control === "secret" ? (
                <span class="settings-desc">
                  Managed by secure credential storage
                </span>
              ) : s.store === "providers.json" ? (
                <span class="settings-desc">
                  Managed in Provider &amp; Model
                </span>
              ) : s.scope === "session" ? (
                <span class="settings-desc">
                  Managed by the session control above
                </span>
              ) : s.control === "toggle" || s.type === "boolean" ? (
                <>
                  <select
                    class="settings-input"
                    aria-label={label}
                    disabled={!editable}
                    value={value}
                    onChange={(e) =>
                      change(s.key, (e.target as HTMLSelectElement).value)
                    }
                  >
                    <option value="true">Enabled</option>
                    <option value="false">Disabled</option>
                  </select>
                  <button
                    type="button"
                    class="settings-action-btn"
                    disabled={
                      !editable ||
                      value === String(registryValues[s.key] ?? s.default ?? "")
                    }
                    onClick={() => save(s)}
                  >
                    Save
                  </button>
                </>
              ) : s.control === "select" || s.type === "enum" ? (
                <>
                  <select
                    class="settings-input"
                    aria-label={label}
                    disabled={!editable}
                    value={value}
                    onChange={(e) =>
                      change(s.key, (e.target as HTMLSelectElement).value)
                    }
                  >
                    {(s.options ?? []).map((o) => (
                      <option key={o} value={o}>
                        {o}
                      </option>
                    ))}
                  </select>
                  <button
                    type="button"
                    class="settings-action-btn"
                    disabled={
                      !editable ||
                      value === String(registryValues[s.key] ?? s.default ?? "")
                    }
                    onClick={() => save(s)}
                  >
                    Save
                  </button>
                </>
              ) : (
                <>
                  <input
                    class="settings-input"
                    aria-label={label}
                    type={s.type === "number" ? "number" : "text"}
                    disabled={!editable}
                    value={value}
                    onInput={(e) =>
                      change(s.key, (e.target as HTMLInputElement).value)
                    }
                  />
                  <button
                    type="button"
                    class="settings-action-btn"
                    disabled={
                      !editable ||
                      value === String(registryValues[s.key] ?? s.default ?? "")
                    }
                    onClick={() => save(s)}
                  >
                    Save
                  </button>
                </>
              )}
              {result && (
                <span
                  class={result.ok ? "settings-desc" : "settings-error"}
                  role="status"
                >
                  {result.message}
                </span>
              )}
              <span class="settings-desc">{s.help || s.description || ""}</span>
            </div>
          );
        })}
        {visibleSettings.length === 0 && (
          <div class="settings-desc">No settings match this filter.</div>
        )}
      </div>
    </>
  );
}
