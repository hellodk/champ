/**
 * Boundary between the Ink UI and the headless Champ runtime.
 *
 * The TUI never imports the CLI entry point. The CLI builds the agent once and
 * hands this adapter across, so both frontends share providers, tools, rules,
 * sessions, policies and turn execution.
 */
import type {
  DiscoveredModel,
  ProviderKind,
  TaskAssignment,
} from "../config/provider-model";
import type {
  DetectedLocalEndpoint,
  OnboardingVerificationSnapshot,
} from "../config/onboarding-flow";
import type { PermissionProfile } from "../policy/profiles";
import type { CommandSuggestion } from "../cli/commands";
import type { ToolPreview } from "../tools/types";
import type { TuiSelection } from "./endpoints";
import type { TranscriptDisplayConfig, TranscriptVerbosity } from "./activity";
import type { ContextSnapshot, UsageRecord } from "./insights";
import type { McpServerStatus } from "./mcp";
import type { PlanStepInput } from "./plan";
import type { RecoverySnapshot } from "./recovery";
import type { ThemeName } from "./theme";
import type {
  ChatRole,
  EndpointSummary,
  TranscriptTurn,
  TuiReviewSummary,
  TuiScreen,
} from "./state";

export type { TuiReviewSummary };
import type {
  ToolRecord,
  ToolResultEvent,
  ToolStartEvent,
} from "./tool-events";
import type { MetricsCollector } from "../observability/metrics-collector";
import type { AgentAnalytics } from "../observability/agent-analytics";
import type { OperationalStatusSnapshot } from "../observability/operational-status";

export interface TuiHeader {
  version: string;
  model: string;
  workspace: string;
  sessionId?: string;
  routingMode?: string;
  mode?: string;
  operationalStatus?: OperationalStatusSnapshot;
}

export interface TuiTurnSummary {
  tools: number;
  inputTokens: number;
  outputTokens: number;
  cachedInputTokens?: number;
  reasoningTokens?: number;
  durationMs?: number;
  toolDurationMs?: number;
  firstTokenMs?: number;
  model?: string;
  provider?: string;
  costUsd?: number | null;
  costKnown?: boolean;
  costSource?: "local" | "table" | "unknown";
  pricingVersion?: string;
  contextUsed?: number;
  contextWindow?: number;
  contextRemaining?: number;
  contextPercent?: number;
  retries?: number;
  fallbacks?: number;
  compactions?: number;
}

export interface TuiTurnEvents {
  onText?: (chunk: string) => void;
  onReasoning?: (chunk: string) => void;
  onTool?: (name: string, args: string) => void;
  onToolResult?: (name: string, output: string, success: boolean) => void;
  onError?: (message: string) => void;
  onDone?: (summary: TuiTurnSummary) => void;
  /** Structured events retain what the summary callbacks discard. */
  onToolEvent?: (event: ToolStartEvent) => void;
  onToolResultEvent?: (event: ToolResultEvent) => void;
  onPlan?: (steps: PlanStepInput[]) => void;
  onUsage?: (record: UsageRecord) => void;
  onContext?: (snapshot: ContextSnapshot) => void;
  onOperationalStatus?: (
    patch: Partial<{
      [K in keyof OperationalStatusSnapshot]: Partial<
        OperationalStatusSnapshot[K]
      >;
    }>,
  ) => void;
}

export interface TuiTurnResult {
  text: string;
  error?: string;
  aborted: boolean;
}

export interface TuiResumedSession {
  summary: string;
  messages: Array<{ role: ChatRole; text: string }>;
  /** Optional structured turns reconstructed from SessionLog history. */
  turns?: TranscriptTurn[];
  toolRecords?: Record<string, ToolRecord>;
}

export interface TuiAddEndpointInput {
  name: string;
  provider: string;
  baseUrl?: string;
  credentialId?: string;
  apiKey?: string;
  model?: string;
}

export interface TuiDoctorReport {
  healthy: boolean;
  lines: string[];
}

export interface TuiSessionSummary {
  id: string;
  label: string;
  updatedAt: string;
  preview?: string;
}

export interface TuiTeamRunSummary {
  runId: string;
  teamName: string;
  status: string;
  totalTokens: number;
  agents: Array<{
    id: string;
    name: string;
    status: string;
    model?: string;
    tokenCount: number;
    currentTool?: string;
    worktreeDiff?: string;
  }>;
  worktreeDiffs?: Record<string, string>;
}

export interface TuiConfigEntry {
  key: string;
  value: string;
  description: string;
}

