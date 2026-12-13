/**
 * Typed settings registry mapping Champ's UI-visible settings onto existing
 * configuration stores (`config.yaml` and `providers.json`) with no duplicate store.
 */

export type SettingsCategory =
  | "General"
  | "Agent behavior"
  | "Permissions"
  | "Context"
  | "MCP"
  | "Appearance";

export const SETTINGS_CATEGORIES: readonly SettingsCategory[] = [
  "General",
  "Agent behavior",
  "Permissions",
  "Context",
  "MCP",
  "Appearance",
] as const;

export type SettingValueType = "string" | "boolean" | "number" | "enum";
export type SettingStore = "config.yaml" | "providers.json";
export type SettingScope = "global" | "workspace" | "session";
export type SettingControl = "toggle" | "select" | "text" | "number" | "secret";

export interface SettingDefinition {
  key: string;
  label: string;
  description: string;
  category: SettingsCategory;
  type: SettingValueType;
  default: string | boolean | number;
  options?: readonly string[];
  validation?: (raw: string) => string | null;
  sensitive: boolean;
  restartRequired: boolean;
  store: SettingStore;
  advanced?: boolean;
  scope?: SettingScope;
  control?: SettingControl;
  help?: string;
}

function validateOptionalHttpUrl(raw: string): string | null {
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

export const SETTINGS_REGISTRY: readonly SettingDefinition[] = [
  {
    key: "provider",
    label: "Default provider",
    description: "default provider name",
    category: "General",
    type: "string",
    default: "ollama",
    sensitive: false,
    restartRequired: true,
    store: "config.yaml",
    scope: "global",
    control: "text",
    help: "Provider used for new sessions unless overridden",
  },
  {
    key: "provider.baseUrl",
    label: "Endpoint base URL",
    description: "default endpoint base URL",
    category: "General",
    type: "string",
    default: "",
    validation: validateOptionalHttpUrl,
    sensitive: false,
    restartRequired: true,
    store: "providers.json",
    scope: "global",
    control: "text",
    help: "HTTP(S) endpoint URL for the active provider",
  },
  {
    key: "provider.model",
    label: "Default model",
    description: "default endpoint model",
    category: "General",
    type: "string",
    default: "",
    sensitive: false,
    restartRequired: false,
    store: "providers.json",
    scope: "global",
    control: "text",
    help: "Model selected automatically on startup",
  },
  {
    key: "agent.defaultMode",
    label: "Default mode",
    description: "agent | ask | manual | plan | composer",
    category: "Agent behavior",
    type: "enum",
    default: "agent",
    options: ["agent", "ask", "manual", "plan", "composer"],
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
    scope: "workspace",
    control: "select",
    help: "Initial interaction mode for agent runs",
  },
  {
    key: "agent.permissionProfile",
    label: "Permission profile",
    description: "read-only | supervised | autonomous",
    category: "Permissions",
    type: "enum",
    default: "supervised",
    options: ["read-only", "supervised", "autonomous"],
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
    scope: "workspace",
    control: "select",
    help: "Controls whether file edits and commands require approval",
  },
  {
    key: "agent.yoloMode",
    label: "Auto-approve tools",
    description: "auto-approve tools",
    category: "Permissions",
    type: "boolean",
    default: false,
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
    scope: "session",
    control: "toggle",
    help: "Skips confirmation prompts for tool calls",
  },
  {
    key: "agent.promptGuard.enabled",
    label: "Prompt injection guard",
    description: "block prompt injection",
    category: "Permissions",
    type: "boolean",
    default: true,
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
    scope: "global",
    control: "toggle",
    help: "Blocks suspicious instruction overrides in tool output",
  },
  {
    key: "indexing.enabled",
    label: "Semantic indexing",
    description: "enable the semantic index",
    category: "Context",
    type: "boolean",
    default: false,
    sensitive: false,
    restartRequired: true,
    store: "config.yaml",
  },
  {
    key: "indexing.embeddingModel",
    label: "Embedding model",
    description: "embedding model id",
    category: "Context",
    type: "string",
    default: "",
    sensitive: false,
    restartRequired: true,
    store: "config.yaml",
  },
  {
    key: "routing.mode",
    label: "Routing mode",
    description: "smart | manual",
    category: "General",
    type: "enum",
    default: "smart",
    options: ["smart", "manual"],
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
  },
  {
    key: "telemetry.enabled",
    label: "Telemetry",
    description: "send telemetry events",
    category: "Appearance",
    type: "boolean",
    default: false,
    sensitive: false,
    restartRequired: true,
    store: "config.yaml",
  },
  {
    key: "autocomplete.enabled",
    label: "Inline completions",
    description: "editor inline completions",
    category: "General",
    type: "boolean",
    default: true,
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
  },
  {
    key: "tui.transcript.verbosity",
    label: "Transcript verbosity",
    description: "low | medium | high",
    category: "Appearance",
    type: "enum",
    default: "medium",
    options: ["low", "medium", "high"],
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
  },
  {
    key: "tui.transcript.showModel",
    label: "Show model in footer",
    description: "show model name in turn footer",
    category: "Appearance",
    type: "boolean",
    default: true,
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
  },
  {
    key: "tui.transcript.showUsage",
    label: "Show usage in footer",
    description: "show token count in turn footer",
    category: "Appearance",
    type: "boolean",
    default: true,
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
  },
  {
    key: "tui.transcript.showContext",
    label: "Show context % in footer",
    description: "show context percentage in turn footer",
    category: "Appearance",
    type: "boolean",
    default: true,
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
  },
  {
    key: "tui.transcript.showCost",
    label: "Show cost in footer",
    description: "show cost in turn footer when known",
    category: "Appearance",
    type: "boolean",
    default: false,
    sensitive: false,
    restartRequired: false,
    store: "config.yaml",
  },
] as const;

export function getSettingDefinition(
  key: string,
): SettingDefinition | undefined {
  return SETTINGS_REGISTRY.find((entry) => entry.key === key);
}

export function settingsForCategory(
  category: SettingsCategory,
): readonly SettingDefinition[] {
  return SETTINGS_REGISTRY.filter((entry) => entry.category === category);
}

export function validateSettingInput(
  def: SettingDefinition,
  raw: string,
): string | null {
  const text = raw.trim();
  if (def.options && !def.options.includes(text)) {
    return `invalid value "${text}" for ${def.key} (expected ${def.options.join(" | ")})`;
  }
  if (def.type === "boolean" && text !== "true" && text !== "false") {
    return `invalid boolean "${text}" for ${def.key}`;
  }
  if (def.type === "number" && (text.length === 0 || !Number.isFinite(Number(text)))) {
    return `invalid number "${text}" for ${def.key}`;
  }
  if (def.validation) {
    return def.validation(text);
  }
  return null;
}

export function getSettingControl(def: SettingDefinition): SettingControl {
  if (def.control) return def.control;
  if (def.sensitive) return "secret";
  if (def.type === "boolean") return "toggle";
  if (def.type === "enum") return "select";
  if (def.type === "number") return "number";
  return "text";
}

export interface SerializedSettingDefinition {
  key: string;
  label: string;
  description: string;
  category: SettingsCategory;
  type: SettingValueType;
  control: SettingControl;
  default: string | boolean | number;
  options?: readonly string[];
  sensitive: boolean;
  restartRequired: boolean;
  store: SettingStore;
  advanced?: boolean;
  scope?: SettingScope;
  help?: string;
}

/**
 * Serialize `SETTINGS_REGISTRY` into JSON-safe metadata for the extension→webview
 * settings bridge (omits non-serializable validation callbacks).
 */
export function serializeSettingsRegistry(): SerializedSettingDefinition[] {
  return SETTINGS_REGISTRY.map((entry) => ({
    key: entry.key,
    label: entry.label,
    description: entry.description,
    category: entry.category,
    type: entry.type,
    control: getSettingControl(entry),
    default: entry.default,
    ...(entry.options ? { options: [...entry.options] } : {}),
    sensitive: entry.sensitive,
    restartRequired: entry.restartRequired,
    store: entry.store,
    ...(entry.advanced !== undefined ? { advanced: entry.advanced } : {}),
    ...(entry.scope ? { scope: entry.scope } : {}),
    ...(entry.help ? { help: entry.help } : {}),
  }));
}

export function filterSettings(
  query: string,
  options?: { category?: SettingsCategory; includeAdvanced?: boolean },
): readonly SettingDefinition[] {
  const needle = query.trim().toLowerCase();
  const includeAdvanced = options?.includeAdvanced ?? false;
  const base = options?.category
    ? settingsForCategory(options.category)
    : SETTINGS_REGISTRY;
  return base.filter((entry) => {
    if (!includeAdvanced && entry.advanced) return false;
    if (!needle) return true;
    return (
      entry.label.toLowerCase().includes(needle) ||
      entry.description.toLowerCase().includes(needle) ||
      entry.category.toLowerCase().includes(needle) ||
      (entry.help?.toLowerCase().includes(needle) ?? false) ||
      (includeAdvanced && entry.key.toLowerCase().includes(needle))
    );
  });
}

export function formatSettingValue(
  def: SettingDefinition | undefined,
  rawValue: string,
): string {
  if (def?.sensitive) return rawValue ? "••••••••" : "(unset)";
  if (rawValue !== "") return rawValue;
  if (def && def.default !== "") return `(default: ${String(def.default)})`;
  return "(unset)";
}
