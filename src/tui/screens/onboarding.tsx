import {
  formatModelFactLine,
  ONBOARDING_SECURITY_PROFILES,
  ONBOARDING_SOURCE_OPTIONS,
  OPTIONAL_ONBOARDING_TASKS,
  type DetectedLocalEndpoint,
  type OnboardingSourceKind,
  type OnboardingVerificationSnapshot,
} from "../../config/onboarding-flow";
import { catalogEntry } from "../../config/provider-catalog";
import type {
  DiscoveredModel,
  ProviderKind,
  TaskAssignment,
} from "../../config/provider-model";
import type { PermissionProfile } from "../../policy/profiles";
import { formatSetupValue, truncateWithEllipsis } from "../chrome";
import { Box, Text } from "../ink-style";
import { allowTextStyle, type Palette } from "../theme";

export type OnboardingStep = 1 | 2 | 3 | 4 | "done";

export type OnboardingStep2Focus =
  | "provider"
  | "baseUrl"
  | "apiKey"
  | "endpointName"
  | "test"
  | "next"
  | "back";

export const STEP2_FOCUS_ORDER: readonly OnboardingStep2Focus[] = [
  "provider",
  "baseUrl",
  "apiKey",
  "endpointName",
  "test",
  "next",
  "back",
] as const;

export interface OnboardingViewState {
  open: boolean;
  step: OnboardingStep;
  sourceCursor: number;
  source: OnboardingSourceKind;
  detectingLocal: boolean;
  detectedLocal: DetectedLocalEndpoint[];
  provider: ProviderKind;
  baseUrl: string;
  apiKey: string;
  endpointName: string;
  step2Focus: OnboardingStep2Focus;
  testingConnection: boolean;
  verification?: OnboardingVerificationSnapshot;
  discoveredModels: DiscoveredModel[];
  modelCursor: number;
  selectedModel: string;
  manualModel: string;
  editingManualModel: boolean;
  tasks: Partial<Record<TaskAssignment, boolean>>;
  securityCursor: number;
  securityProfile: PermissionProfile;
  enableIndexing: boolean;
  configureMcpLater: boolean;
  saving: boolean;
  savedEndpointId?: string;
  error?: string;
}

export function initialOnboardingState(): OnboardingViewState {
  const defaultProvider: ProviderKind = "ollama";
  const entry = catalogEntry(defaultProvider);
  return {
    open: false,
    step: 1,
    sourceCursor: 0,
    source: "local",
    detectingLocal: false,
    detectedLocal: [],
    provider: defaultProvider,
    baseUrl: entry.defaultBaseUrl ?? "",
    apiKey: "",
    endpointName: entry.label,
    step2Focus: "provider",
    testingConnection: false,
    discoveredModels: [],
    modelCursor: 0,
    selectedModel: entry.defaultModel ?? "",
    manualModel: "",
    editingManualModel: false,
    tasks: {},
    securityCursor: 0,
    securityProfile: "supervised",
    enableIndexing: false,
    configureMcpLater: true,
    saving: false,
  };
}

export function providersForOnboardingSource(
  source: OnboardingSourceKind,
): readonly ProviderKind[] {
  const found = ONBOARDING_SOURCE_OPTIONS.find((item) => item.kind === source);
  if (found && found.providers.length > 0) return found.providers;
  return ["ollama", "llamacpp", "vllm", "openai-compatible"];
}

function formatVerificationRow(
  label: string,
  status: string,
  tone: "ok" | "warn" | "fail" | "muted",
  palette: Palette,
): { label: string; text: string; color: string } {
  const icon =
    tone === "ok" ? "✓" : tone === "warn" ? "⚠" : tone === "fail" ? "✗" : "-";
  const color =
    tone === "ok"
      ? palette.success
      : tone === "warn"
        ? palette.warning
        : tone === "fail"
          ? palette.error
          : palette.muted;
  return { label, text: `${icon} ${status}`, color };
}

