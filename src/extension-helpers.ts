import * as vscode from "vscode";
import * as path from "path";
import type { LLMProvider, StreamDelta } from "./providers/types";
import type { ChampConfig } from "./config/config-loader";
import type { AvailableProviderModel } from "./ui/messages";
import type { Skill } from "./skills/types";
import { SkillLoader } from "./skills/skill-loader";

/**
 * Stub provider used as a placeholder when no real provider has loaded
 * yet. Every call returns an error delta directing the user to settings.
 */
export function createStubProvider(name: string): LLMProvider {
  return {
    name,
    config: {
      provider: name,
      model: "none",
      maxTokens: 0,
      temperature: 0,
    },
    async *chat(): AsyncIterable<StreamDelta> {
      yield {
        type: "error" as const,
        error:
          "No LLM provider is configured. Click the Champ status bar item or run 'Champ: Settings' to choose a provider.",
      };
      yield {
        type: "done" as const,
        usage: { inputTokens: 0, outputTokens: 0 },
      };
    },
    async *complete(): AsyncIterable<StreamDelta> {
      yield {
        type: "done" as const,
        usage: { inputTokens: 0, outputTokens: 0 },
      };
    },
    supportsToolUse: () => false,
    supportsStreaming: () => true,
    countTokens: () => 0,
    modelInfo: () => ({
      id: "none",
      name: "none",
      provider: name,
      contextWindow: 0,
      maxOutputTokens: 0,
      supportsToolUse: false,
      supportsImages: false,
      supportsStreaming: true,
    }),
    dispose: () => {},
    withModel: (_modelId: string) => createStubProvider(name),
  };
}

/**
 * Build a starter .champ/config.yaml that the user can edit. Defaults
 * are conservative — Ollama at localhost since that's the most common
 * local-first setup. Uncommented blocks show every available knob.
 */
export function generateDefaultConfigYaml(): string {
  return `# Champ configuration
# API keys: use the 'Champ: Set API Key' command (never put keys here).
# Champ auto-discovers all models from every provider listed below.
# Just add the baseUrl — Champ scans for available models automatically.

# Active provider for chat (Champ's Smart Router can override per-task).
provider: ollama

# ── Add ALL your inference backends here. ──────────────────────────
# Champ will scan each one for available models on startup.
# Models appear automatically in the model picker.
providers:
  ollama:
    baseUrl: http://localhost:11434
    model: ""    # Leave blank — Champ will discover installed models automatically
    # apiKey: your-key-here   # Set if your Ollama endpoint requires auth
                               # Sent as: Authorization: Bearer <apiKey>

  # Uncomment any provider you have running:
  llamacpp:
    baseUrl: http://localhost:8080/v1
    model: default
    # apiKey: your-key-here   # For protected llama.cpp endpoints

  # vllm:
  #   baseUrl: http://localhost:8000/v1
  #   model: meta-llama/Llama-3.1-8B
  #   apiKey: your-key-here   # For protected vLLM endpoints

  # openai-compatible:          # Any OpenAI-spec LLM service you operate
  #   baseUrl: https://your-llm-service.example.com/v1
  #   model: your-model-name
  #   apiKey: issued-by-your-service   # Identifies the user to your service

  # claude:
  #   model: claude-sonnet-4-20250514

  # openai:
  #   model: gpt-4o

# ── Smart Routing (auto-picks best model per task) ─────────────────
# routing:
#   mode: smart      # "smart" (auto) or "manual" (you pick)
#   coding: null      # override: force this model for coding
#   chat: null        # override: force this model for chat
#   completion: null  # override: force this model for ghost-text

autocomplete:
  enabled: true
  debounceMs: 300

agent:
  yoloMode: false
  defaultMode: agent
  autoFix:
    enabled: true
    maxIterations: 3

indexing:
  enabled: true
  embeddingProvider: ollama
  ignore:
    - node_modules/**
    - dist/**
    - .git/**

# Telemetry (optional — export run analytics to OTLP or JSON endpoint)
# telemetry:
#   enabled: false
#   endpoint: "http://localhost:4318/v1/traces"
#   format: "otlp"          # "otlp" | "json"
#   # userId: "team-name"
#   # headers:
#   #   Authorization: "Bearer <token>"
#   # bufferMaxEvents: 1000
#   # bufferMaxBytes: 5242880   # 5 MB
#   # timeoutMs: 5000
`;
}