export interface TuiRuntime {
  header: TuiHeader;
  initialEndpoints: EndpointSummary[];
  /** Endpoint/model resolved from the registry assignment before rendering. */
  initialSelection?: TuiSelection;
  initialScreen?: TuiScreen;
  /** Palette forced by `--theme`; otherwise auto-detected in the TUI. */
  theme?: ThemeName;
  /** Transcript presentation defaults loaded from `~/.champ/config.yaml`. */
  transcriptConfig?: Partial<TranscriptDisplayConfig>;
  /** Optional callback to persist verbosity changes if desired. */
  onVerbosityChange?: (verbosity: TranscriptVerbosity) => void | Promise<void>;
  /** Run a turn (or slash/skill command) through the shared agent runtime. */
  submit(
    text: string,
    events: TuiTurnEvents,
    requestApproval: (
      description: string,
      preview?: ToolPreview,
    ) => Promise<boolean>,
  ): Promise<TuiTurnResult>;
  /** Abort the active turn, if any. */
  abort(): void;
  refreshEndpoints(): Promise<EndpointSummary[]>;
  addEndpoint(input: TuiAddEndpointInput): Promise<string>;
  updateEndpoint(
    endpointId: string,
    input: TuiAddEndpointInput,
  ): Promise<string>;
  selectModel(endpointId: string, model: string): Promise<string>;
  listPools?(): Promise<
    Array<{ id: string; name: string; endpointIds: string[] }>
  >;
  addPool?(name: string, endpointIds: string[]): Promise<string>;
  selectPoolScope?(poolId: string): Promise<string>;
  testEndpoint(endpointId: string): Promise<string>;
  validate(): Promise<string[]>;
  doctor(): Promise<TuiDoctorReport>;
  exportRedacted(): Promise<string>;
  /** Handle a defined slash command; returns null when it is not one of ours. */
  command?(text: string): Promise<string | null>;
  listSessions?(): Promise<TuiSessionSummary[]>;
  resumeSession?(id: string): Promise<TuiResumedSession>;
  listReviews?(): Promise<TuiReviewSummary[]>;
  acceptReview?(id: string, options?: { force?: boolean }): Promise<string>;
  rejectReview?(id: string, options?: { force?: boolean }): Promise<string>;
  dismissReview?(id: string): Promise<string>;
  listConfig?(): Promise<TuiConfigEntry[]>;
  setConfig?(key: string, value: string): Promise<string>;
  editConfig?(): Promise<string>;
  /** Open the prompt in $EDITOR and return the edited text. */
  openExternalEditor?(text: string): Promise<string | null>;
  listCommands?(): Promise<CommandSuggestion[]>;
  renameSession?(id: string, label: string): Promise<string>;
  forkSession?(id: string, label: string): Promise<string>;
  deleteSession?(id: string): Promise<string>;
  listMcpServers?(): Promise<McpServerStatus[]>;
  restartMcpServer?(name: string): Promise<string>;
  disconnectMcpServer?(name: string): Promise<string>;
  listMcpTools?(name: string): Promise<string[]>;
  listTeamRuns?(): Promise<TuiTeamRunSummary[]>;
  listCheckpoints?(): Promise<RecoverySnapshot[]>;
  rewindTo?(checkpointId: string): Promise<string>;
  getContext?(): Promise<ContextSnapshot>;
  listUsage?(): Promise<UsageRecord[]>;
  listPlan?(): Promise<PlanStepInput[]>;
  /** Allow the current tool (or command) for the remainder of the session. */
  allowToolForSession?(preview?: ToolPreview, description?: string): void;
  /** List workspace-relative files for `@` fuzzy autocomplete. */
  listWorkspaceFiles?(): Promise<string[]>;
  getMetrics?(): MetricsCollector | undefined;
  getAnalytics?(): AgentAnalytics | null | undefined;
  /** Optional 4-step onboarding helpers shared with CLI setup. */
  detectLocalEndpoints?(): Promise<DetectedLocalEndpoint[]>;
  verifyOnboardingConnection?(input: {
    provider: ProviderKind;
    baseUrl: string;
    apiKey?: string;
    model?: string;
    runToolProbe?: boolean;
  }): Promise<{
    verification: OnboardingVerificationSnapshot;
    models: DiscoveredModel[];
  }>;
  completeOnboarding?(input: {
    name: string;
    provider: ProviderKind;
    baseUrl?: string;
    apiKey?: string;
    model: string;
    tasks: TaskAssignment[];
    permissionProfile: PermissionProfile;
    enableIndexing: boolean;
  }): Promise<{ endpointId?: string; message: string }>;
  exit(): void;
}