function verificationRows(
  v: OnboardingVerificationSnapshot | undefined,
  palette: Palette,
): Array<{ label: string; text: string; color: string }> {
  if (!v) {
    return [
      formatVerificationRow("Connectivity", "not run", "muted", palette),
      formatVerificationRow("Authentication", "not run", "muted", palette),
      formatVerificationRow("Model discovery", "not run", "muted", palette),
      formatVerificationRow("Inference test", "not run", "muted", palette),
      formatVerificationRow("Tool calling", "not run", "muted", palette),
    ];
  }
  const toolTone =
    v.toolCalling === "passed"
      ? "ok"
      : v.toolCalling === "unknown"
        ? "warn"
        : v.toolCalling === "skipped"
          ? "muted"
          : "fail";
  const toolLabel =
    v.toolCalling === "passed"
      ? "supported"
      : v.toolCalling === "unsupported"
        ? "not supported"
        : v.toolCalling === "skipped"
          ? "skipped (optional)"
          : v.toolCalling;
  return [
    formatVerificationRow(
      "Connectivity",
      v.connectivity,
      v.connectivity === "reachable" ? "ok" : "fail",
      palette,
    ),
    formatVerificationRow(
      "Authentication",
      v.authentication === "not_required" ? "not required" : v.authentication,
      v.authentication === "failed" ? "fail" : "ok",
      palette,
    ),
    formatVerificationRow(
      "Model discovery",
      v.discovery.status === "ok"
        ? `${v.discovery.count} model(s) found`
        : v.discovery.status === "manual"
          ? "manual entry"
          : "none",
      v.discovery.status === "ok"
        ? "ok"
        : v.discovery.status === "manual"
          ? "warn"
          : "fail",
      palette,
    ),
    formatVerificationRow(
      "Inference test",
      v.inference === "passed"
        ? "responded"
        : v.inference === "failed"
          ? "failed"
          : "not run",
      v.inference === "passed"
        ? "ok"
        : v.inference === "failed"
          ? "fail"
          : "muted",
      palette,
    ),
    formatVerificationRow("Tool calling", toolLabel, toolTone, palette),
  ];
}