/**
 * Build the list of provider+model combinations that the bottom-bar
 * model dropdown should display. Each entry under `providers:` in the
 * YAML config becomes one row, formatted as "provider: model" so the
 * webview can render it directly.
 *
 * Returns an empty list when no YAML config is available — the legacy
 * VS Code settings path doesn't enumerate providers, so the dropdown
 * is hidden in that case.
 */
export function buildAvailableModels(
  yamlConfig: ChampConfig | null,
): AvailableProviderModel[] {
  if (!yamlConfig?.providers) return [];
  const out: AvailableProviderModel[] = [];
  for (const [providerName, conf] of Object.entries(yamlConfig.providers)) {
    if (!conf) continue;
    const modelName = conf.model ?? "default";
    out.push({
      providerName,
      modelName,
      label: `${providerName}: ${modelName}`,
    });
  }
  return out;
}

/**
 * Read every .md file from the given directory and return parsed Skill objects
 * for the given source. Errors during file read or skill parsing are logged
 * but don't crash activation.
 */
export async function readSkillsFromDirectory(
  dir: string | null,
  source: "user" | "workspace",
): Promise<Skill[]> {
  if (!dir) return [];
  let entries: [string, vscode.FileType][];
  try {
    entries = await vscode.workspace.fs.readDirectory(vscode.Uri.file(dir));
  } catch {
    // Directory doesn't exist — that's fine, no skills to load.
    return [];
  }
  const loaded: Skill[] = [];
  for (const [name, type] of entries) {
    if ((type & vscode.FileType.File) === 0) continue;
    if (!name.endsWith(".md")) continue;
    const filePath = path.join(dir, name);
    try {
      const data = await vscode.workspace.fs.readFile(
        vscode.Uri.file(filePath),
      );
      const text = new TextDecoder().decode(data);
      loaded.push(SkillLoader.parseFile(text, source, filePath));
    } catch (err) {
      console.error(
        `Champ: failed to load skill from ${filePath}:`,
        err instanceof Error ? err.message : err,
      );
    }
  }
  return loaded;
}

/**
 * Build a SkillContext from the current editor state. Used by the chat
 * view to resolve {{variables}} inside skill templates.
 *
 * Best-effort: any value that can't be determined (no active editor,
 * no git repo, etc.) is left undefined and resolves to empty string in
 * the variable resolver.
 */
export function buildSkillContext(
  workspaceRoot: string,
  userInput: string,
): {
  workspaceRoot: string;
  date: string;
  selection?: string;
  currentFile?: string;
  language?: string;
  userInput: string;
  cursorLine?: number;
  branch?: string;
} {
  const editor = vscode.window.activeTextEditor;
  const date = new Date().toISOString().slice(0, 10);

  if (!editor) {
    return { workspaceRoot, date, userInput };
  }

  const doc = editor.document;
  const selection = editor.selection.isEmpty
    ? undefined
    : doc.getText(editor.selection);
  const currentFile = vscode.workspace.asRelativePath(doc.uri);
  const language = doc.languageId;
  const cursorLine = editor.selection.active.line + 1;

  return {
    workspaceRoot,
    date,
    selection,
    currentFile,
    language,
    userInput,
    cursorLine,
  };
}

/**
 * Shared provider-to-SecretStorage key mapping so extension activation,
 * `champ.setApiKey`, and onboarding share one secret storage path.
 */
export const PROVIDER_SECRET_KEY_MAP: Readonly<Record<string, string>> = {
  claude: "champ.claude.apiKey",
  openai: "champ.openai.apiKey",
  gemini: "champ.gemini.apiKey",
  "openai-compatible": "champ.openaiCompatible.apiKey",
  vllm: "champ.vllm.apiKey",
  llamacpp: "champ.llamacpp.apiKey",
};

export function secretKeyForProvider(providerId: string): string | undefined {
  return PROVIDER_SECRET_KEY_MAP[providerId];
}

export async function resolveProviderApiKeyFromSecrets(
  secrets: Pick<vscode.SecretStorage, "get">,
  providerId: string,
): Promise<string | undefined> {
  const keyName = secretKeyForProvider(providerId);
  if (!keyName) return undefined;
  return (await secrets.get(keyName)) || undefined;
}

export async function storeProviderApiKeyInSecrets(
  secrets: Pick<vscode.SecretStorage, "store">,
  providerId: string,
  apiKey: string,
): Promise<boolean> {
  const keyName = secretKeyForProvider(providerId);
  const trimmed = apiKey.trim();
  if (!keyName || !trimmed) return false;
  await secrets.store(keyName, trimmed);
  return true;
}