export function OnboardingScreen({
  state,
  hasExisting,
  columns,
  palette,
}: {
  state: OnboardingViewState;
  hasExisting: boolean;
  columns: number;
  palette: Palette;
}) {
  const budget = Math.max(28, columns - 10);
  const sources = ONBOARDING_SOURCE_OPTIONS.filter(
    (opt) => opt.kind !== "existing" || hasExisting,
  );
  const stepTitle =
    state.step === 1
      ? "Step 1 of 4 — Inference source"
      : state.step === 2
        ? "Step 2 of 4 — Connect provider"
        : state.step === 3
          ? "Step 3 of 4 — Model selection"
          : state.step === 4
            ? "Step 4 of 4 — Security & execution"
            : "Champ is ready";

  const entry = catalogEntry(state.provider);
  const effectiveModel =
    state.editingManualModel || state.discoveredModels.length === 0
      ? state.manualModel || state.selectedModel
      : state.selectedModel;

  return (
    <Box
      flexDirection="column"
      borderStyle="round"
      borderColor={palette.accent}
      paddingX={1}
      marginTop={1}
    >
      <Text bold={allowTextStyle()} color={palette.panelTitle}>
        {truncateWithEllipsis(stepTitle, budget)}
      </Text>

      {state.step === 1 && (
        <Box flexDirection="column" marginTop={1}>
          <Text color={palette.text}>Choose where models run:</Text>
          {sources.map((opt, idx) => {
            const active = idx === state.sourceCursor;
            return (
              <Text
                key={opt.kind}
                bold={active}
                color={active ? palette.accent : palette.muted}
              >
                {truncateWithEllipsis(
                  `${active ? "●" : "○"} ${opt.label} — ${opt.description}`,
                  budget,
                )}
              </Text>
            );
          })}
          {state.detectingLocal && (
            <Text color={palette.accent}>Checking known localhost ports…</Text>
          )}
          {state.detectedLocal.length > 0 && (
            <Box flexDirection="column" marginTop={1}>
              <Text color={palette.success}>
                Detected local endpoints (press 1-{state.detectedLocal.length}{" "}
                to use):
              </Text>
              {state.detectedLocal.map((ep, idx) => (
                <Text key={ep.baseUrl} color={palette.text}>
                  {truncateWithEllipsis(
                    `  ${idx + 1}. ${ep.baseUrl} (${ep.label}, ${ep.models.length} models)`,
                    budget,
                  )}
                </Text>
              ))}
            </Box>
          )}
          <Text color={palette.muted}>
            {truncateWithEllipsis(
              "↑↓ select · D detect local · Enter continue · Esc cancel",
              budget,
            )}
          </Text>
        </Box>
      )}

      {state.step === 2 && (
        <Box flexDirection="column" marginTop={1}>
          <Text
            bold={state.step2Focus === "provider"}
            color={
              state.step2Focus === "provider" ? palette.accent : palette.text
            }
          >
            {`${state.step2Focus === "provider" ? "▸" : " "} Provider: ${entry.label} (${state.provider})  [←→ switch]`}
          </Text>
          <Text
            bold={state.step2Focus === "baseUrl"}
            color={
              state.step2Focus === "baseUrl" ? palette.accent : palette.text
            }
          >
            {truncateWithEllipsis(
              `${state.step2Focus === "baseUrl" ? "▸" : " "} Endpoint: ${state.baseUrl || "(default)"}${state.step2Focus === "baseUrl" ? "▌" : ""}`,
              budget,
            )}
          </Text>
          <Text
            bold={state.step2Focus === "apiKey"}
            color={
              state.step2Focus === "apiKey" ? palette.accent : palette.text
            }
          >
            {`${state.step2Focus === "apiKey" ? "▸" : " "} API key:  ${
              state.apiKey
                ? formatSetupValue("apiKey", state.apiKey)
                : entry.auth === "required"
                  ? "(required — type securely)"
                  : "(optional)"
            }${state.step2Focus === "apiKey" ? "▌" : ""}`}
          </Text>
          <Text
            bold={state.step2Focus === "endpointName"}
            color={
              state.step2Focus === "endpointName"
                ? palette.accent
                : palette.text
            }
          >
            {truncateWithEllipsis(
              `${state.step2Focus === "endpointName" ? "▸" : " "} Name:     ${state.endpointName}${state.step2Focus === "endpointName" ? "▌" : ""}`,
              budget,
            )}
          </Text>

          <Box marginTop={1}>
            <Text
              bold={state.step2Focus === "test"}
              color={
                state.step2Focus === "test" ? palette.accent : palette.text
              }
            >
              {state.testingConnection
                ? "[Testing connection…]"
                : state.step2Focus === "test"
                  ? "▸ [Test connection]"
                  : "  [Test connection]"}
            </Text>
            <Text
              bold={state.step2Focus === "next"}
              color={
                state.step2Focus === "next" ? palette.accent : palette.text
              }
            >
              {state.step2Focus === "next"
                ? "  ▸ [Continue]"
                : "    [Continue]"}
            </Text>
            <Text
              bold={state.step2Focus === "back"}
              color={
                state.step2Focus === "back" ? palette.accent : palette.muted
              }
            >
              {state.step2Focus === "back" ? "  ▸ [Back]" : "    [Back]"}
            </Text>
          </Box>

          <Box flexDirection="column" marginTop={1}>
            <Text color={palette.muted}>Results (separate):</Text>
            {verificationRows(state.verification, palette).map((row) => (
              <Text key={row.label} color={row.color}>
                {truncateWithEllipsis(
                  `  ${row.label.padEnd(17)} ${row.text}`,
                  budget,
                )}
              </Text>
            ))}
          </Box>
          <Text color={palette.muted}>
            {truncateWithEllipsis(
              "↑↓/Tab field · ^T test connection · Enter activate · Esc cancel",
              budget,
            )}
          </Text>
        </Box>
      )}

      {state.step === 3 && (
        <Box flexDirection="column" marginTop={1}>
          <Text color={palette.text}>Coding model (required):</Text>
          {state.discoveredModels.length > 0 && !state.editingManualModel ? (
            state.discoveredModels.slice(0, 8).map((model, idx) => {
              const active = idx === state.modelCursor;
              return (
                <Box key={model.id} flexDirection="column">
                  <Text
                    bold={active}
                    color={active ? palette.accent : palette.text}
                  >
                    {truncateWithEllipsis(
                      `${active ? "●" : "○"} ${model.id}`,
                      budget,
                    )}
                  </Text>
                  <Text color={palette.muted}>
                    {truncateWithEllipsis(
                      `  ${formatModelFactLine(model, entry.label)}`,
                      budget,
                    )}
                  </Text>
                </Box>
              );
            })
          ) : (
            <Text color={palette.accent}>
              {`Model ID: ${state.manualModel || "(type model id)"}▌`}
            </Text>
          )}
          <Box flexDirection="column" marginTop={1}>
            <Text color={palette.muted}>Optional task assignments:</Text>
            <Text color={palette.text}>
              {OPTIONAL_ONBOARDING_TASKS.map(
                (task) => `[${state.tasks[task] ? "x" : " "}] ${task}`,
              ).join("   ")}
            </Text>
          </Box>
          <Text color={palette.muted}>
            {truncateWithEllipsis(
              state.editingManualModel
                ? "Type model id · Enter continue · Esc back to list"
                : "↑↓ select · M manual model · C/E/P toggle tasks · Enter continue · B back",
              budget,
            )}
          </Text>
        </Box>
      )}

      {state.step === 4 && (
        <Box flexDirection="column" marginTop={1}>
          <Text color={palette.text}>Default permission profile:</Text>
          {ONBOARDING_SECURITY_PROFILES.map((opt, idx) => {
            const active = idx === state.securityCursor;
            return (
              <Text
                key={opt.profile}
                bold={active}
                color={active ? palette.accent : palette.text}
              >
                {truncateWithEllipsis(
                  `${active ? "●" : "○"} ${opt.label} — ${opt.description}`,
                  budget,
                )}
              </Text>
            );
          })}
          <Box flexDirection="column" marginTop={1}>
            <Text color={palette.muted}>Optional:</Text>
            <Text color={palette.text}>
              {`[${state.enableIndexing ? "x" : " "}] Enable semantic indexing now  (press I)`}
            </Text>
            <Text color={palette.text}>
              {`[${state.configureMcpLater ? "x" : " "}] Configure MCP integrations later  (press M)`}
            </Text>
          </Box>
          <Text color={palette.muted}>
            {truncateWithEllipsis(
              state.saving
                ? "Saving onboarding configuration…"
                : "↑↓ profile · I indexing · M MCP · Enter finish · B back",
              budget,
            )}
          </Text>
        </Box>
      )}

      {state.step === "done" && (
        <Box flexDirection="column" marginTop={1}>
          <Text
            color={
              state.verification?.readiness === "not_ready"
                ? palette.warning
                : palette.success
            }
          >
            {`✓ Provider saved (${state.endpointName}${state.savedEndpointId ? ` · ${state.savedEndpointId}` : ""})`}
          </Text>
          <Text color={palette.success}>
            {`✓ Model selected: ${effectiveModel || "(none)"}`}
          </Text>
          <Text
            color={
              state.verification?.inference === "passed"
                ? palette.success
                : state.verification?.inference === "failed"
                  ? palette.error
                  : palette.warning
            }
          >
            {state.verification?.inference === "passed"
              ? "✓ Inference test passed"
              : state.verification?.inference === "failed"
                ? "✗ Inference test failed"
                : "⚠ Inference test not run"}
          </Text>
          <Text color={palette.success}>
            {`✓ Permission profile: ${state.securityProfile}`}
          </Text>
          <Text color={palette.accent}>
            [1] Start chat [2] Open Models [3] Open Settings
          </Text>
        </Box>
      )}

      {state.error && (
        <Text color={palette.error}>
          {truncateWithEllipsis(state.error, budget)}
        </Text>
      )}
    </Box>
  );
}
