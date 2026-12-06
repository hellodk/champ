/**
 * Full-screen Champ TUI built with Ink.
 *
 * Layout and interaction follow the shape of a modern agent terminal: fixed
 * header, tab strip, a large content pane and a persistent prompt. The CLI
 * supplies a `TuiRuntime` adapter so this component contains no provider,
 * filesystem or session logic.
 */
import {
  useCallback,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { render, useApp, useInput } from "ink";
import { Box, Text } from "./ink-style";
import {
  initialTuiState,
  latestActivityGroupId,
  PRIMARY_GROUPS,
  primaryGroupFor,
  tuiReducer,
  type EndpointSummary,
  type TuiReviewSummary,
  type TuiScreen,
  type TuiSessionSummary,
} from "./state";
import {
  formatCompactTokens,
  isTranscriptVerbosity,
  nextVerbosity,
  shortModelName,
  type TranscriptVerbosity,
} from "./activity";
import {
  getTuiDiagnosticsLogs,
  installTuiConsoleInterceptor,
  subscribeTuiDiagnosticsLogs,
  type TuiDiagnosticLogEntry,
} from "./console-bridge";
import {
  buildTurnTranscriptLines,
  computeTranscriptViewportLines,
  type TurnTranscriptLine,
} from "./transcript";
import {
  isLeftButton,
  isWheelButton,
  parseTuiMouseEvents,
  wheelDelta,
} from "./mouse-selection";
import {
  extractSelection,
  positionFromScreen,
  splitLineSelection,
  type TextSelection,
} from "./selection";
import { isCopyShortcut, writeToClipboard } from "./clipboard";
import { shouldSubmitOnEnter } from "./composer";
import {
  contextBudget,
  formatIstTimestamp,
  usageLine,
  usageTotals,
} from "./insights";
import { mcpSummary } from "./mcp";
import {
  buildPaletteActions,
  filterPaletteActions,
  formatPaletteCommandInput,
} from "./palette";
import { planProgress, type PlanStepInput } from "./plan";
import { canRedo, canUndo, type RecoverySnapshot } from "./recovery";
import { sessionLineage } from "./session-ops";
import { toolDetailLines } from "./tool-events";
import type { ToolPreview } from "../tools/types";
import type { TuiConfigEntry, TuiRuntime, TuiTeamRunSummary } from "./runtime";
import type { OperationalStatusSnapshot } from "../observability/operational-status";
import { dedupeEndpointSummaries, resolveTuiSelection } from "./endpoints";
import { filterSessions } from "../session/search";
import { filterModels, modelLabel } from "./model-picker";
import {
  detectTheme,
  paletteFor,
  resolveRuntimeTheme,
  themeEnvForRuntime,
  type Palette,
  type ThemeName,
} from "./theme";
import {
  approvalDecision,
  approvalHintForPolicy,
  formatHeaderLine,
  formatResponsiveFooter,
  formatSetupValue,
  layoutBreakpoint,
  layoutTabs,
} from "./chrome";
import { ApprovalPanel } from "./screens/approval";
import { ChatComposer, chatHint, chatPlaceholder } from "./screens/chat";
import {
  initialOnboardingState,
  OnboardingScreen,
  providersForOnboardingSource,
  STEP2_FOCUS_ORDER,
  type OnboardingViewState,
} from "./screens/onboarding";
import {
  getVisibleSettings,
  SETTINGS_FILTER_TABS,
  SettingsScreen,
  type InlineSettingEdit,
  type SettingsCategoryFilter,
} from "./screens/settings";
import {
  getSettingControl,
  getSettingDefinition,
  validateSettingInput,
} from "../config/settings-registry";
import {
  ONBOARDING_SECURITY_PROFILES,
  ONBOARDING_SOURCE_OPTIONS,
} from "../config/onboarding-flow";
import { catalogEntry } from "../config/provider-catalog";
import type { ProviderKind, TaskAssignment } from "../config/provider-model";
import {
  canonicalChatCommand,
  CHAT_COMMAND_HELP,
  commandSuggestions,
} from "../cli/commands";
import { CONFIG_KEYS } from "../cli/config-editor";
import {
  cursorSegments,
  deleteAtCursor,
  deleteBeforeCursor,
  insertAtCursor,
  moveCursor,
  type CursorField,
} from "./text-edit";

// Ink 3 strips the ESC from cursor keys, so Home/End arrive as "[H"/"[F"
// (or their application-mode forms) with key.meta set.
function isHomeKey(input: string): boolean {
  return input === "[H" || input === "OH";
}
function isEndKey(input: string): boolean {
  return input === "[F" || input === "OF";
}

const SCREENS: Array<{ id: TuiScreen; label: string }> = [
  { id: "chat", label: "Chat" },
  { id: "sessions", label: "Sessions" },
  { id: "review", label: "Review" },
  { id: "tasks", label: "Agents" },
  { id: "plan", label: "Plan" },
  { id: "context", label: "Context" },
  { id: "usage", label: "Usage" },
  { id: "providers", label: "Models" },
  { id: "config", label: "Settings" },
  { id: "mcp", label: "MCP" },
  { id: "help", label: "Help" },
];

const SCREEN_LABELS: Record<TuiScreen, string> = {
  chat: "Chat",
  providers: "Models",
  config: "Settings",
  help: "Help",
  sessions: "Sessions",
  review: "Review",
  tasks: "Agents",
  plan: "Plan",
  context: "Context",
  usage: "Usage",
  mcp: "MCP",
};

function renderMarkdownSegments(
  line: TurnTranscriptLine,
  palette: Palette,
): ReactNode {
  const segments = line.segments ?? [{ text: line.text }];
  return segments.map((segment, index) => (
    <Text
      key={index}
      bold={segment.bold}
      italic={segment.italic}
      underline={segment.link}
      inverse={segment.code || segment.highlight !== undefined}
      color={
        segment.code
          ? palette.highlight
          : highlightColor(segment.highlight, palette)
      }
    >
      {segment.text}
    </Text>
  ));
}

/** Plain text as painted for a transcript line, used for selection offsets. */
function lineDisplayText(line: TurnTranscriptLine): string {
  const body =
    line.segments?.map((segment) => segment.text).join("") ?? line.text;
  switch (line.kind) {
    case "spacer":
      return " ";
    case "user_prompt":
      return `┃ ${body}`;
    case "user_continuation":
      return `┃ ${body}`;
    case "assistant_first":
      return `  ${body}`;
    case "activity_running":
      return `  ⠋ ${body}${line.meta ? `  ${line.meta}` : ""}`;
    case "activity_summary":
      return `  ${line.expanded ? "▾" : "+"} ${body}${line.meta ? `  ${line.meta}` : ""}`;
    case "activity_highlight":
      return `    ${body}`;
    case "activity_item":
      return `    ${body}${line.meta ? ` (${line.meta})` : ""}`;
    case "activity_detail":
    case "reasoning":
      return `      ${body}`;
    case "turn_footer":
      return `  Agent · ${body}`;
    case "error":
    case "notice":
    default:
      return line.kind === "error" ? `  ! ${body}` : `  ${body}`;
  }
}

function renderTurnLine(
  line: TurnTranscriptLine,
  palette: Palette,
  span?: ReturnType<typeof splitLineSelection>,
): ReactNode {
  if (span) {
    return (
      <Text key={line.id}>
        {span.before}
        <Text inverse>{span.selected}</Text>
        {span.after}
      </Text>
    );
  }
  const errorStatus = line.status === "failed" || line.status === "interrupted";
  switch (line.kind) {
    case "spacer":
      return <Text key={line.id}> </Text>;
    case "user_prompt":
      return (
        <Text key={line.id}>
          <Text bold color={palette.accent}>
            {"┃ "}
          </Text>
          <Text bold color={palette.text}>
            {line.text}
          </Text>
        </Text>
      );
    case "user_continuation":
      return (
        <Text key={line.id}>
          <Text bold color={palette.accent}>
            {"┃ "}
          </Text>
          <Text color={palette.text}>{line.text}</Text>
        </Text>
      );
    case "assistant_first":
      return (
        <Text key={line.id} color={palette.text}>
          {"  "}
          {renderMarkdownSegments(line, palette)}
        </Text>
      );
    case "activity_running":
      return (
        <Text key={line.id} color={palette.warning}>
          {`  ⠋ ${line.text}`}
          {line.meta ? (
            <Text color={palette.muted}>{`  ${line.meta}`}</Text>
          ) : null}
        </Text>
      );
    case "activity_summary":
      return (
        <Text key={line.id} color={errorStatus ? palette.error : palette.muted}>
          {`  ${line.expanded ? "▾" : "+"} ${line.text}`}
          {line.meta ? (
            <Text color={palette.muted}>{`  ${line.meta}`}</Text>
          ) : null}
        </Text>
      );
    case "activity_highlight":
      return (
        <Text
          key={line.id}
          bold
          color={errorStatus ? palette.error : palette.success}
        >
          {`    ${line.text}`}
        </Text>
      );
    case "activity_item":
      return (
        <Text
          key={line.id}
          color={
            errorStatus
              ? palette.error
              : line.status === "running" || line.status === "interrupted"
                ? palette.warning
                : palette.text
          }
        >
          {`    ${line.text}`}
          {line.meta ? (
            <Text color={palette.muted}>{` (${line.meta})`}</Text>
          ) : null}
        </Text>
      );
    case "activity_detail":
      return (
        <Text key={line.id} color={errorStatus ? palette.error : palette.muted}>
          {`      ${line.text}`}
        </Text>
      );
    case "reasoning":
      return (
        <Text key={line.id} italic color={palette.muted}>
          {`      ${line.text}`}
        </Text>
      );
    case "turn_footer":
      return (
        <Text key={line.id}>
          {"  "}
          <Text bold color={palette.accent}>
            {"Agent"}
          </Text>
          <Text color={palette.muted}>{` · ${line.text}`}</Text>
        </Text>
      );
    case "error":
      return (
        <Text key={line.id} bold color={palette.error}>
          {`  ! ${line.text}`}
        </Text>
      );
    case "notice":
      return (
        <Text key={line.id} color={palette.muted}>
          {`  ${line.text}`}
        </Text>
      );
    default:
      return (
        <Text
          key={line.id}
          bold={line.kind === "heading"}
          color={line.kind === "code" ? palette.muted : palette.text}
        >
          {"  "}
          {renderMarkdownSegments(line, palette)}
        </Text>
      );
  }
}

function highlightColor(name: string | undefined, palette: Palette): string {
  switch (name) {
    case "keyword":
    case "selector-tag":
    case "built_in":
      return palette.highlight;
    case "string":
    case "attr":
      return palette.success;
    case "number":
    case "literal":
      return palette.warning;
    case "comment":
      return palette.muted;
    case "title":
    case "function":
      return palette.accent;
    default:
      return palette.text;
  }
}

const SETUP_FIELDS = [
  "name",
  "provider",
  "baseUrl",
  "credentialId",
  "apiKey",
  "model",
] as const;

type SetupField = (typeof SETUP_FIELDS)[number];

/** Async state resolved by runTui before the first paint. */
interface TuiBootState {
  theme: ThemeName;
  endpoints: EndpointSummary[];
}

/** Shared frame geometry capture, installed before Ink renders. */
interface TuiFrameCapture {
  rows: string[];
}

interface ApprovalRequest {
  description: string;
  preview?: ToolPreview;
  resolve: (approved: boolean) => void;
}

function truncate(text: string, width: number): string {
  const flat = text.replace(/\s+/g, " ").trim();
  return flat.length <= width ? flat : `${flat.slice(0, width - 1)}…`;
}

function formatTaskElapsed(
  startedAt?: string,
  finishedAt?: string,
): string | null {
  if (!startedAt) return null;
  const start = Date.parse(startedAt);
  if (!Number.isFinite(start)) return null;
  const end = finishedAt ? Date.parse(finishedAt) : Date.now();
  if (!Number.isFinite(end)) return null;
  const seconds = Math.max(0, Math.round((end - start) / 1000));
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  const rem = seconds % 60;
  return rem > 0 ? `${minutes}m ${rem}s` : `${minutes}m`;
}

function sanitizePaste(text: string): string {
  return text.replace(/[\x00-\x08\x0B-\x1F\x7F]/g, "").replace(/\r?\n/g, " ");
}

const ANSI_STYLE = /\x1b\[[0-9;?]*[ -/]*[@-~]/g;

/**
 * Locate the transcript content origin in the last painted frame.
 */
function transcriptGeometry(rows: string[]): {
  startRow: number;
  startColumn: number;
} | null {
  const plainRows = rows.map((row) => row.replace(ANSI_STYLE, ""));
  const title = plainRows.findIndex((row) => row.includes("│ Session"));
  if (title >= 0) {
    const border = plainRows[title]?.indexOf("│") ?? -1;
    return { startRow: title + 2, startColumn: border >= 0 ? border + 3 : 3 };
  }
  const tabIdx = plainRows.findIndex((row) => row.includes("1 Chat"));
  if (tabIdx < 0) {
    // test/minimal fallback: header + tabs = 2 rows, content starts at row 3, col 3 (paddingX+1)
    return { startRow: 3, startColumn: 3 };
  }
  // transcript box starts right after tab row; paddingX=1 => content at column 3
  return { startRow: tabIdx + 2, startColumn: 3 };
}

/**
 * Parse SGR (`\x1b[<btn;col;rowM`) or X10 (`\x1b[M<btn><col><row>`) mouse
 * wheel escape sequences after Ink strips the leading ESC and sets `meta`.
 * Returns a line scroll delta (negative = scroll up, positive = scroll down),
 * `0` for non-wheel mouse events that should be ignored, or `null` if not a
 * mouse sequence.
 */
export function parseMouseScrollDelta(
  input: string,
  meta: boolean,
): number | null {
  const events = parseTuiMouseEvents(input, meta);
  if (!events) return null;
  let delta = 0;
  for (const event of events) {
    if (isWheelButton(event.button)) delta += wheelDelta(event.button);
  }
  return delta;
}

function Panel({
  title,
  children,
  flexGrow = 1,
  palette,
}: {
  title: string;
  children: ReactNode;
  flexGrow?: number;
  palette: Palette;
}) {
  return (
    <Box
      flexDirection="column"
      borderStyle="round"
      borderColor={palette.border}
      paddingX={1}
      flexGrow={flexGrow}
      minHeight={6}
    >
      <Text bold color={palette.panelTitle}>
        {title}
      </Text>
      {children}
    </Box>
  );
}

function formatModeBadge(mode: string): string {
  const trimmed = mode.trim();
  if (!trimmed) return "Agent";
  return trimmed.charAt(0).toUpperCase() + trimmed.slice(1).toLowerCase();
}

export function App({
  runtime,
  boot,
  frameCapture,
}: {
  runtime: TuiRuntime;
  boot?: TuiBootState;
  frameCapture?: TuiFrameCapture;
}) {
  const { exit } = useApp();
  const [state, dispatch] = useReducer(tuiReducer, undefined, () => {
    const endpoints = dedupeEndpointSummaries(
      boot?.endpoints ?? runtime.initialEndpoints,
      runtime.initialSelection?.endpointId,
    );
    const selection = resolveTuiSelection(
      endpoints,
      runtime.initialSelection?.endpointId,
      runtime.initialSelection?.model
        ? runtime.initialSelection
        : { ...runtime.initialSelection, model: runtime.header.model },
    );
    const staleStatus = selection.stale
      ? `⚠ Assigned model missing: ${selection.model}. Press U to re-pick.`
      : undefined;
    return {
      ...initialTuiState({
        workspace: runtime.header.workspace,
        model: selection.model || runtime.header.model,
        endpoints,
        selectedEndpointId: selection.endpointId,
        selectedModel: selection.model,
        transcriptConfig: runtime.transcriptConfig,
        operationalStatus: runtime.header.operationalStatus,
        status:
          staleStatus ??
          (endpoints.length === 0
            ? "No endpoints configured — press A to add one"
            : "Ready"),
      }),
      screen: runtime.initialScreen ?? "chat",
    };
  });

  const [detailsOpen, setDetailsOpen] = useState(false);
  const [diagLogs, setDiagLogs] = useState<readonly TuiDiagnosticLogEntry[]>(
    () => getTuiDiagnosticsLogs(),
  );
  useEffect(() => {
    return subscribeTuiDiagnosticsLogs(() => {
      setDiagLogs([...getTuiDiagnosticsLogs()]);
    });
  }, []);

  const [termSize, setTermSize] = useState(() => ({
    columns: process.stdout.columns ?? 80,
    rows: process.stdout.rows,
  }));
  useEffect(() => {
    if (!process.stdout.isTTY) return;
    const onResize = () =>
      setTermSize({
        columns: process.stdout.columns ?? 80,
        rows: process.stdout.rows,
      });
    process.stdout.on("resize", onResize);
    return () => {
      process.stdout.off("resize", onResize);
    };
  }, []);

  // Frame geometry is captured by runTui before the first render, so the
  // initial paint is already usable for mouse hit-testing without a nudge.
  const frameRowsRef = useRef<string[]>(frameCapture?.rows ?? []);
  frameRowsRef.current = frameCapture?.rows ?? frameRowsRef.current;

  const transcriptWidth = Math.max(20, termSize.columns - 6);
  const viewportLines = computeTranscriptViewportLines(termSize.rows);
  const expandedGroupsSet = useMemo(
    () => new Set(state.expandedActivityGroups),
    [state.expandedActivityGroups],
  );
  const transcriptLines = useMemo(
    () =>
      buildTurnTranscriptLines(state.turns, {
        width: transcriptWidth,
        config: state.transcriptConfig,
        expandedGroups: expandedGroupsSet,
        toolRecords: state.toolRecords,
      }),
    [
      state.turns,
      transcriptWidth,
      state.transcriptConfig,
      expandedGroupsSet,
      state.toolRecords,
    ],
  );
  // Mouse reports arrive through useInput, whose handler is recreated on every
  // render. Refs keep fast drag bursts consistent even before React repaints.
  const transcriptTextRef = useRef<string[]>([]);
  transcriptTextRef.current = transcriptLines.map(lineDisplayText);
  const transcriptViewRef = useRef({ firstLineIndex: 0, visibleCount: 0 });
  const previousLineCount = useRef(transcriptLines.length);
  useEffect(() => {
    const addedLines = Math.max(
      0,
      transcriptLines.length - previousLineCount.current,
    );
    previousLineCount.current = transcriptLines.length;
    if (
      addedLines > 0 ||
      state.totalLines !== transcriptLines.length ||
      state.viewportLines !== viewportLines
    ) {
      dispatch({
        type: "transcript/metrics",
        totalLines: transcriptLines.length,
        viewportLines,
        addedLines,
      });
    }
  }, [transcriptLines, state.totalLines, state.viewportLines, viewportLines]);
  const [approval, setApproval] = useState<ApprovalRequest | null>(null);
  const [activeMode, setActiveMode] = useState<string>(
    () => runtime.header.mode ?? "agent",
  );
  const [setupField, setSetupField] = useState<SetupField>("name");
  const [doctorLines, setDoctorLines] = useState<string[]>([]);
  const [completionIndex, setCompletionIndex] = useState(0);
  const [advancedHelp, setAdvancedHelp] = useState(false);
  const [selection, setSelectionState] = useState<TextSelection | null>(null);
  const selectionRef = useRef<TextSelection | null>(null);
  const setSelection = useCallback((next: TextSelection | null) => {
    selectionRef.current = next;
    setSelectionState(next);
  }, []);
  const [editingEndpointId, setEditingEndpointId] = useState<string | null>(
    null,
  );
  const [theme, setTheme] = useState<ThemeName>(
    () => boot?.theme ?? resolveRuntimeTheme(runtime),
  );
  const [modelPicker, setModelPicker] = useState<{
    open: boolean;
    endpointId: string;
    filter: string;
    cursor: number;
  }>({ open: false, endpointId: "", filter: "", cursor: 0 });
  const [inlineEdit, setInlineEdit] = useState<InlineSettingEdit | null>(null);
  const [setupCursor, setSetupCursor] = useState(0);
  const inlineEditSegments = cursorSegments(
    inlineEdit?.value ?? "",
    inlineEdit?.cursor ?? 0,
  );
  const [settingsCursor, setSettingsCursor] = useState(0);
  const [settingsSearch, setSettingsSearch] = useState<{
    active: boolean;
    query: string;
  }>({ active: false, query: "" });
  const [settingsAdvanced, setSettingsAdvanced] = useState(false);
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(false);
  const [modelDetailsInspect, setModelDetailsInspect] = useState(false);
  const [configEntries, setConfigEntries] = useState<TuiConfigEntry[]>([]);
  const [sessionPrompt, setSessionPrompt] = useState<{
    kind: "rename" | "fork";
    value: string;
  } | null>(null);
  const [onboarding, setOnboarding] = useState<OnboardingViewState>(() =>
    initialOnboardingState(),
  );
  const [settingsCategory, setSettingsCategory] =
    useState<SettingsCategoryFilter>("General");
  const [teamRuns, setTeamRuns] = useState<TuiTeamRunSummary[]>([]);
  const [taskDetailOpen, setTaskDetailOpen] = useState(false);
  const [mcpInspected, setMcpInspected] = useState<{
    name: string;
    tools: string[];
  } | null>(null);
  const [poolPrompt, setPoolPrompt] = useState<{
    kind: "create" | "select";
    value: string;
  } | null>(null);
  const [recoverySnapshots, setRecoverySnapshots] = useState<
    RecoverySnapshot[]
  >([]);
  const [runtimeCommands, setRuntimeCommands] = useState<
    Array<{ name: string; description: string }>
  >([]);
  const [mcpCursor, setMcpCursor] = useState(0);
  const [taskCursor, setTaskCursor] = useState(0);
  const palette = paletteFor(theme, themeEnvForRuntime(runtime));

  // Task prompts are kept outside reducer state because the queue is driven
  // by async turns; the reducer only owns their visible status.
  const queuedPrompts = useRef(
    new Map<string, { text: string; sessionId: string; status: string }>(),
  );
  const activeTurn = useRef<{ id: string; sessionId: string } | null>(null);
  const taskSequence = useRef(0);
  const legacyToolSeq = useRef(0);
  const legacyToolQueues = useRef(new Map<string, string[]>());
  const planSteps = useRef<PlanStepInput[]>([]);
  const runTurnRef = useRef<
    | ((
        text: string,
        taskId?: string,
        sessionId?: string,
        keepInput?: boolean,
      ) => Promise<void>)
    | null
  >(null);
  const verbosityRef = useRef<TranscriptVerbosity>(
    state.transcriptConfig.verbosity,
  );

  const changeVerbosity = useCallback(
    (verbosity: TranscriptVerbosity) => {
      verbosityRef.current = verbosity;
      dispatch({ type: "verbosity/set", verbosity });
      try {
        const result = runtime.onVerbosityChange?.(verbosity);
        if (result && typeof (result as Promise<void>).then === "function") {
          void (result as Promise<void>).catch(() => {
            dispatch({ type: "status/set", text: "Verbosity not saved" });
          });
        }
      } catch {
        dispatch({ type: "status/set", text: "Verbosity not saved" });
      }
    },
    [runtime],
  );

  useEffect(() => {
    if (boot) return;
    let alive = true;
    void detectTheme(themeEnvForRuntime(runtime)).then((detected) => {
      if (alive) setTheme(detected);
    });
    return () => {
      alive = false;
    };
  }, [boot, runtime]);

  useEffect(() => {
    if (boot) return;
    let alive = true;
    void runtime.refreshEndpoints().then((endpoints) => {
      if (!alive) return;
      const preferred = runtime.initialSelection?.endpointId;
      const deduped = dedupeEndpointSummaries(endpoints, preferred);
      dispatch({ type: "endpoints/set", endpoints: deduped });
      const selection = resolveTuiSelection(deduped, preferred, {
        endpointId: preferred,
        model: runtime.initialSelection?.model ?? runtime.header.model,
      });
      dispatch({
        type: "selection/set",
        endpointId: selection.endpointId,
        model: selection.model,
        status: selection.stale
          ? `⚠ Assigned model missing: ${selection.model}. Press U to re-pick.`
          : undefined,
      });
    });
    return () => {
      alive = false;
    };
  }, [boot, runtime, runtime.initialSelection, runtime.header.model]);

  useEffect(() => {
    let alive = true;
    if (state.screen === "sessions") {
      if (runtime.listSessions) {
        void runtime.listSessions().then((sessions) => {
          if (alive) dispatch({ type: "sessions/set", sessions });
        });
      }
      if (runtime.listCheckpoints) {
        void runtime.listCheckpoints().then((snapshots) => {
          if (alive) setRecoverySnapshots(snapshots);
        });
      }
    }
    if (state.screen === "review" && runtime.listReviews) {
      void runtime.listReviews().then((reviews) => {
        if (alive) dispatch({ type: "reviews/set", reviews });
      });
    }
    if (state.screen === "config" && runtime.listConfig) {
      void runtime.listConfig().then((entries) => {
        if (alive) setConfigEntries(entries);
      });
    }
    if (state.screen === "context" && runtime.getContext) {
      void runtime.getContext().then((snapshot) => {
        if (alive) dispatch({ type: "context/set", snapshot });
      });
    }
    if (state.screen === "tasks" && runtime.listTeamRuns) {
      void runtime.listTeamRuns().then((runs) => {
        if (alive) setTeamRuns(runs);
      });
    }
    if (state.screen === "usage" && runtime.listUsage) {
      void runtime.listUsage().then((records) => {
        if (alive) dispatch({ type: "usage/set", records });
      });
    }
    if (state.screen === "plan" && runtime.listPlan) {
      void runtime.listPlan().then((steps) => {
        if (alive) {
          planSteps.current = [...steps];
          dispatch({ type: "plan/set", steps });
        }
      });
    }
    if (state.screen === "mcp" && runtime.listMcpServers) {
      void runtime.listMcpServers().then((servers) => {
        if (alive) {
          dispatch({ type: "mcp/set", servers });
          setMcpCursor(0);
        }
      });
    }
    return () => {
      alive = false;
    };
  }, [runtime, state.screen]);

  useEffect(() => {
    let alive = true;
    if (runtime.listCommands) {
      void runtime.listCommands().then((commands) => {
        if (alive) setRuntimeCommands(commands);
      });
    }
    return () => {
      alive = false;
    };
  }, [runtime]);

  const mergedConfigEntries = useMemo(() => {
    const byKey = new Map(configEntries.map((entry) => [entry.key, entry]));
    const rows = CONFIG_KEYS.map((def) => {
      const existing = byKey.get(def.key);
      return {
        key: def.key,
        value: existing?.value ?? "",
        description: existing?.description || def.description,
      };
    });
    for (const entry of configEntries) {
      if (!CONFIG_KEYS.some((def) => def.key === entry.key)) {
        rows.push(entry);
      }
    }
    return rows;
  }, [configEntries]);

  const paletteActions = useMemo(
    () => [
      ...buildPaletteActions(SCREENS, runtimeCommands),
      {
        id: "action:onboarding",
        label: "Onboarding",
        description: "Run 4-step provider, model, and security setup",
        keywords: ["onboarding", "setup", "wizard", "provider"],
      },
      {
        id: "action:diagnostics",
        label: "Diagnostics",
        description: "Run doctor checks and view configuration diagnostics",
        keywords: ["diagnostics", "doctor", "health", "validate"],
      },
    ],
    [runtimeCommands],
  );
  const visiblePaletteActions = useMemo(
    () => filterPaletteActions(paletteActions, state.paletteQuery),
    [paletteActions, state.paletteQuery],
  );

  const refreshSessions = useCallback(async () => {
    if (!runtime.listSessions) return;
    dispatch({ type: "sessions/set", sessions: await runtime.listSessions() });
  }, [runtime]);

  const suggestions = useMemo(
    () =>
      /^\/[^\s]*$/.test(state.input) ? commandSuggestions(state.input) : [],
    [state.input],
  );

  const runTurn = useCallback(
    async (
      text: string,
      taskId?: string,
      sessionId?: string,
      keepInput = false,
    ) => {
      const id = taskId ?? `task-${(taskSequence.current += 1)}`;
      const session = sessionId ?? "main";
      activeTurn.current = { id, sessionId: session };
      if (taskId) dispatch({ type: "tasks/start", sessionId: session });
      dispatch({ type: "turn/start", text, keepInput });
      let taskStatus: "done" | "failed" | "cancelled" = "done";
      try {
        const result = await runtime.submit(
          text,
          {
            onText: (chunk) =>
              dispatch({
                type: "message/stream",
                role: "assistant",
                text: chunk,
              }),
            onReasoning: (chunk) =>
              dispatch({
                type: "reasoning/stream",
                text: chunk,
              }),
            // Legacy callbacks normalize into structured tool events so test and
            // custom adapters share the same turn + activity group pipeline.
            onTool: (name, args) => {
              const toolId = `legacy-tool-${(legacyToolSeq.current += 1)}`;
              const queue = legacyToolQueues.current.get(name) ?? [];
              queue.push(toolId);
              legacyToolQueues.current.set(name, queue);
              dispatch({
                type: "tool/start",
                event: {
                  id: toolId,
                  name,
                  args,
                  startedAt: new Date().toISOString(),
                },
              });
            },
            onToolResult: (name, output, success) => {
              const queue = legacyToolQueues.current.get(name);
              const toolId =
                queue?.shift() ?? `legacy-tool-${(legacyToolSeq.current += 1)}`;
              dispatch({
                type: "tool/result",
                event: {
                  id: toolId,
                  name,
                  output,
                  success,
                },
              });
            },
            onToolEvent: (event) => {
              dispatch({ type: "tool/start", event });
              planSteps.current = [
                ...planSteps.current
                  .filter((step) => step.id !== event.id)
                  .map((step) =>
                    step.status === "active"
                      ? { ...step, status: "done" as const }
                      : step,
                  ),
                { id: event.id, text: event.name, status: "active" },
              ];
              dispatch({ type: "plan/set", steps: planSteps.current });
            },
            onToolResultEvent: (event) => {
              dispatch({ type: "tool/result", event });
              planSteps.current = planSteps.current.map((step) =>
                step.id === event.id
                  ? {
                      ...step,
                      status: event.success
                        ? ("done" as const)
                        : ("blocked" as const),
                    }
                  : step,
              );
              if (!planSteps.current.some((step) => step.status === "active")) {
                const next = planSteps.current.find(
                  (step) => step.status === "pending",
                );
                if (next) next.status = "active";
              }
              dispatch({ type: "plan/set", steps: planSteps.current });
            },
            onPlan: (steps) => {
              planSteps.current = [...steps];
              dispatch({ type: "plan/set", steps });
            },
            onUsage: (record) => dispatch({ type: "usage/add", record }),
            onContext: (snapshot) =>
              dispatch({ type: "context/set", snapshot }),
            onOperationalStatus: (patch) =>
              dispatch({ type: "status/operational", patch }),
            onError: (message) =>
              dispatch({ type: "message/add", role: "error", text: message }),
            onDone: (summary) => {
              dispatch({
                type: "turn/complete",
                summary,
                status: "completed",
              });
              dispatch({ type: "status/set", text: "Ready" });
            },
          },
          (description, preview) =>
            new Promise<boolean>((resolve) => {
              setApproval({ description, preview, resolve });
            }),
        );
        if (result.aborted) {
          taskStatus = "cancelled";
          dispatch({ type: "turn/complete", status: "aborted" });
          dispatch({ type: "status/set", text: "Aborted" });
        } else if (result.error) {
          taskStatus = "failed";
          dispatch({ type: "turn/complete", status: "failed" });
          dispatch({
            type: "status/set",
            text: `Error: ${truncate(result.error, 90)}`,
          });
        }
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        taskStatus = "failed";
        dispatch({ type: "turn/complete", status: "failed" });
        dispatch({ type: "message/add", role: "error", text: message });
        dispatch({
          type: "status/set",
          text: `Error: ${truncate(message, 90)}`,
        });
      } finally {
        activeTurn.current = null;
        queuedPrompts.current.delete(id);
        if (taskId) {
          dispatch({ type: "tasks/finish", id, status: taskStatus });
        }
        dispatch({ type: "turn/stop" });
      }
    },
    [runtime],
  );
  runTurnRef.current = runTurn;

  const submit = useCallback(
    async (override?: string, background = false) => {
      const text = (override ?? state.input).trim();
      if (!text) return;

      if (!override) {
        if (text === "/exit" || text === "/quit" || text === "/q") {
          runtime.exit();
          exit();
          return;
        }
        if (text === "/clear") {
          queuedPrompts.current.clear();
          if (state.busy || activeTurn.current) {
            runtime.abort();
          }
          dispatch({ type: "input/set", value: "" });
          dispatch({ type: "messages/clear" });
          return;
        }
        if (text === "/help") {
          dispatch({ type: "input/set", value: "" });
          dispatch({ type: "screen/set", screen: "help" });
          return;
        }
        if (text === "/tui") {
          dispatch({ type: "input/set", value: "" });
          dispatch({
            type: "status/set",
            text: "Already in the full-screen TUI",
          });
          return;
        }
        const canonical = canonicalChatCommand(text);
        if (canonical === "/verbosity") {
          const arg = text.trim().split(/\s+/)[1]?.toLowerCase();
          dispatch({ type: "input/set", value: "" });
          if (!arg) {
            dispatch({
              type: "message/add",
              role: "system",
              text: `Transcript verbosity: ${state.transcriptConfig.verbosity} (low | medium | high)`,
            });
            return;
          }
          if (!isTranscriptVerbosity(arg)) {
            dispatch({
              type: "message/add",
              role: "error",
              text: `Invalid verbosity "${arg}" — expected low, medium, or high`,
            });
            return;
          }
          changeVerbosity(arg);
          return;
        }
        if (text === "/providers" || canonical === "/model") {
          dispatch({ type: "input/set", value: "" });
          dispatch({ type: "screen/set", screen: "providers" });
          return;
        }
        if (canonical === "/sessions") {
          dispatch({ type: "input/set", value: "" });
          dispatch({ type: "screen/set", screen: "sessions" });
          return;
        }
        if (text === "/onboard" || text === "/setup") {
          dispatch({ type: "input/set", value: "" });
          setOnboarding({ ...initialOnboardingState(), open: true });
          dispatch({ type: "screen/set", screen: "providers" });
          return;
        }
        if (canonical === "/copy") {
          dispatch({ type: "input/set", value: "" });
          let copyText = extractSelection(
            transcriptTextRef.current,
            selectionRef.current,
          );
          if (!copyText || copyText.trim().length === 0) {
            for (let i = state.turns.length - 1; i >= 0; i--) {
              const turn = state.turns[i];
              for (let j = turn.items.length - 1; j >= 0; j--) {
                const item = turn.items[j];
                if (
                  item.kind === "assistant_text" &&
                  item.text.trim().length > 0
                ) {
                  copyText = item.text;
                  break;
                }
              }
              if (copyText) break;
            }
            if (!copyText) {
              const assistantMsgs = state.messages.filter(
                (m) => m.role === "assistant" && m.text.trim().length > 0,
              );
              const last = assistantMsgs[assistantMsgs.length - 1];
              if (last) copyText = last.text;
            }
          }
          if (copyText && copyText.trim().length > 0) {
            try {
              await writeToClipboard(copyText);
              dispatch({
                type: "status/set",
                text: `Copied ${copyText.length} chars to clipboard`,
              });
            } catch (err) {
              dispatch({
                type: "status/set",
                text: `Clipboard copy failed: ${err instanceof Error ? err.message : String(err)}`,
              });
            }
          } else {
            dispatch({
              type: "status/set",
              text: "No text or assistant response to copy",
            });
          }
          return;
        }
        if (text.startsWith("/") && runtime.command) {
          const commandText = canonical
            ? [canonical, ...text.trim().split(/\s+/).slice(1)].join(" ")
            : text;
          const output = await runtime.command(commandText);
          if (output !== null) {
            if (canonical === "/mode") {
              const modeMatch = /^mode=(\S+)/.exec(output.trim());
              if (modeMatch) setActiveMode(modeMatch[1]);
            }
            dispatch({ type: "input/set", value: "" });
            dispatch({ type: "message/add", role: "system", text: output });
            return;
          }
        }
      }

      const sessionId =
        state.sessionTabs[state.activeSessionTab] ??
        state.activeSessionId ??
        "main";
      const id = `task-${(taskSequence.current += 1)}`;
      queuedPrompts.current.set(id, {
        text,
        sessionId,
        status: activeTurn.current || background ? "queued" : "running",
      });
      dispatch({
        type: "tasks/enqueue",
        task: { id, sessionId, label: truncate(text, 42), background },
      });
      if (!activeTurn.current && !background) {
        queuedPrompts.current.get(id)!.status = "running";
        await runTurn(text, id, sessionId);
      } else {
        if (!override) {
          dispatch({ type: "history/push", value: text });
          dispatch({ type: "input/set", value: "" });
        }
        const waiting = [...queuedPrompts.current.values()].filter(
          (entry) => entry.status === "queued",
        ).length;
        dispatch({
          type: "status/set",
          text: `Queued ${waiting} task(s) for ${sessionId}`,
        });
      }
    },
    [
      exit,
      runtime,
      runTurn,
      state.activeSessionId,
      state.activeSessionTab,
      state.busy,
      state.input,
      state.sessionTabs,
      state.transcriptConfig.verbosity,
    ],
  );

  useEffect(() => {
    if (state.busy || activeTurn.current) return;
    for (const [id, entry] of queuedPrompts.current) {
      if (entry.status === "queued") {
        entry.status = "running";
        void runTurnRef.current?.(entry.text, id, entry.sessionId, true);
        return;
      }
    }
  }, [state.busy]);

  const openOnboarding = useCallback(() => {
    setOnboarding({ ...initialOnboardingState(), open: true });
    dispatch({ type: "screen/set", screen: "providers" });
  }, []);

  const detectOnboardingLocal = useCallback(async () => {
    setOnboarding((prev) => ({
      ...prev,
      detectingLocal: true,
      error: undefined,
    }));
    try {
      const detected = runtime.detectLocalEndpoints
        ? await runtime.detectLocalEndpoints()
        : [];
      setOnboarding((prev) => ({
        ...prev,
        detectingLocal: false,
        detectedLocal: detected,
        error:
          detected.length === 0
            ? "No local endpoints responded on known localhost ports"
            : undefined,
      }));
    } catch (err) {
      setOnboarding((prev) => ({
        ...prev,
        detectingLocal: false,
        error: err instanceof Error ? err.message : String(err),
      }));
    }
  }, [runtime]);

  const testOnboardingConnection = useCallback(async () => {
    setOnboarding((prev) => ({
      ...prev,
      testingConnection: true,
      error: undefined,
    }));
    try {
      if (runtime.verifyOnboardingConnection) {
        const result = await runtime.verifyOnboardingConnection({
          provider: onboarding.provider,
          baseUrl: onboarding.baseUrl,
          apiKey: onboarding.apiKey || undefined,
          model: onboarding.selectedModel || undefined,
          runToolProbe: true,
        });
        setOnboarding((prev) => ({
          ...prev,
          testingConnection: false,
          verification: result.verification,
          discoveredModels: result.models,
          modelCursor: 0,
          selectedModel:
            result.models[0]?.id ??
            prev.selectedModel ??
            catalogEntry(prev.provider).defaultModel ??
            "",
          editingManualModel: result.models.length === 0,
        }));
        return;
      }
      const endpoints = await runtime.refreshEndpoints();
      const firstMatch = endpoints.find(
        (ep) => ep.provider === onboarding.provider,
      );
      setOnboarding((prev) => ({
        ...prev,
        testingConnection: false,
        verification: {
          connectivity: "reachable",
          authentication: prev.apiKey ? "ok" : "not_required",
          discovery: {
            status: firstMatch?.models.length ? "ok" : "manual",
            count: firstMatch?.models.length ?? 0,
          },
          inference: "not_run",
          toolCalling: "skipped",
          readiness: "partial",
        },
        discoveredModels: (firstMatch?.models ?? []).map((id) => ({ id })),
      }));
    } catch (err) {
      setOnboarding((prev) => ({
        ...prev,
        testingConnection: false,
        error: err instanceof Error ? err.message : String(err),
      }));
    }
  }, [
    onboarding.apiKey,
    onboarding.baseUrl,
    onboarding.provider,
    onboarding.selectedModel,
    runtime,
  ]);

  const finishOnboarding = useCallback(async () => {
    const model = (
      onboarding.editingManualModel || onboarding.discoveredModels.length === 0
        ? onboarding.manualModel || onboarding.selectedModel
        : onboarding.selectedModel
    ).trim();
    if (!model) {
      setOnboarding((prev) => ({
        ...prev,
        error: "Select or enter a coding model before finishing",
      }));
      return;
    }
    const chosenTasks = (
      Object.entries(onboarding.tasks) as Array<[TaskAssignment, boolean]>
    )
      .filter(([, enabled]) => enabled)
      .map(([task]) => task);
    setOnboarding((prev) => ({ ...prev, saving: true, error: undefined }));
    try {
      let savedEndpointId: string | undefined;
      let statusMessage = "";
      if (runtime.completeOnboarding) {
        const res = await runtime.completeOnboarding({
          name: onboarding.endpointName,
          provider: onboarding.provider,
          baseUrl: onboarding.baseUrl || undefined,
          apiKey: onboarding.apiKey || undefined,
          model,
          tasks: chosenTasks,
          permissionProfile: onboarding.securityProfile,
          enableIndexing: onboarding.enableIndexing,
        });
        savedEndpointId = res.endpointId;
        statusMessage = res.message;
      } else {
        statusMessage = await runtime.addEndpoint({
          name: onboarding.endpointName || onboarding.provider,
          provider: onboarding.provider,
          baseUrl: onboarding.baseUrl || undefined,
          apiKey: onboarding.apiKey || undefined,
          model,
        });
      }
      const refreshed = dedupeEndpointSummaries(
        await runtime.refreshEndpoints(),
        savedEndpointId,
      );
      dispatch({ type: "endpoints/set", endpoints: refreshed });
      const targetEndpoint =
        refreshed.find((ep) => ep.id === savedEndpointId) ??
        refreshed[refreshed.length - 1];
      if (targetEndpoint) {
        if (!runtime.completeOnboarding) {
          await runtime.selectModel(targetEndpoint.id, model);
        }
        dispatch({
          type: "model/select",
          endpointId: targetEndpoint.id,
          model,
        });
      }
      if (!runtime.completeOnboarding && runtime.setConfig) {
        await runtime.setConfig(
          "agent.permissionProfile",
          onboarding.securityProfile,
        );
        await runtime.setConfig(
          "indexing.enabled",
          String(onboarding.enableIndexing),
        );
      }
      dispatch({
        type: "status/operational",
        patch: { permissions: { profile: onboarding.securityProfile } },
      });
      dispatch({ type: "status/set", text: statusMessage });
      setOnboarding((prev) => ({
        ...prev,
        saving: false,
        step: "done",
        savedEndpointId: targetEndpoint?.id ?? savedEndpointId,
      }));
    } catch (err) {
      setOnboarding((prev) => ({
        ...prev,
        saving: false,
        error: err instanceof Error ? err.message : String(err),
      }));
    }
  }, [onboarding, runtime]);

  const openSetup = useCallback(
    (target?: EndpointSummary) => {
      setEditingEndpointId(target?.id ?? null);
      setSetupField(target ? "model" : "name");
      dispatch({ type: "setup/open" });
      if (target) {
        dispatch({ type: "setup/change", field: "name", value: target.name });
        dispatch({
          type: "setup/change",
          field: "provider",
          value: target.provider,
        });
        dispatch({
          type: "setup/change",
          field: "baseUrl",
          value: target.baseUrl,
        });
        dispatch({
          type: "setup/change",
          field: "model",
          value: state.selectedModel ?? target.models[0] ?? "",
        });
      }
      const initialValue = target
        ? (state.selectedModel ?? target.models[0] ?? "")
        : "";
      setSetupCursor(initialValue.length);
    },
    [state.selectedModel],
  );

  const saveEndpoint = useCallback(async () => {
    if (state.setup.saving) return;
    dispatch({ type: "setup/submit" });
    if (!state.setup.name.trim()) return;

    const input = {
      name: state.setup.name,
      provider: state.setup.provider,
      baseUrl: state.setup.baseUrl || undefined,
      credentialId: state.setup.credentialId || undefined,
      apiKey: state.setup.apiKey || undefined,
      model: state.setup.model || undefined,
    };
    try {
      const message = editingEndpointId
        ? await runtime.updateEndpoint(editingEndpointId, input)
        : await runtime.addEndpoint(input);
      const refreshed = await runtime.refreshEndpoints();
      const endpoints = dedupeEndpointSummaries(
        refreshed,
        editingEndpointId ?? undefined,
      );
      dispatch({ type: "endpoints/set", endpoints });
      dispatch({ type: "setup/result", status: message });
      setSetupField("name");
      setEditingEndpointId(null);

      // The registry probes /v1/models during add/update. Offer the picker
      // immediately so a stale or manually typed model gets re-confirmed.
      const target =
        endpoints.find((item) => item.id === editingEndpointId) ??
        endpoints[endpoints.length - 1];
      if (target && target.models.length > 0) {
        setModelPicker({
          open: true,
          endpointId: target.id,
          filter: "",
          cursor: 0,
        });
      }
    } catch (err) {
      dispatch({
        type: "setup/result",
        status: err instanceof Error ? err.message : String(err),
        error: true,
      });
    }
  }, [editingEndpointId, runtime, state.setup]);

  const resumeSession = useCallback(
    async (id: string) => {
      if (!runtime.resumeSession) return;
      try {
        const resumed = await runtime.resumeSession(id);
        dispatch({ type: "messages/clear" });
        if (resumed.turns) {
          dispatch({
            type: "turns/replace",
            turns: resumed.turns,
            toolRecords: resumed.toolRecords,
          });
        } else {
          for (const message of resumed.messages) {
            dispatch({
              type: "message/add",
              role: message.role,
              text: message.text,
            });
          }
        }
        dispatch({ type: "transcript/bottom" });
        dispatch({ type: "status/set", text: resumed.summary });
        dispatch({ type: "sessions/tab/add", id });
        await refreshSessions();
      } catch (err) {
        dispatch({
          type: "status/set",
          text: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [runtime, refreshSessions],
  );

  const sessionOperation = useCallback(
    async (kind: "rename" | "fork" | "delete", value = "") => {
      const selected = filterSessions(state.sessions, state.sessionFilter)[
        state.sessionCursor
      ];
      if (!selected) return;
      try {
        if (kind === "rename") {
          if (!runtime.renameSession) return;
          dispatch({
            type: "status/set",
            text: await runtime.renameSession(selected.id, value),
          });
          dispatch({
            type: "sessions/rename",
            id: selected.id,
            label: value,
          });
        } else if (kind === "fork") {
          if (!runtime.forkSession) return;
          const result = await runtime.forkSession(selected.id, value);
          const newId = /to (\S+)/.exec(result)?.[1] ?? `fork-${Date.now()}`;
          dispatch({
            type: "sessions/fork",
            id: selected.id,
            newId,
            label: value || `${selected.label} fork`,
          });
          dispatch({ type: "status/set", text: result });
        } else {
          if (!runtime.deleteSession) return;
          dispatch({
            type: "status/set",
            text: await runtime.deleteSession(selected.id),
          });
          dispatch({ type: "sessions/delete", id: selected.id });
        }
        setSessionPrompt(null);
        await refreshSessions();
      } catch (err) {
        dispatch({
          type: "status/set",
          text: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [
      refreshSessions,
      runtime,
      state.sessionCursor,
      state.sessionFilter,
      state.sessions,
    ],
  );

  const poolOperation = useCallback(
    async (kind: "create" | "select", value: string) => {
      try {
        if (kind === "create") {
          if (!runtime.addPool) return;
          const [name, ids] = value.split(":", 2);
          const endpointIds = (ids ?? "")
            .split(",")
            .map((id) => id.trim())
            .filter(Boolean);
          if (!name?.trim() || endpointIds.length === 0) {
            dispatch({
              type: "status/set",
              text: "Use <name>:<endpoint-id,...> to create a pool",
            });
            return;
          }
          dispatch({
            type: "status/set",
            text: await runtime.addPool(name.trim(), endpointIds),
          });
        } else {
          if (!runtime.selectPoolScope) return;
          const pools = (await runtime.listPools?.()) ?? [];
          const pool =
            pools.find((item) => item.id === value.trim()) ??
            pools.find((item) => item.name === value.trim());
          if (!pool) {
            dispatch({
              type: "status/set",
              text: `Pool "${value.trim()}" not found`,
            });
            return;
          }
          dispatch({
            type: "status/set",
            text: await runtime.selectPoolScope(pool.id),
          });
        }
        setPoolPrompt(null);
      } catch (err) {
        dispatch({
          type: "status/set",
          text: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [runtime],
  );

  const recoveryOperation = useCallback(
    async (
      kind: "checkpoint" | "compact" | "undo" | "redo" | "rewind",
      id?: string,
    ) => {
      try {
        if (kind === "checkpoint" || kind === "compact") {
          if (!runtime.command) return;
          const command =
            kind === "checkpoint"
              ? `/checkpoint ${id ?? "tui checkpoint"}`
              : "/compact";
          const message = await runtime.command(command);
          if (message) dispatch({ type: "status/set", text: message });
          if (runtime.listCheckpoints) {
            const snapshots = await runtime.listCheckpoints();
            setRecoverySnapshots(snapshots);
            const newest = snapshots[snapshots.length - 1];
            if (newest) dispatch({ type: "recovery/record", snapshot: newest });
          }
          return;
        }
        if (!runtime.rewindTo) return;
        const target =
          kind === "undo"
            ? state.recovery.past[state.recovery.past.length - 1]
            : kind === "redo"
              ? state.recovery.future[0]
              : (state.recovery.past.find((item) => item.id === id) ??
                recoverySnapshots.find((item) => item.id === id));
        if (!target) return;
        const checkpointId = target.checkpointId ?? target.id;
        dispatch({
          type: "status/set",
          text: await runtime.rewindTo(checkpointId),
        });
        if (kind === "undo") dispatch({ type: "recovery/undo" });
        else if (kind === "redo") dispatch({ type: "recovery/redo" });
        else dispatch({ type: "recovery/rewind", id: target.id });
      } catch (err) {
        dispatch({
          type: "status/set",
          text: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [recoverySnapshots, runtime, state.recovery],
  );

  const reviewAction = useCallback(
    async (
      kind: "accept" | "reject" | "force-accept" | "dismiss",
      id: string,
    ) => {
      try {
        let message: string | undefined;
        if (kind === "accept" && runtime.acceptReview) {
          message = await runtime.acceptReview(id);
        } else if (kind === "force-accept" && runtime.acceptReview) {
          message = await runtime.acceptReview(id, { force: true });
        } else if (kind === "reject" && runtime.rejectReview) {
          message = await runtime.rejectReview(id);
        } else if (kind === "dismiss" && runtime.dismissReview) {
          message = await runtime.dismissReview(id);
        } else {
          return;
        }
        dispatch({ type: "status/set", text: message });
        if (runtime.listReviews) {
          dispatch({
            type: "reviews/set",
            reviews: await runtime.listReviews(),
          });
        }
      } catch (err) {
        if (runtime.listReviews) {
          dispatch({
            type: "reviews/set",
            reviews: await runtime.listReviews(),
          });
        }
        dispatch({
          type: "status/set",
          text: err instanceof Error ? err.message : String(err),
        });
      }
    },
    [runtime],
  );

  const restartMcp = useCallback(
    async (name: string) => {
      if (!runtime.restartMcpServer) return;
      dispatch({ type: "mcp/restarting", name });
      try {
        dispatch({
          type: "status/set",
          text: await runtime.restartMcpServer(name),
        });
      } catch (err) {
        dispatch({
          type: "mcp/health",
          name,
          health: "down",
          error: err instanceof Error ? err.message : String(err),
        });
      }
      if (runtime.listMcpServers) {
        dispatch({ type: "mcp/set", servers: await runtime.listMcpServers() });
      }
    },
    [runtime],
  );

  const disconnectMcp = useCallback(
    async (name: string) => {
      if (!runtime.disconnectMcpServer) return;
      try {
        dispatch({
          type: "status/set",
          text: await runtime.disconnectMcpServer(name),
        });
      } catch (err) {
        dispatch({
          type: "status/set",
          text: err instanceof Error ? err.message : String(err),
        });
      }
      if (runtime.listMcpServers) {
        dispatch({ type: "mcp/set", servers: await runtime.listMcpServers() });
      }
    },
    [runtime],
  );

  const inspectMcp = useCallback(
    async (name: string) => {
      if (mcpInspected?.name === name) {
        setMcpInspected(null);
        return;
      }
      const tools = runtime.listMcpTools
        ? await runtime.listMcpTools(name)
        : (state.mcpServers.find((s) => s.name === name)?.toolNames ?? []);
      setMcpInspected({ name, tools });
    },
    [mcpInspected?.name, runtime, state.mcpServers],
  );

  const saveInlineSetting = useCallback(
    async (key: string, value: string) => {
      const def = getSettingDefinition(key);
      if (def) {
        const validationError = validateSettingInput(def, value);
        if (validationError) {
          setInlineEdit((prev) =>
            prev && prev.key === key
              ? { ...prev, error: validationError }
              : { key, value, cursor: value.length, error: validationError },
          );
          dispatch({ type: "status/set", text: validationError });
          return;
        }
      }
      if (!runtime.setConfig) return;
      try {
        const message = await runtime.setConfig(key, value);
        dispatch({ type: "status/set", text: message });
        setInlineEdit(null);
        if (runtime.listConfig) setConfigEntries(await runtime.listConfig());
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        setInlineEdit((prev) =>
          prev && prev.key === key ? { ...prev, error: message } : prev,
        );
        dispatch({ type: "status/set", text: message });
      }
    },
    [runtime],
  );

  const openDiagnostics = useCallback(() => {
    setDiagnosticsOpen(true);
    void runtime
      .doctor()
      .then((report) => {
        setDoctorLines(report.lines);
        dispatch({
          type: "diagnostics/set",
          lines: report.lines,
        });
        dispatch({
          type: "status/set",
          text: report.healthy ? "Doctor: healthy" : "Doctor: problems found",
        });
      })
      .catch((err: unknown) =>
        dispatch({
          type: "status/set",
          text: err instanceof Error ? err.message : String(err),
        }),
      );
  }, [runtime]);

  const copySelection = useCallback(async () => {
    const text = extractSelection(
      transcriptTextRef.current,
      selectionRef.current,
    );
    if (text.length === 0) {
      dispatch({ type: "status/set", text: "No transcript selection to copy" });
      return;
    }
    try {
      await writeToClipboard(text);
      dispatch({
        type: "status/set",
        text: `Copied ${text.length} chars to clipboard`,
      });
    } catch (err) {
      dispatch({
        type: "status/set",
        text: `Clipboard copy failed: ${err instanceof Error ? err.message : String(err)}`,
      });
    }
  }, []);

  const visibleSessions = useMemo(
    () => filterSessions(state.sessions, state.sessionFilter),
    [state.sessions, state.sessionFilter],
  );

  useInput((input, key) => {
    if (approval) {
      const policyProfile = state.operationalStatus.permissions.profile;
      const decision = approvalDecision(input, key, policyProfile);
      if (decision !== null) {
        approval.resolve(decision);
        setApproval(null);
      } else if (
        policyProfile === "read-only" &&
        (input.trim().toLowerCase() === "y" ||
          input.trim().toLowerCase() === "yes")
      ) {
        dispatch({
          type: "status/set",
          text: "Read-only policy blocks approval — press n or Esc to deny",
        });
      }
      return;
    }

    if (key.ctrl && input.toLowerCase() === "c") {
      if (state.busy) {
        runtime.abort();
      } else {
        runtime.exit();
        exit();
      }
      return;
    }

    if (isCopyShortcut(input, key.meta, { ctrl: key.ctrl, shift: key.shift })) {
      void copySelection();
      return;
    }

    const mouseEvents = parseTuiMouseEvents(input, key.meta);
    if (mouseEvents) {
      for (const event of mouseEvents) {
        if (isWheelButton(event.button)) {
          const delta = wheelDelta(event.button);
          if (delta !== 0 && state.screen === "chat") {
            dispatch({ type: "transcript/scroll", delta });
          }
          continue;
        }
        if (state.screen !== "chat" || !isLeftButton(event.button)) continue;
        const geometry = transcriptGeometry(frameRowsRef.current) ?? undefined;
        const position = positionFromScreen(
          event.row,
          event.column,
          transcriptViewRef.current.firstLineIndex,
          transcriptViewRef.current.visibleCount,
          geometry,
        );
        if (!position) {
          if (selectionRef.current) setSelection(null);
          continue;
        }
        const current = selectionRef.current;
        const dragging = (event.button & 32) !== 0;
        if (!event.pressed && current) {
          const next = { anchor: current.anchor, head: position };
          setSelection(next);
          if (extractSelection(transcriptTextRef.current, next).length > 0) {
            void copySelection();
          }
        } else if (event.pressed) {
          setSelection({
            anchor: dragging && current ? current.anchor : position,
            head: position,
          });
        }
      }
      return;
    }

    if (key.ctrl && input.toLowerCase() === "p") {
      dispatch({ type: state.paletteOpen ? "palette/close" : "palette/open" });
      return;
    }

    if (state.paletteOpen) {
      const maxPaletteIndex = Math.max(0, visiblePaletteActions.length - 1);
      const clampedPaletteCursor = Math.min(
        state.paletteCursor,
        maxPaletteIndex,
      );
      const selected = visiblePaletteActions[clampedPaletteCursor];
      if (key.escape) {
        dispatch({ type: "palette/close" });
        return;
      }
      if (key.upArrow) {
        dispatch({
          type: "palette/cursor",
          delta: -1,
          max: maxPaletteIndex,
        });
        return;
      }
      if (key.downArrow) {
        dispatch({
          type: "palette/cursor",
          delta: 1,
          max: maxPaletteIndex,
        });
        return;
      }
      if (key.return && selected) {
        if (selected.id === "action:onboarding") {
          openOnboarding();
        } else if (selected.id === "action:diagnostics") {
          openDiagnostics();
        } else if (selected.screen) {
          dispatch({ type: "screen/set", screen: selected.screen });
        } else {
          dispatch({
            type: "input/set",
            value: formatPaletteCommandInput(selected.id),
          });
          dispatch({ type: "screen/set", screen: "chat" });
        }
        dispatch({ type: "palette/close" });
        return;
      }
      if (key.backspace || key.delete) {
        dispatch({
          type: "palette/query",
          value: state.paletteQuery.slice(0, -1),
        });
        return;
      }
      if (input.length > 0 && !key.ctrl && !key.meta) {
        dispatch({ type: "palette/query", value: state.paletteQuery + input });
      }
      return;
    }

    if (poolPrompt) {
      if (key.escape) {
        setPoolPrompt(null);
        return;
      }
      if (key.return) {
        void poolOperation(poolPrompt.kind, poolPrompt.value);
        return;
      }
      if (key.backspace || key.delete) {
        setPoolPrompt({
          ...poolPrompt,
          value: poolPrompt.value.slice(0, -1),
        });
        return;
      }
      if (input.length > 0 && !key.ctrl && !key.meta) {
        setPoolPrompt({
          ...poolPrompt,
          value: poolPrompt.value + input,
        });
      }
      return;
    }

    if (sessionPrompt) {
      if (key.escape) {
        setSessionPrompt(null);
        return;
      }
      if (key.return) {
        void sessionOperation(sessionPrompt.kind, sessionPrompt.value);
        return;
      }
      if (key.backspace || key.delete) {
        setSessionPrompt({
          ...sessionPrompt,
          value: sessionPrompt.value.slice(0, -1),
        });
        return;
      }
      if (input.length > 0 && !key.ctrl && !key.meta) {
        setSessionPrompt({
          ...sessionPrompt,
          value: sessionPrompt.value + input,
        });
      }
      return;
    }

    if (key.escape) {
      if (selectionRef.current) {
        setSelection(null);
        return;
      }
      if (diagnosticsOpen) {
        setDiagnosticsOpen(false);
        return;
      }
      if (modelPicker.open) {
        setModelPicker({ open: false, endpointId: "", filter: "", cursor: 0 });
        return;
      }
      if (inlineEdit) {
        setInlineEdit(null);
        return;
      }
      if (state.screen === "config" && settingsSearch.active) {
        setSettingsSearch({ active: false, query: "" });
        setSettingsCursor(0);
        return;
      }
      if (state.inspectedToolId) {
        dispatch({ type: "tool/inspect", toolId: undefined });
        return;
      }
      if (detailsOpen) {
        setDetailsOpen(false);
        return;
      }
      if (state.screen === "chat" && suggestions.length > 0) {
        dispatch({ type: "input/set", value: "" });
        setCompletionIndex(0);
        return;
      }
      if (state.setup.open) {
        dispatch({ type: "setup/cancel" });
        return;
      }
      if (onboarding.open) {
        if (
          onboarding.step === 3 &&
          onboarding.editingManualModel &&
          onboarding.discoveredModels.length > 0
        ) {
          setOnboarding((prev) => ({
            ...prev,
            editingManualModel: false,
            error: undefined,
          }));
        } else {
          setOnboarding(initialOnboardingState());
        }
        return;
      }
      if (state.busy) {
        runtime.abort();
        return;
      }
      dispatch({ type: "screen/set", screen: "chat" });
      return;
    }

    if (state.screen === "chat" && suggestions.length > 0) {
      const selected =
        suggestions[Math.min(completionIndex, suggestions.length - 1)];
      if (key.upArrow) {
        setCompletionIndex(
          (index) => (index + suggestions.length - 1) % suggestions.length,
        );
        return;
      }
      if (key.downArrow) {
        setCompletionIndex((index) => (index + 1) % suggestions.length);
        return;
      }
      if (key.tab || (key.return && state.input.trim() !== selected.name)) {
        dispatch({ type: "input/set", value: `${selected.name} ` });
        setCompletionIndex(0);
        return;
      }
    }

    if (onboarding.open && state.screen === "providers") {
      const sources = ONBOARDING_SOURCE_OPTIONS.filter(
        (opt) => opt.kind !== "existing" || state.endpoints.length > 0,
      );
      if (key.escape) {
        if (
          onboarding.step === 3 &&
          onboarding.editingManualModel &&
          onboarding.discoveredModels.length > 0
        ) {
          setOnboarding((prev) => ({
            ...prev,
            editingManualModel: false,
            error: undefined,
          }));
        } else {
          setOnboarding(initialOnboardingState());
        }
        return;
      }

      if (onboarding.step === 1) {
        if (key.upArrow) {
          setOnboarding((prev) => {
            const nextCursor = Math.max(0, prev.sourceCursor - 1);
            return {
              ...prev,
              sourceCursor: nextCursor,
              source: sources[nextCursor]?.kind ?? prev.source,
            };
          });
          return;
        }
        if (key.downArrow) {
          setOnboarding((prev) => {
            const nextCursor = Math.min(
              sources.length - 1,
              prev.sourceCursor + 1,
            );
            return {
              ...prev,
              sourceCursor: nextCursor,
              source: sources[nextCursor]?.kind ?? prev.source,
            };
          });
          return;
        }
        if (input.toLowerCase() === "d") {
          void detectOnboardingLocal();
          return;
        }
        if (/^[1-4]$/.test(input) && onboarding.detectedLocal.length > 0) {
          const picked = onboarding.detectedLocal[Number(input) - 1];
          if (picked) {
            setOnboarding((prev) => ({
              ...prev,
              step: 2,
              source: "local",
              provider: picked.provider,
              baseUrl: picked.baseUrl,
              endpointName: picked.label,
              discoveredModels: picked.models,
              selectedModel:
                picked.models[0]?.id ??
                catalogEntry(picked.provider).defaultModel ??
                "",
              step2Focus: "test",
              error: undefined,
            }));
          }
          return;
        }
        if (key.return) {
          const chosen = sources[onboarding.sourceCursor] ?? sources[0];
          if (chosen.kind === "existing") {
            setOnboarding(initialOnboardingState());
            dispatch({ type: "screen/set", screen: "chat" });
            return;
          }
          const candidates = providersForOnboardingSource(chosen.kind);
          const nextProvider = candidates[0];
          const entry = catalogEntry(nextProvider);
          setOnboarding((prev) => ({
            ...prev,
            step: 2,
            source: chosen.kind,
            provider: nextProvider,
            baseUrl: entry.defaultBaseUrl ?? "",
            endpointName: entry.label,
            selectedModel: entry.defaultModel ?? "",
            step2Focus: "provider",
            error: undefined,
          }));
        }
        return;
      }

      if (onboarding.step === 2) {
        if (key.ctrl && input.toLowerCase() === "t") {
          void testOnboardingConnection();
          return;
        }
        if (key.tab || key.downArrow || key.upArrow) {
          const idx = STEP2_FOCUS_ORDER.indexOf(onboarding.step2Focus);
          const delta = key.upArrow ? -1 : 1;
          const nextFocus =
            STEP2_FOCUS_ORDER[
              (idx + delta + STEP2_FOCUS_ORDER.length) %
                STEP2_FOCUS_ORDER.length
            ];
          setOnboarding((prev) => ({ ...prev, step2Focus: nextFocus }));
          return;
        }
        if (
          onboarding.step2Focus === "provider" &&
          (key.leftArrow || key.rightArrow)
        ) {
          const candidates = providersForOnboardingSource(onboarding.source);
          const idx = Math.max(0, candidates.indexOf(onboarding.provider));
          const nextProvider: ProviderKind =
            candidates[
              (idx + (key.leftArrow ? -1 : 1) + candidates.length) %
                candidates.length
            ];
          const entry = catalogEntry(nextProvider);
          setOnboarding((prev) => ({
            ...prev,
            provider: nextProvider,
            baseUrl: entry.defaultBaseUrl ?? "",
            endpointName: entry.label,
            selectedModel: entry.defaultModel ?? "",
            verification: undefined,
            discoveredModels: [],
          }));
          return;
        }
        if (key.return) {
          if (onboarding.step2Focus === "test") {
            void testOnboardingConnection();
          } else if (onboarding.step2Focus === "back") {
            setOnboarding((prev) => ({ ...prev, step: 1, error: undefined }));
          } else {
            setOnboarding((prev) => ({
              ...prev,
              step: 3,
              editingManualModel: prev.discoveredModels.length === 0,
              manualModel:
                prev.discoveredModels.length === 0
                  ? prev.manualModel || prev.selectedModel
                  : prev.manualModel,
              error: undefined,
            }));
          }
          return;
        }
        if (
          onboarding.step2Focus === "baseUrl" ||
          onboarding.step2Focus === "apiKey" ||
          onboarding.step2Focus === "endpointName"
        ) {
          const field = onboarding.step2Focus;
          if (key.backspace || (key.delete && !key.meta)) {
            setOnboarding((prev) => ({
              ...prev,
              [field]: prev[field].slice(0, -1),
              error: undefined,
            }));
            return;
          }
          if (
            input.length > 0 &&
            !key.ctrl &&
            !key.meta &&
            !input.startsWith("\x1b")
          ) {
            const clean = sanitizePaste(input);
            if (clean) {
              setOnboarding((prev) => ({
                ...prev,
                [field]: prev[field] + clean,
                error: undefined,
              }));
            }
          }
        }
        return;
      }

      if (onboarding.step === 3) {
        if (
          onboarding.editingManualModel ||
          onboarding.discoveredModels.length === 0
        ) {
          if (key.return) {
            const candidate = (
              onboarding.manualModel || onboarding.selectedModel
            ).trim();
            if (!candidate) {
              setOnboarding((prev) => ({
                ...prev,
                error: "Enter a model id to continue",
              }));
              return;
            }
            setOnboarding((prev) => ({
              ...prev,
              selectedModel: candidate,
              step: 4,
              error: undefined,
            }));
            return;
          }
          if (key.backspace || (key.delete && !key.meta)) {
            setOnboarding((prev) => ({
              ...prev,
              manualModel: prev.manualModel.slice(0, -1),
              error: undefined,
            }));
            return;
          }
          if (
            input.length > 0 &&
            !key.ctrl &&
            !key.meta &&
            !input.startsWith("\x1b")
          ) {
            const clean = sanitizePaste(input);
            if (clean) {
              setOnboarding((prev) => ({
                ...prev,
                manualModel: prev.manualModel + clean,
                error: undefined,
              }));
            }
          }
          return;
        }

        if (key.upArrow) {
          setOnboarding((prev) => {
            const next = Math.max(0, prev.modelCursor - 1);
            return {
              ...prev,
              modelCursor: next,
              selectedModel:
                prev.discoveredModels[next]?.id ?? prev.selectedModel,
            };
          });
          return;
        }
        if (key.downArrow) {
          setOnboarding((prev) => {
            const next = Math.min(
              prev.discoveredModels.length - 1,
              prev.modelCursor + 1,
            );
            return {
              ...prev,
              modelCursor: next,
              selectedModel:
                prev.discoveredModels[next]?.id ?? prev.selectedModel,
            };
          });
          return;
        }
        const lower = input.toLowerCase();
        if (lower === "m") {
          setOnboarding((prev) => ({
            ...prev,
            editingManualModel: true,
            manualModel: prev.selectedModel,
          }));
          return;
        }
        if (lower === "c" || lower === "e" || lower === "p") {
          const task: TaskAssignment =
            lower === "c" ? "chat" : lower === "e" ? "embedding" : "completion";
          setOnboarding((prev) => ({
            ...prev,
            tasks: { ...prev.tasks, [task]: !prev.tasks[task] },
          }));
          return;
        }
        if (lower === "b") {
          setOnboarding((prev) => ({ ...prev, step: 2, error: undefined }));
          return;
        }
        if (key.return) {
          setOnboarding((prev) => ({ ...prev, step: 4, error: undefined }));
        }
        return;
      }

      if (onboarding.step === 4) {
        if (key.upArrow) {
          setOnboarding((prev) => {
            const next = Math.max(0, prev.securityCursor - 1);
            return {
              ...prev,
              securityCursor: next,
              securityProfile:
                ONBOARDING_SECURITY_PROFILES[next]?.profile ??
                prev.securityProfile,
            };
          });
          return;
        }
        if (key.downArrow) {
          setOnboarding((prev) => {
            const next = Math.min(
              ONBOARDING_SECURITY_PROFILES.length - 1,
              prev.securityCursor + 1,
            );
            return {
              ...prev,
              securityCursor: next,
              securityProfile:
                ONBOARDING_SECURITY_PROFILES[next]?.profile ??
                prev.securityProfile,
            };
          });
          return;
        }
        const lower = input.toLowerCase();
        if (lower === "i") {
          setOnboarding((prev) => ({
            ...prev,
            enableIndexing: !prev.enableIndexing,
          }));
          return;
        }
        if (lower === "m") {
          setOnboarding((prev) => ({
            ...prev,
            configureMcpLater: !prev.configureMcpLater,
          }));
          return;
        }
        if (lower === "b") {
          setOnboarding((prev) => ({ ...prev, step: 3, error: undefined }));
          return;
        }
        if (key.return) {
          void finishOnboarding();
        }
        return;
      }

      if (onboarding.step === "done") {
        if (input === "1" || key.return) {
          setOnboarding(initialOnboardingState());
          dispatch({ type: "screen/set", screen: "chat" });
        } else if (input === "2") {
          setOnboarding(initialOnboardingState());
        } else if (input === "3") {
          setOnboarding(initialOnboardingState());
          dispatch({ type: "screen/set", screen: "config" });
        }
        return;
      }
      return;
    }

    const setupOpen = state.screen === "providers" && state.setup.open;
    if (setupOpen) {
      const index = SETUP_FIELDS.indexOf(setupField);
      const field: CursorField = {
        value: state.setup[setupField],
        cursor: setupCursor,
      };
      const apply = (next: CursorField) => {
        setSetupCursor(next.cursor);
        dispatch({
          type: "setup/change",
          field: setupField,
          value: next.value,
        });
      };
      const selectField = (nextField: SetupField) => {
        setSetupField(nextField);
        setSetupCursor(state.setup[nextField].length);
      };
      if (key.leftArrow) {
        apply(moveCursor(field, "left"));
        return;
      }
      if (key.rightArrow) {
        apply(moveCursor(field, "right"));
        return;
      }
      if (isHomeKey(input)) {
        apply(moveCursor(field, "home"));
        return;
      }
      if (isEndKey(input)) {
        apply(moveCursor(field, "end"));
        return;
      }
      if (key.tab) {
        selectField(SETUP_FIELDS[(index + 1) % SETUP_FIELDS.length]);
        return;
      }
      if (key.return) {
        if (setupField === "model") void saveEndpoint();
        else
          selectField(
            SETUP_FIELDS[Math.min(index + 1, SETUP_FIELDS.length - 1)],
          );
        return;
      }
      if (key.backspace || (key.delete && !key.meta)) {
        apply(deleteBeforeCursor(field));
        return;
      }
      if (key.delete && key.meta) {
        apply(deleteAtCursor(field));
        return;
      }
      if (
        input.length > 0 &&
        !key.ctrl &&
        !key.meta &&
        !input.startsWith("\x1b")
      ) {
        const clean = sanitizePaste(input);
        if (clean.length > 0) apply(insertAtCursor(field, clean));
        return;
      }
      return;
    }

    if (
      input === "?" &&
      !state.busy &&
      (state.screen !== "chat" || state.input === "")
    ) {
      setAdvancedHelp((shown) => !shown);
      dispatch({ type: "screen/set", screen: "help" });
      return;
    }

    if (diagnosticsOpen) {
      if (key.return || input.toLowerCase() === "q") {
        setDiagnosticsOpen(false);
        return;
      }
      if (input.toLowerCase() === "r") {
        openDiagnostics();
        return;
      }
      if (input.toLowerCase() === "v") {
        void runtime
          .validate()
          .then((lines) => {
            dispatch({
              type: "diagnostics/set",
              lines: lines.length ? lines : ["configuration is valid"],
            });
            dispatch({ type: "status/set", text: "Validation complete" });
          })
          .catch((err: unknown) =>
            dispatch({
              type: "status/set",
              text: err instanceof Error ? err.message : String(err),
            }),
          );
        return;
      }
      return;
    }

    if (
      key.tab &&
      !(
        state.screen === "config" &&
        (Boolean(inlineEdit) || settingsSearch.active)
      )
    ) {
      dispatch({ type: "screen/next" });
      return;
    }
    if (
      !modelPicker.open &&
      !inlineEdit &&
      !setupOpen &&
      !diagnosticsOpen &&
      !(state.screen === "config" && settingsSearch.active)
    ) {
      if (key.ctrl && key.rightArrow) {
        dispatch({ type: "screen/sub-next" });
        return;
      }
      if (key.ctrl && key.leftArrow) {
        dispatch({ type: "screen/sub-prev" });
        return;
      }
      const canUseBracketSubNav =
        state.screen !== "chat" && state.screen !== "sessions";
      if (canUseBracketSubNav && input === "]") {
        dispatch({ type: "screen/sub-next" });
        return;
      }
      if (canUseBracketSubNav && input === "[") {
        dispatch({ type: "screen/sub-prev" });
        return;
      }
    }

    if (state.screen === "chat") {
      if (key.pageUp) {
        dispatch({
          type: "transcript/scroll",
          delta: -viewportLines,
        });
        return;
      }
      if (key.pageDown) {
        dispatch({
          type: "transcript/scroll",
          delta: viewportLines,
        });
        return;
      }
      if (key.ctrl && input === "u") {
        dispatch({
          type: "transcript/scroll",
          delta: -Math.max(1, Math.floor(viewportLines / 2)),
        });
        return;
      }
      if (key.ctrl && input === "d") {
        dispatch({
          type: "transcript/scroll",
          delta: Math.max(1, Math.floor(viewportLines / 2)),
        });
        return;
      }
      // Shift+Up / Shift+Down scroll the transcript even when the composer has text.
      if (key.meta && input === "[1;2A") {
        dispatch({ type: "transcript/scroll", delta: -3 });
        return;
      }
      if (key.meta && input === "[1;2B") {
        dispatch({ type: "transcript/scroll", delta: 3 });
        return;
      }
      // Ink 3's key object has no home/end flags and strips the leading ESC,
      // so \x1b[H arrives as "[H" with key.meta set.
      if (key.meta && (input === "[H" || input === "OH")) {
        dispatch({ type: "transcript/top" });
        return;
      }
      if (key.meta && (input === "[F" || input === "OF")) {
        dispatch({ type: "transcript/bottom" });
        return;
      }
      if (key.ctrl && input === "e") {
        if (latestActivityGroupId(state.turns)) {
          dispatch({ type: "activity/toggle-latest" });
        } else {
          setDetailsOpen((prev) => !prev);
        }
        return;
      }
      if (key.ctrl && input === "t") {
        changeVerbosity(nextVerbosity(verbosityRef.current));
        return;
      }
      if (key.ctrl && input === "o" && runtime.openExternalEditor) {
        void runtime
          .openExternalEditor(state.input)
          .then((edited) => {
            if (edited !== null) {
              dispatch({ type: "composer/replace", text: edited });
            }
          })
          .catch((err: unknown) =>
            dispatch({
              type: "status/set",
              text: err instanceof Error ? err.message : String(err),
            }),
          );
        return;
      }
      if (key.return) {
        if (shouldSubmitOnEnter({ ctrl: key.ctrl, meta: key.meta })) {
          void submit();
        } else {
          dispatch({ type: "composer/insert", text: "\n" });
        }
        return;
      }
      // In Ink 3, terminals send \x7f for Backspace, which sets key.delete
      // with key.meta === false, whereas forward Delete (\x1b[3~) sets
      // key.delete with key.meta === true.
      if (key.backspace || (key.delete && !key.meta)) {
        dispatch({ type: "composer/backspace" });
        return;
      }
      if (key.delete && key.meta) {
        dispatch({ type: "composer/delete" });
        return;
      }
      if (key.leftArrow) {
        dispatch({ type: "composer/move", move: "left" });
        return;
      }
      if (key.rightArrow) {
        dispatch({ type: "composer/move", move: "right" });
        return;
      }
      if (key.upArrow || key.downArrow) {
        if (state.input === "") {
          dispatch({
            type: "transcript/scroll",
            delta: key.upArrow ? -1 : 1,
          });
        } else if (state.composer.lines.length > 1) {
          dispatch({
            type: "composer/move",
            move: key.upArrow ? "up" : "down",
          });
        } else {
          dispatch({ type: key.upArrow ? "history/prev" : "history/next" });
        }
        return;
      }
      if (
        input.length === 0 ||
        key.ctrl ||
        key.meta ||
        input.startsWith("\x1b")
      ) {
        return;
      }
      dispatch({ type: "composer/insert", text: input });
      setCompletionIndex(0);
      return;
    }

    if (state.screen === "providers") {
      const endpoint = state.endpoints[state.cursor];
      if (modelPicker.open) {
        const candidates = endpoint
          ? filterModels(endpoint.models, modelPicker.filter)
          : [];
        if (key.escape) {
          if (modelPicker.filter) {
            setModelPicker((picker) => ({ ...picker, filter: "", cursor: 0 }));
          } else {
            setModelPicker({
              open: false,
              endpointId: "",
              filter: "",
              cursor: 0,
            });
          }
          return;
        }
        if (input === "I" && !modelPicker.filter) {
          setModelDetailsInspect((shown) => !shown);
          return;
        }
        if (input === "M" && !modelPicker.filter && endpoint) {
          setModelPicker({
            open: false,
            endpointId: "",
            filter: "",
            cursor: 0,
          });
          openSetup(endpoint);
          return;
        }
        if (key.upArrow) {
          setModelPicker((picker) => ({
            ...picker,
            cursor: Math.max(0, picker.cursor - 1),
          }));
          return;
        }
        if (key.downArrow) {
          setModelPicker((picker) => ({
            ...picker,
            cursor: Math.min(candidates.length - 1, picker.cursor + 1),
          }));
          return;
        }
        if (key.return) {
          const model = candidates[modelPicker.cursor];
          if (endpoint && model) {
            setModelPicker({
              open: false,
              endpointId: "",
              filter: "",
              cursor: 0,
            });
            void runtime
              .selectModel(endpoint.id, model)
              .then((message) => {
                dispatch({
                  type: "model/select",
                  endpointId: endpoint.id,
                  model,
                });
                dispatch({ type: "status/set", text: message });
              })
              .catch((err: unknown) =>
                dispatch({
                  type: "status/set",
                  text: err instanceof Error ? err.message : String(err),
                }),
              );
          }
          return;
        }
        if (key.backspace || key.delete) {
          setModelPicker((picker) => ({
            ...picker,
            filter: picker.filter.slice(0, -1),
            cursor: 0,
          }));
          return;
        }
        if (
          input.length > 0 &&
          !key.ctrl &&
          !key.meta &&
          !input.startsWith("\x1b")
        ) {
          if (
            input.length === 1 &&
            /^[1-9]$/.test(input) &&
            !modelPicker.filter
          ) {
            const model = candidates[Number(input) - 1];
            if (endpoint && model) {
              setModelPicker({
                open: false,
                endpointId: "",
                filter: "",
                cursor: 0,
              });
              void runtime
                .selectModel(endpoint.id, model)
                .then((message) => {
                  dispatch({
                    type: "model/select",
                    endpointId: endpoint.id,
                    model,
                  });
                  dispatch({ type: "status/set", text: message });
                })
                .catch((err: unknown) =>
                  dispatch({
                    type: "status/set",
                    text: err instanceof Error ? err.message : String(err),
                  }),
                );
            }
            return;
          }
          const clean = sanitizePaste(input);
          if (clean.length > 0) {
            setModelPicker((picker) => ({
              ...picker,
              filter: picker.filter + clean,
              cursor: 0,
            }));
          }
        }
        return;
      }

      if (key.upArrow) dispatch({ type: "endpoints/cursor", delta: -1 });
      else if (key.downArrow) dispatch({ type: "endpoints/cursor", delta: 1 });
      else if (input.toLowerCase() === "w") openOnboarding();
      else if (input.toLowerCase() === "a") openSetup();
      else if (input.toLowerCase() === "e" && endpoint) openSetup(endpoint);
      else if (input.toLowerCase() === "u") {
        if (endpoint) {
          setModelPicker({
            open: true,
            endpointId: endpoint.id,
            filter: "",
            cursor: Math.max(
              0,
              endpoint.models.indexOf(state.selectedModel ?? ""),
            ),
          });
        }
      } else if (input.toLowerCase() === "r") {
        void runtime
          .refreshEndpoints()
          .then((endpoints) => dispatch({ type: "endpoints/set", endpoints }))
          .catch((err: unknown) =>
            dispatch({
              type: "status/set",
              text: err instanceof Error ? err.message : String(err),
            }),
          );
      } else if (input.toLowerCase() === "p" && runtime.addPool) {
        setPoolPrompt({ kind: "create", value: "" });
      } else if (input.toLowerCase() === "o" && runtime.selectPoolScope) {
        setPoolPrompt({ kind: "select", value: "" });
      } else if (input.toLowerCase() === "t") {
        if (endpoint) {
          void runtime
            .testEndpoint(endpoint.id)
            .then((message) => dispatch({ type: "status/set", text: message }))
            .catch((err: unknown) =>
              dispatch({
                type: "status/set",
                text: err instanceof Error ? err.message : String(err),
              }),
            );
        }
      }
      return;
    }

    if (state.screen === "config") {
      const visibleDefs = getVisibleSettings(
        settingsCategory,
        settingsSearch.query,
        settingsAdvanced,
      );
      const clampedCursor =
        visibleDefs.length === 0
          ? 0
          : Math.min(Math.max(0, settingsCursor), visibleDefs.length - 1);

      if (inlineEdit) {
        const def = getSettingDefinition(inlineEdit.key);
        const control = def ? getSettingControl(def) : "text";
        if (control === "select" && def?.options && def.options.length > 0) {
          if (key.leftArrow || key.rightArrow) {
            const delta = key.leftArrow ? -1 : 1;
            const currentIdx = Math.max(
              0,
              def.options.indexOf(inlineEdit.value),
            );
            const nextOpt =
              def.options[
                (currentIdx + delta + def.options.length) % def.options.length
              ];
            setInlineEdit({
              ...inlineEdit,
              value: nextOpt,
              cursor: nextOpt.length,
              error: null,
            });
            return;
          }
          if (key.return) {
            void saveInlineSetting(inlineEdit.key, inlineEdit.value);
            return;
          }
          return;
        }
        const field: CursorField = {
          value: inlineEdit.value,
          cursor: inlineEdit.cursor,
        };
        const apply = (next: CursorField) =>
          setInlineEdit({
            ...inlineEdit,
            value: next.value,
            cursor: next.cursor,
            error: null,
          });
        if (key.leftArrow) {
          apply(moveCursor(field, "left"));
          return;
        }
        if (key.rightArrow) {
          apply(moveCursor(field, "right"));
          return;
        }
        if (isHomeKey(input)) {
          apply(moveCursor(field, "home"));
          return;
        }
        if (isEndKey(input)) {
          apply(moveCursor(field, "end"));
          return;
        }
        if (key.return) {
          void saveInlineSetting(inlineEdit.key, inlineEdit.value);
          return;
        }
        if (key.backspace || (key.delete && !key.meta)) {
          apply(deleteBeforeCursor(field));
          return;
        }
        if (key.delete && key.meta) {
          apply(deleteAtCursor(field));
          return;
        }
        if (
          input.length > 0 &&
          !key.ctrl &&
          !key.meta &&
          !input.startsWith("\x1b")
        ) {
          const clean = sanitizePaste(input);
          if (clean.length > 0) apply(insertAtCursor(field, clean));
        }
        return;
      }

      if (settingsSearch.active) {
        if (key.return) {
          setSettingsSearch((prev) => ({ ...prev, active: false }));
          return;
        }
        if (key.backspace || key.delete) {
          setSettingsSearch((prev) => ({
            ...prev,
            query: prev.query.slice(0, -1),
          }));
          setSettingsCursor(0);
          return;
        }
        if (
          input.length > 0 &&
          !key.ctrl &&
          !key.meta &&
          !input.startsWith("\x1b")
        ) {
          const clean = sanitizePaste(input);
          if (clean.length > 0) {
            setSettingsSearch((prev) => ({
              ...prev,
              query: prev.query + clean,
            }));
            setSettingsCursor(0);
          }
        }
        return;
      }

      if (key.upArrow) {
        setSettingsCursor((c) => Math.max(0, c - 1));
        return;
      }
      if (key.downArrow) {
        setSettingsCursor((c) =>
          Math.min(Math.max(0, visibleDefs.length - 1), c + 1),
        );
        return;
      }
      if (key.leftArrow || key.rightArrow) {
        const idx = SETTINGS_FILTER_TABS.indexOf(settingsCategory);
        const delta = key.leftArrow ? -1 : 1;
        setSettingsCategory(
          SETTINGS_FILTER_TABS[
            (idx + delta + SETTINGS_FILTER_TABS.length) %
              SETTINGS_FILTER_TABS.length
          ],
        );
        setSettingsCursor(0);
        return;
      }
      if (/^[1-6]$/.test(input)) {
        const target = SETTINGS_FILTER_TABS[Number(input) - 1];
        if (target) {
          setSettingsCategory(target);
          setSettingsCursor(0);
        }
        return;
      }
      if (input === "/") {
        setSettingsSearch((prev) => ({ ...prev, active: true }));
        return;
      }
      if (input.toLowerCase() === "a") {
        setSettingsAdvanced((shown) => !shown);
        setSettingsCursor(0);
        return;
      }
      if (key.return || input === " " || input.toLowerCase() === "s") {
        const selectedDef = visibleDefs[clampedCursor];
        if (!selectedDef) return;
        const control = getSettingControl(selectedDef);
        const currentRaw =
          mergedConfigEntries.find((entry) => entry.key === selectedDef.key)
            ?.value ?? "";
        const effectiveValue =
          currentRaw !== "" ? currentRaw : String(selectedDef.default ?? "");
        if (control === "toggle" && (key.return || input === " ")) {
          const nextValue = effectiveValue === "true" ? "false" : "true";
          void saveInlineSetting(selectedDef.key, nextValue);
          return;
        }
        if (
          control === "select" &&
          selectedDef.options?.length &&
          input === " "
        ) {
          const idx = Math.max(0, selectedDef.options.indexOf(effectiveValue));
          const nextValue =
            selectedDef.options[(idx + 1) % selectedDef.options.length];
          void saveInlineSetting(selectedDef.key, nextValue);
          return;
        }
        const initialValue = control === "select" ? effectiveValue : currentRaw;
        setInlineEdit({
          key: selectedDef.key,
          value: initialValue,
          cursor: initialValue.length,
          error: null,
        });
        return;
      }
      if (input.toLowerCase() === "i") {
        if (runtime.editConfig) {
          void runtime
            .editConfig()
            .then((message) => dispatch({ type: "status/set", text: message }))
            .catch((err: unknown) =>
              dispatch({
                type: "status/set",
                text: err instanceof Error ? err.message : String(err),
              }),
            );
        }
        return;
      }
      if (input.toLowerCase() === "v") {
        setDiagnosticsOpen(true);
        void runtime
          .validate()
          .then((lines) => {
            dispatch({
              type: "diagnostics/set",
              lines: lines.length ? lines : ["configuration is valid"],
            });
            dispatch({ type: "status/set", text: "Validation complete" });
          })
          .catch((err: unknown) =>
            dispatch({
              type: "status/set",
              text: err instanceof Error ? err.message : String(err),
            }),
          );
      } else if (input.toLowerCase() === "d") {
        openDiagnostics();
      } else if (input.toLowerCase() === "e") {
        void runtime
          .exportRedacted()
          .then(() =>
            dispatch({ type: "status/set", text: "Redacted export ready" }),
          )
          .catch((err: unknown) =>
            dispatch({
              type: "status/set",
              text: err instanceof Error ? err.message : String(err),
            }),
          );
      }
      return;
    }

    if (state.screen === "sessions") {
      const selected = state.sessions[state.sessionCursor];
      if (key.upArrow) dispatch({ type: "sessions/cursor", delta: -1 });
      else if (key.downArrow) dispatch({ type: "sessions/cursor", delta: 1 });
      else if (key.return && selected) void resumeSession(selected.id);
      else if (key.ctrl && input === "u") {
        dispatch({ type: "sessions/filter", value: "" });
      } else if (state.sessionFilter === "" && selected && input === "N") {
        setSessionPrompt({ kind: "rename", value: selected.label });
      } else if (state.sessionFilter === "" && selected && input === "F") {
        setSessionPrompt({ kind: "fork", value: `${selected.label} fork` });
      } else if (
        state.sessionFilter === "" &&
        selected &&
        (key.delete || input === "D")
      ) {
        void sessionOperation("delete");
      } else if (
        state.sessionFilter === "" &&
        selected &&
        ((key.ctrl && input === "t") || input === "T")
      ) {
        dispatch({ type: "sessions/tab/add", id: selected.id });
      } else if (state.sessionFilter === "" && input === "[") {
        dispatch({ type: "sessions/tab/move", delta: -1 });
      } else if (state.sessionFilter === "" && input === "]") {
        dispatch({ type: "sessions/tab/move", delta: 1 });
      } else if (key.backspace || key.delete) {
        dispatch({
          type: "sessions/filter",
          value: state.sessionFilter.slice(0, -1),
        });
      } else if (input.length === 1 && !key.ctrl && !key.meta) {
        dispatch({
          type: "sessions/filter",
          value: state.sessionFilter + input,
        });
      }
      return;
    }

    if (state.screen === "tasks") {
      const selected =
        state.tasks[Math.min(taskCursor, Math.max(0, state.tasks.length - 1))];
      if (key.upArrow) {
        setTaskCursor((cursor) => Math.max(0, cursor - 1));
      } else if (key.downArrow) {
        setTaskCursor((cursor) =>
          Math.min(Math.max(0, state.tasks.length - 1), cursor + 1),
        );
      } else if (key.return && selected) {
        setTaskDetailOpen((open) => !open);
      } else if (input.toLowerCase() === "a" && selected) {
        dispatch({ type: "tasks/start", sessionId: selected.sessionId });
      } else if (input.toLowerCase() === "x" && selected) {
        queuedPrompts.current.delete(selected.id);
        dispatch({
          type: "tasks/finish",
          id: selected.id,
          status: "cancelled",
        });
      }
      return;
    }

    if (state.screen === "plan") {
      if (key.return) dispatch({ type: "plan/advance" });
      else if (/^[1-9]$/.test(input)) {
        const step = state.plan[Number(input) - 1];
        if (step)
          dispatch({ type: "plan/step", id: step.id, status: "blocked" });
      }
      return;
    }

    if (state.screen === "context") {
      if (key.upArrow) {
        setTaskCursor((cursor) => Math.max(0, cursor - 1));
      } else if (key.downArrow) {
        setTaskCursor((cursor) =>
          Math.min(Math.max(0, recoverySnapshots.length - 1), cursor + 1),
        );
      } else if (key.return) {
        const snapshot = recoverySnapshots[taskCursor];
        if (snapshot) void recoveryOperation("rewind", snapshot.id);
      } else if (input.toLowerCase() === "c") {
        void recoveryOperation("checkpoint");
      } else if (input.toLowerCase() === "k") {
        void recoveryOperation("compact");
      } else if (input.toLowerCase() === "z") {
        void recoveryOperation("undo");
      } else if (input.toLowerCase() === "y") {
        void recoveryOperation("redo");
      }
      return;
    }

    if (state.screen === "usage") {
      if (key.upArrow) setTaskCursor((cursor) => Math.max(0, cursor - 1));
      else if (key.downArrow) {
        setTaskCursor((cursor) =>
          Math.min(Math.max(0, state.usage.length - 1), cursor + 1),
        );
      }
      return;
    }

    if (state.screen === "mcp") {
      const server =
        state.mcpServers[
          Math.min(mcpCursor, Math.max(0, state.mcpServers.length - 1))
        ];
      if (key.upArrow) setMcpCursor((cursor) => Math.max(0, cursor - 1));
      else if (key.downArrow) {
        setMcpCursor((cursor) =>
          Math.min(Math.max(0, state.mcpServers.length - 1), cursor + 1),
        );
      } else if (key.return && server) {
        void inspectMcp(server.name);
      } else if (input.toLowerCase() === "r" && server) {
        void restartMcp(server.name);
      } else if (input.toLowerCase() === "x" && server) {
        void disconnectMcp(server.name);
      }
      return;
    }

    if (state.screen === "review") {
      if (key.upArrow) dispatch({ type: "reviews/cursor", delta: -1 });
      else if (key.downArrow) dispatch({ type: "reviews/cursor", delta: 1 });
      else if (input.toLowerCase() === "a") {
        const selected = state.reviews[state.reviewCursor];
        if (selected) void reviewAction("accept", selected.id);
      } else if (input.toLowerCase() === "r") {
        const selected = state.reviews[state.reviewCursor];
        if (selected) void reviewAction("reject", selected.id);
      } else if (input.toLowerCase() === "f") {
        const selected = state.reviews[state.reviewCursor];
        if (selected) void reviewAction("force-accept", selected.id);
      } else if (input.toLowerCase() === "d") {
        const selected = state.reviews[state.reviewCursor];
        if (selected) void reviewAction("dismiss", selected.id);
      }
    }
  });

  const scrollableLines = Math.max(0, transcriptLines.length - viewportLines);
  const transcriptStart = Math.max(0, scrollableLines - state.scrollOffset);
  const transcriptEnd = Math.min(
    transcriptLines.length,
    transcriptStart + viewportLines,
  );
  const visible = transcriptLines.slice(transcriptStart, transcriptEnd);
  transcriptViewRef.current = {
    firstLineIndex: transcriptStart,
    visibleCount: visible.length,
  };
  const selectedChars = extractSelection(
    transcriptTextRef.current,
    selection,
  ).length;
  const endpoint = state.endpoints[state.cursor];
  const session = runtime.header.sessionId;
  const displayModel = shortModelName(
    state.selectedModel ?? runtime.header.model,
  );
  const filteredModels = endpoint
    ? filterModels(endpoint.models, modelPicker.filter)
    : [];
  const inspectedToolRecord = state.inspectedToolId
    ? state.toolRecords[state.inspectedToolId]
    : undefined;
  const toolDetails = inspectedToolRecord
    ? toolDetailLines(inspectedToolRecord, 1200)
    : [];
  const activeTabId = state.sessionTabs[state.activeSessionTab];
  const activeGroup = primaryGroupFor(state.screen);
  const breakpoint = layoutBreakpoint(termSize.columns);
  const tabLabels = layoutTabs(
    PRIMARY_GROUPS.map((group) => group.label),
    termSize.columns,
  );
  const footerProvider = (() => {
    const ep = state.endpoints.find((e) => e.id === state.selectedEndpointId);
    return ep?.name ?? ep?.provider ?? runtime.header.routingMode ?? "";
  })();
  const budget = contextBudget(state.context);
  const composerLine = (line: string, index: number): string =>
    index === state.composer.row
      ? `${line.slice(0, state.composer.col)}▌${line.slice(state.composer.col)}`
      : line;

  const { left: headerLeft, right: headerRight } = formatHeaderLine({
    columns: termSize.columns,
    workspace: runtime.header.workspace,
    mode: formatModeBadge(activeMode).toLowerCase(),
    busy: state.busy,
    model: displayModel,
    session,
  });
  const footerLine = formatResponsiveFooter({
    columns: termSize.columns,
    screen: state.screen,
    model: displayModel,
    provider: footerProvider,
    mode: formatModeBadge(activeMode).toLowerCase(),
    verbosity: state.transcriptConfig.verbosity,
    contextPercent: state.context.limit > 0 ? budget.percent : 0,
  });
  return (
    <Box flexDirection="column" height="100%" width="100%">
      <Box justifyContent="space-between" paddingX={1}>
        <Text color={palette.muted}>{headerLeft}</Text>
        {headerRight ? <Text color={palette.muted}>{headerRight}</Text> : null}
      </Box>

      <Box
        paddingX={1}
        flexDirection={breakpoint === "compact" ? "column" : "row"}
        justifyContent="space-between"
      >
        <Box>
          {PRIMARY_GROUPS.map((group, index) => (
            <Box key={group.id} marginRight={2}>
              <Text
                bold={activeGroup.id === group.id}
                color={
                  activeGroup.id === group.id ? palette.accent : palette.muted
                }
              >
                {`${index + 1} ${tabLabels[index]}`}
              </Text>
            </Box>
          ))}
        </Box>
        {activeGroup.screens.length > 1 && (
          <Box>
            {activeGroup.screens.map((sub, idx) => (
              <Text
                key={sub}
                bold={state.screen === sub}
                color={state.screen === sub ? palette.accent : palette.muted}
              >
                {`${idx > 0 ? " · " : ""}${SCREEN_LABELS[sub]}`}
              </Text>
            ))}
          </Box>
        )}
      </Box>

      {state.screen === "chat" && (
        <Box flexDirection="column" flexGrow={1} paddingX={1}>
          <Box flexDirection="column" flexGrow={1} minHeight={6}>
            {visible.length === 0 ? (
              <Text color={palette.muted}>
                Ask anything. /help for commands.
              </Text>
            ) : (
              visible.map((line, index) =>
                renderTurnLine(
                  line,
                  palette,
                  splitLineSelection(
                    transcriptStart + index,
                    lineDisplayText(line),
                    selection,
                  ),
                ),
              )
            )}
            {(state.scrollOffset > 0 ||
              state.unseen > 0 ||
              state.truncated) && (
              <Text color={palette.muted}>
                {`${state.scrollOffset > 0 ? "(scrolled) " : ""}${state.unseen > 0 ? `↓ ${state.unseen} new ` : ""}${state.truncated ? "(older turns trimmed)" : ""}`.trim()}
              </Text>
            )}
          </Box>
          {inspectedToolRecord && (
            <Panel
              title="Tool detail (Ctrl-E / Esc to close)"
              palette={palette}
            >
              {toolDetails.map((line) => (
                <Box key={line.label} flexDirection="column">
                  <Text bold color={palette.accent}>
                    {line.label}
                  </Text>
                  <Text color={palette.text}>{line.value || "(empty)"}</Text>
                </Box>
              ))}
            </Panel>
          )}
          {!inspectedToolRecord && detailsOpen && (
            <Panel
              title="Details & diagnostics (Ctrl-E / Esc to close)"
              palette={palette}
            >
              <OperationalTelemetrySummary
                op={state.operationalStatus}
                diagLogs={diagLogs}
                palette={palette}
                columns={termSize.columns}
              />
            </Panel>
          )}
          {suggestions.length > 0 && (
            <Box
              flexDirection="column"
              borderStyle="round"
              borderColor={palette.accent}
              paddingX={1}
            >
              <Text bold color={palette.panelTitle}>
                Commands — ↑↓ select · Tab/Enter accept · Esc dismiss
              </Text>
              {suggestions.slice(0, 8).map((suggestion, index) => (
                <Text
                  key={suggestion.name}
                  color={
                    index === completionIndex ? palette.accent : palette.muted
                  }
                  bold={index === completionIndex}
                >
                  {`${index === completionIndex ? "▸" : " "} ${suggestion.name} — ${suggestion.description}`}
                </Text>
              ))}
            </Box>
          )}
          {approval && (
            <ApprovalPanel
              description={truncate(
                approval.description,
                Math.max(20, termSize.columns - 8),
              )}
              preview={approval.preview}
              hint={approvalHintForPolicy(
                state.operationalStatus.permissions.profile,
              )}
              policyProfile={state.operationalStatus.permissions.profile}
              columns={termSize.columns}
              palette={palette}
            />
          )}
          <ChatComposer
            palette={palette}
            railColor={
              approval || state.busy ? palette.warning : palette.accent
            }
            placeholder={chatPlaceholder(state.busy)}
            lines={
              state.input === ""
                ? [""]
                : state.composer.lines.map((line, index) =>
                    composerLine(line, index),
                  )
            }
            badge={formatModeBadge(activeMode)}
            busy={state.busy}
            queuedCount={
              [...queuedPrompts.current.values()].filter(
                (entry) => entry.status === "queued",
              ).length
            }
            hint={chatHint(state.busy, termSize.columns)}
            columns={termSize.columns}
          />
        </Box>
      )}

      {state.screen === "providers" && (
        <Panel title="Models" palette={palette}>
          <Text color={palette.muted}>
            ↑↓ select · U pick model · W onboarding · R refresh · E edit · A add
            · T test · ? help
          </Text>
          {onboarding.open ? (
            <OnboardingScreen
              state={onboarding}
              hasExisting={state.endpoints.length > 0}
              columns={termSize.columns}
              palette={palette}
            />
          ) : (
            <>
              <Box flexDirection="column" marginTop={1}>
                <Text bold color={palette.text}>
                  {`Active model: ${state.selectedModel ? modelLabel(state.selectedModel) : (runtime.header.model ?? "none")}${(() => {
                    const activeEp = state.endpoints.find(
                      (ep) => ep.id === state.selectedEndpointId,
                    );
                    return activeEp
                      ? ` · ${activeEp.name} (${activeEp.provider})`
                      : "";
                  })()}`}
                </Text>
                <Text color={palette.accent}>
                  {`Routing: ${state.operationalStatus.routing.mode}${state.operationalStatus.routing.reason ? ` (${state.operationalStatus.routing.reason})` : ""}`}
                </Text>
              </Box>
              {state.endpoints.length === 0 ? (
                <Text color={palette.warning}>
                  No providers configured. Press W for onboarding or A to add
                  one.
                </Text>
              ) : (
                state.endpoints.map((item: EndpointSummary, index) => {
                  const active = index === state.cursor;
                  const selectedModel =
                    item.id === state.selectedEndpointId
                      ? (state.selectedModel ?? item.models[0])
                      : item.models[0];
                  return (
                    <Box key={item.id} flexDirection="column" marginTop={1}>
                      <Text
                        bold={active}
                        color={active ? palette.accent : palette.text}
                      >
                        {`${active ? "▸" : " "} ${item.name} (${item.provider})`}
                      </Text>
                      <Text color={palette.muted}>
                        {`  ${truncate(item.baseUrl, 54)} · ${selectedModel ? modelLabel(selectedModel) : "no models"}`}
                      </Text>
                      {item.id === state.selectedEndpointId &&
                        state.selectedModel &&
                        !item.models.includes(state.selectedModel) && (
                          <Text
                            color={palette.warning}
                          >{`  ⚠ assigned model missing: ${state.selectedModel}`}</Text>
                        )}
                    </Box>
                  );
                })
              )}
              {modelPicker.open && endpoint && (
                <Box
                  flexDirection="column"
                  marginTop={1}
                  borderStyle="round"
                  borderColor={palette.border}
                  paddingX={1}
                >
                  <Text bold color={palette.panelTitle}>
                    {`Select model — ${endpoint.name}`}
                  </Text>
                  <Text color={palette.muted}>
                    {`filter: ${modelPicker.filter || "(type to filter)"} · 1-9 quick pick · ↑↓ · Enter select · I details · M manual · Esc clear`}
                  </Text>
                  {filteredModels.slice(0, 12).map((model, index) => {
                    const selected = index === modelPicker.cursor;
                    const active =
                      endpoint.id === state.selectedEndpointId &&
                      model === state.selectedModel;
                    const detail = endpoint.modelDetails?.[model];
                    return (
                      <Box key={model} flexDirection="column">
                        <Text
                          bold={selected}
                          color={selected ? palette.accent : palette.text}
                        >
                          {`${selected ? "▸" : " "} ${index + 1}. ${modelLabel(model)}${active ? " ✓" : ""}`}
                        </Text>
                        {modelDetailsInspect && detail && (
                          <Text color={palette.muted}>
                            {`    pinned=${detail.pinned ? "yes" : "no"} ctx=${detail.context ?? "unknown"} evidence=${detail.evidence ?? "none"} status=${detail.status ?? "unknown"}`}
                          </Text>
                        )}
                      </Box>
                    );
                  })}
                  {filteredModels.length === 0 && (
                    <Text color={palette.warning}>No matching models.</Text>
                  )}
                </Box>
              )}
              {!onboarding.open && state.setup.open && (
                <Box
                  flexDirection="column"
                  marginTop={1}
                  borderStyle="round"
                  borderColor={palette.border}
                  paddingX={1}
                >
                  <Text bold color={palette.panelTitle}>
                    {editingEndpointId ? "Edit endpoint" : "New endpoint"}
                  </Text>
                  {SETUP_FIELDS.map((field) => {
                    const prefix = `${field === setupField ? "▸" : " "} ${field}: `;
                    if (field !== setupField) {
                      return (
                        <Text key={field} color={palette.muted}>
                          {`${prefix}${formatSetupValue(field, state.setup[field])}`}
                        </Text>
                      );
                    }
                    const segments = cursorSegments(
                      formatSetupValue(field, state.setup[field]),
                      setupCursor,
                    );
                    return (
                      <Text key={field} color={palette.accent}>
                        {prefix}
                        {segments.before}
                        <Text inverse>{segments.at}</Text>
                        {segments.after}
                      </Text>
                    );
                  })}
                  {state.setup.error && (
                    <Text color={palette.error}>{state.setup.error}</Text>
                  )}
                  <Text color={palette.muted}>
                    ←→ move · Home/End · Tab next field · Enter next/save · Esc
                    cancel
                  </Text>
                </Box>
              )}
              {!onboarding.open && endpoint && (
                <Text
                  color={palette.muted}
                >{`Selected: ${endpoint.name} · ${state.selectedModel ?? "no model"}`}</Text>
              )}
            </>
          )}
        </Panel>
      )}

      {state.screen === "config" && !diagnosticsOpen && (
        <Panel title="Settings" palette={palette}>
          <SettingsScreen
            category={settingsCategory}
            entries={mergedConfigEntries}
            mcpServers={state.mcpServers}
            workspace={runtime.header.workspace}
            routingMode={runtime.header.routingMode ?? "auto"}
            model={state.selectedModel ?? runtime.header.model}
            policyProfile={state.operationalStatus.permissions.profile}
            columns={termSize.columns}
            palette={palette}
            selectedIndex={settingsCursor}
            searchQuery={settingsSearch.query}
            searchActive={settingsSearch.active}
            advanced={settingsAdvanced}
            inlineEdit={inlineEdit}
            inlineEditSegments={inlineEditSegments}
          />
        </Panel>
      )}

      {diagnosticsOpen && (
        <Panel title="Diagnostics" palette={palette}>
          <Text color={palette.muted}>
            R re-run doctor · V validate config · Esc/Enter close
          </Text>
          {doctorLines.length === 0 && state.diagnostics.length === 0 ? (
            <Text color={palette.muted}>Running diagnostics…</Text>
          ) : (
            <Box flexDirection="column" marginTop={1}>
              {(state.diagnostics.length > 0 ? state.diagnostics : doctorLines)
                .slice(-20)
                .map((line, index) => (
                  <Text key={`${index}-${line}`} color={palette.text}>
                    {truncate(line, Math.max(32, termSize.columns - 6))}
                  </Text>
                ))}
            </Box>
          )}
        </Panel>
      )}

      {state.screen === "sessions" && (
        <Panel title="Sessions" palette={palette}>
          <Text color={palette.muted}>
            N rename · F fork · D delete · T tab · [/] switch tab · Enter resume
            · type to filter
          </Text>
          {state.sessionTabs.length > 0 && (
            <Text color={palette.muted}>
              {`tabs: ${state.sessionTabs
                .map(
                  (id, index) =>
                    `${index === state.activeSessionTab ? "[" : " "}${id}${index === state.activeSessionTab ? "]" : ""}`,
                )
                .join(" ")}`}
            </Text>
          )}
          {activeTabId && (
            <Text color={palette.accent}>
              {`lineage: ${sessionLineage(state.sessions, activeTabId)
                .map((item) => item.label)
                .join(" → ")}`}
            </Text>
          )}
          <Text color={palette.accent}>
            {state.sessionFilter
              ? `filter: ${state.sessionFilter}▌`
              : "filter: ▌"}
          </Text>
          {visibleSessions.length === 0 ? (
            <Text color={palette.warning}>
              {state.sessionFilter
                ? "No sessions match this filter."
                : "No stored sessions in this workspace."}
            </Text>
          ) : (
            visibleSessions.map((item: TuiSessionSummary, index) => (
              <Text
                key={item.id}
                bold={index === state.sessionCursor}
                color={
                  index === state.sessionCursor ? palette.accent : palette.text
                }
              >
                {`${index === state.sessionCursor ? "▸" : " "} ${item.id} — ${truncate(item.label, 44)} · ${item.updatedAt}${item.parentId ? ` · child of ${item.parentId}` : ""}${item.preview ? ` · ${truncate(item.preview, 40)}` : ""}`}
              </Text>
            ))
          )}
        </Panel>
      )}

      {state.screen === "review" && (
        <Panel title="Review" palette={palette}>
          <Text color={palette.muted}>
            ↑↓ select · A accept · R reject · F force-apply · D keep local file
            · Tab screen · Esc chat
          </Text>
          {state.reviews.length === 0 ? (
            <Text color={palette.warning}>No recorded edits to review.</Text>
          ) : (
            state.reviews.map((item: TuiReviewSummary, index) => (
              <Text
                key={item.id}
                bold={index === state.reviewCursor}
                color={
                  item.status === "conflicting"
                    ? palette.error
                    : index === state.reviewCursor
                      ? palette.accent
                      : palette.text
                }
              >
                {`${index === state.reviewCursor ? "▸" : " "} ${item.id} [${item.status}] ${item.files} file(s) — ${truncate(item.summary, 54)}`}
              </Text>
            ))
          )}
          {state.reviews[state.reviewCursor]?.conflictReasons && (
            <Box flexDirection="column" marginTop={1}>
              <Text bold color={palette.error}>
                Conflict detected (use F to force apply or D to keep your file):
              </Text>
              {Object.entries(
                state.reviews[state.reviewCursor].conflictReasons ?? {},
              ).map(([filePath, reason]) => (
                <Text key={filePath} color={palette.warning}>
                  {`• ${filePath}: ${reason}`}
                </Text>
              ))}
            </Box>
          )}
          {state.reviews[state.reviewCursor]?.diffs?.map((file) => (
            <Box key={file.path} flexDirection="column" marginTop={1}>
              <Text bold color={palette.accent}>
                {file.path}
              </Text>
              {file.diff
                .split("\n")
                .slice(0, 40)
                .map((line, index) => (
                  <Text
                    key={`${file.path}:${index}`}
                    color={
                      line.startsWith("+")
                        ? palette.success
                        : line.startsWith("-")
                          ? palette.error
                          : palette.muted
                    }
                  >
                    {line.length > 0 ? line : " "}
                  </Text>
                ))}
            </Box>
          ))}
        </Panel>
      )}

      {state.screen === "tasks" && (
        <Panel title="Agents & tasks" palette={palette}>
          <Text color={palette.muted}>
            ↑↓ select · Enter details · A start · X cancel · background tasks
            stay queued per session
          </Text>
          {state.tasks.length === 0 ? (
            <Text color={palette.warning}>No tasks yet.</Text>
          ) : (
            state.tasks.map((task, index) => {
              const icon =
                task.status === "running"
                  ? "⠋"
                  : task.status === "done"
                    ? "✓"
                    : task.status === "failed"
                      ? "✗"
                      : "○";
              const elapsed = formatTaskElapsed(
                task.startedAt,
                task.finishedAt,
              );
              return (
                <Text
                  key={task.id}
                  bold={index === taskCursor}
                  color={
                    task.status === "failed"
                      ? palette.error
                      : index === taskCursor
                        ? palette.accent
                        : palette.text
                  }
                >
                  {truncate(
                    `${index === taskCursor ? "▸" : " "} ${icon} ${task.label} [${task.status}]${task.background ? " · background" : ""}${elapsed ? ` · ${elapsed}` : ""}`,
                    Math.max(32, termSize.columns - 6),
                  )}
                </Text>
              );
            })
          )}
          {taskDetailOpen &&
            state.tasks[
              Math.min(taskCursor, Math.max(0, state.tasks.length - 1))
            ] && (
              <Box
                flexDirection="column"
                marginTop={1}
                borderStyle="round"
                borderColor={palette.border}
                paddingX={1}
              >
                {(() => {
                  const selected =
                    state.tasks[
                      Math.min(taskCursor, Math.max(0, state.tasks.length - 1))
                    ];
                  const elapsed = formatTaskElapsed(
                    selected.startedAt,
                    selected.finishedAt,
                  );
                  return (
                    <>
                      <Text bold color={palette.panelTitle}>
                        {`Task: ${selected.label} (${selected.id})`}
                      </Text>
                      <Text color={palette.text}>
                        {`session: ${selected.sessionId} · status: ${selected.status} · created: ${selected.createdAt}`}
                      </Text>
                      {selected.startedAt && (
                        <Text color={palette.muted}>
                          {`started: ${selected.startedAt}${selected.finishedAt ? ` · finished: ${selected.finishedAt}` : ""}${elapsed ? ` · elapsed: ${elapsed}` : ""}`}
                        </Text>
                      )}
                    </>
                  );
                })()}
              </Box>
            )}
          {Object.entries(state.sessionExecutions).map(([id, status]) => (
            <Text key={id} color={palette.muted}>
              {`${id}: ${status}`}
            </Text>
          ))}
          {teamRuns.length > 0 && (
            <Box flexDirection="column" marginTop={1}>
              <Text bold color={palette.panelTitle}>
                Team runs
              </Text>
              {teamRuns.slice(0, 4).map((run) => (
                <Box key={run.runId} flexDirection="column">
                  <Text color={palette.text}>
                    {truncate(
                      `${run.teamName} (${run.runId}) · ${run.status} · ${run.totalTokens} tok`,
                      Math.max(32, termSize.columns - 6),
                    )}
                  </Text>
                  {run.agents.map((ag) => (
                    <Text key={ag.id} color={palette.muted}>
                      {truncate(
                        `  ${ag.name} [${ag.status}]${ag.model ? ` ${ag.model}` : ""}${ag.currentTool ? ` · ${ag.currentTool}` : ""}${ag.worktreeDiff ? " · worktree diff (review only)" : ""}`,
                        Math.max(32, termSize.columns - 8),
                      )}
                    </Text>
                  ))}
                </Box>
              ))}
            </Box>
          )}
        </Panel>
      )}

      {state.screen === "plan" && (
        <Panel title="Execution plan" palette={palette}>
          <Text color={palette.muted}>
            Live tool steps · Enter advance · 1-9 mark blocked
          </Text>
          <Text color={palette.accent}>
            {`${planProgress(state.plan).done}/${planProgress(state.plan).total} · ${planProgress(state.plan).percent}%`}
          </Text>
          {state.plan.length === 0 ? (
            <Text color={palette.warning}>No plan yet — run a prompt.</Text>
          ) : (
            state.plan.map((step, index) => (
              <Text key={step.id} color={palette.text}>
                {`${index + 1}. [${step.status}] ${step.text}`}
              </Text>
            ))
          )}
        </Panel>
      )}

      {state.screen === "context" && (
        <Panel title="Context" palette={palette}>
          <Text color={palette.muted}>
            C checkpoint · K compact · ↑↓ snapshot · Enter rewind · Z undo · Y
            redo
          </Text>
          <Text bold color={palette.accent}>
            {`${contextBudget(state.context).bar} ${contextBudget(state.context).percent}%`}
          </Text>
          <Text color={palette.text}>
            {`${contextBudget(state.context).used}/${state.context.limit} tokens · ${contextBudget(state.context).remaining} remaining · ${state.context.messages} messages · ${state.context.model}`}
          </Text>
          <Text bold color={palette.panelTitle}>
            Compaction history
          </Text>
          {state.context.compactions.length === 0 ? (
            <Text color={palette.muted}>No checkpoints yet.</Text>
          ) : (
            state.context.compactions.map((entry, index) => (
              <Text key={`${entry.at}-${index}`} color={palette.text}>
                {`${entry.label} · ${entry.at} · ${entry.elided} elided`}
              </Text>
            ))
          )}
          <Text bold color={palette.panelTitle}>
            Recovery snapshots
          </Text>
          {recoverySnapshots.length === 0 ? (
            <Text color={palette.muted}>No snapshots yet.</Text>
          ) : (
            recoverySnapshots.map((snapshot, index) => (
              <Text
                key={snapshot.id}
                bold={index === taskCursor}
                color={index === taskCursor ? palette.accent : palette.text}
              >
                {`${index === taskCursor ? "▸" : " "} ${snapshot.label} — ${snapshot.at}${canUndo(state.recovery) && state.recovery.present.id === snapshot.id ? " (present)" : ""}`}
              </Text>
            ))
          )}
          <Text color={palette.muted}>
            {`undo=${canUndo(state.recovery)} redo=${canRedo(state.recovery)}`}
          </Text>
          <Text bold color={palette.panelTitle}>
            Operational telemetry & diagnostics
          </Text>
          <OperationalTelemetrySummary
            op={state.operationalStatus}
            diagLogs={diagLogs}
            palette={palette}
            columns={termSize.columns}
          />
        </Panel>
      )}

      {state.screen === "usage" && (
        <Panel title="Usage & cost" palette={palette}>
          <Text color={palette.muted}>↑↓ select a turn</Text>
          <Text color={palette.accent}>
            {`${usageTotals(state.usage).turns} turns · in=${usageTotals(state.usage).inputTokens} out=${usageTotals(state.usage).outputTokens} cache=${usageTotals(state.usage).cacheReadTokens}/${usageTotals(state.usage).cacheWriteTokens} · ${usageTotals(state.usage).costKnown ? `$${usageTotals(state.usage).costUsd.toFixed(4)}` : `$${usageTotals(state.usage).costUsd.toFixed(4)} (+unknown)`} · ${usageTotals(state.usage).latencyMs}ms`}
          </Text>
          {state.usage.length === 0 ? (
            <Text color={palette.warning}>No usage recorded yet.</Text>
          ) : (
            state.usage.map((record, index) => (
              <Text
                key={`${record.at}-${index}`}
                bold={index === taskCursor}
                color={index === taskCursor ? palette.accent : palette.text}
              >
                {`${index === taskCursor ? "▸" : " "} ${formatIstTimestamp(record.at)} — ${usageLine(record)}`}
              </Text>
            ))
          )}
        </Panel>
      )}

      {state.screen === "mcp" && (
        <Panel title="MCP servers" palette={palette}>
          <Text color={palette.muted}>
            ↑↓ select · Enter inspect tools · R restart · X disconnect
          </Text>
          {state.mcpServers.length === 0 ? (
            <Text color={palette.warning}>No MCP servers configured.</Text>
          ) : (
            state.mcpServers.map((server, index) => (
              <Box key={server.name} flexDirection="column">
                <Text
                  bold={index === mcpCursor}
                  color={
                    server.health === "healthy"
                      ? palette.success
                      : server.health === "down"
                        ? palette.error
                        : palette.warning
                  }
                >
                  {truncate(
                    `${index === mcpCursor ? "▸" : " "} ${mcpSummary(server)}${server.authState ? ` · auth:${server.authState}` : ""}${index === mcpCursor ? "  ← R restart · X disconnect" : ""}`,
                    Math.max(32, termSize.columns - 6),
                  )}
                </Text>
                {mcpInspected?.name === server.name && (
                  <Box flexDirection="column" paddingLeft={2}>
                    <Text color={palette.muted}>
                      {`tools (${mcpInspected.tools.length}): ${mcpInspected.tools.length > 0 ? mcpInspected.tools.join(", ") : "(none registered)"}`}
                    </Text>
                  </Box>
                )}
              </Box>
            ))
          )}
        </Panel>
      )}

      {state.screen === "help" && (
        <Panel title="Help" palette={palette}>
          <Text bold color={palette.panelTitle}>
            Essentials
          </Text>
          <Text color={palette.text}>
            Ctrl-P — command palette · Ctrl-O — edit prompt in $EDITOR
          </Text>
          <Text color={palette.text}>
            Tab — cycle screens · Esc — return to chat
          </Text>
          <Text color={palette.text}>
            Enter — submit · Ctrl-Enter — newline · Ctrl-C — abort or exit
          </Text>
          <Text color={palette.text}>
            Providers: U pick model · E edit · A add · T test · R refresh · P
            pool · O scope
          </Text>
          <Text color={palette.text}>
            Sessions: type to filter, Enter resume · Review: A accept, R reject
          </Text>
          {advancedHelp ? (
            <>
              <Text bold color={palette.panelTitle}>
                Advanced
              </Text>
              <Text color={palette.muted}>
                PgUp/PgDn — scroll transcript · Home/End — oldest/newest
              </Text>
              <Text color={palette.muted}>
                Drag in Session — select text (release copies) · Ctrl+Shift+C —
                copy selection
              </Text>
              <Text color={palette.muted}>
                Up/Down — transcript scroll or prompt history
              </Text>
              <Text color={palette.muted}>
                Ctrl-E — expand or collapse the latest activity group
              </Text>
              <Text color={palette.muted}>
                Ctrl-T — cycle transcript verbosity (low / medium / high)
              </Text>
              <Text color={palette.muted}>
                Config: S set value · I editor · V validate · D doctor · E
                export
              </Text>
              {Object.entries(CHAT_COMMAND_HELP).map(([name, desc]) => (
                <Text key={name} color={palette.muted}>
                  {name} — {desc}
                </Text>
              ))}
            </>
          ) : (
            <Text color={palette.muted}>
              ? — show scrollback, config and slash commands
            </Text>
          )}
        </Panel>
      )}

      {state.paletteOpen &&
        (() => {
          const maxIdx = Math.max(0, visiblePaletteActions.length - 1);
          const cursor = Math.min(state.paletteCursor, maxIdx);
          const windowSize = 10;
          const start = Math.max(
            0,
            Math.min(
              cursor - windowSize + 1,
              visiblePaletteActions.length - windowSize,
            ),
          );
          const slice = visiblePaletteActions.slice(start, start + windowSize);
          const countLabel =
            visiblePaletteActions.length > windowSize
              ? ` (${cursor + 1}/${visiblePaletteActions.length})`
              : "";
          return (
            <Box
              flexDirection="column"
              borderStyle="round"
              borderColor={palette.accent}
              paddingX={1}
            >
              <Text bold color={palette.panelTitle}>
                {`Command palette — ${state.paletteQuery || "type to search"}▌${countLabel}`}
              </Text>
              {slice.map((action, offset) => {
                const index = start + offset;
                const active = index === cursor;
                return (
                  <Text
                    key={action.id}
                    bold={active}
                    color={active ? palette.accent : palette.muted}
                  >
                    {truncate(
                      `${active ? "▸" : " "} ${action.label} — ${action.description}`,
                      Math.max(24, termSize.columns - 6),
                    )}
                  </Text>
                );
              })}
              {visiblePaletteActions.length === 0 && (
                <Text color={palette.warning}>No matching actions.</Text>
              )}
            </Box>
          );
        })()}
      {poolPrompt && (
        <Box
          flexDirection="column"
          borderStyle="round"
          borderColor={palette.accent}
          paddingX={1}
        >
          <Text bold color={palette.panelTitle}>
            {poolPrompt.kind === "create"
              ? "Create endpoint pool"
              : "Select routing pool"}
          </Text>
          <Text color={palette.muted}>
            {poolPrompt.kind === "create"
              ? "name:endpoint-id,endpoint-id"
              : "pool id or name"}
          </Text>
          <Text color={palette.text}>{`${poolPrompt.value}▌`}</Text>
          <Text color={palette.muted}>Enter confirm · Esc cancel</Text>
        </Box>
      )}
      {sessionPrompt && (
        <Box
          flexDirection="column"
          borderStyle="round"
          borderColor={palette.accent}
          paddingX={1}
        >
          <Text bold color={palette.panelTitle}>
            {sessionPrompt.kind === "rename"
              ? "Rename session"
              : "Fork session"}
          </Text>
          <Text color={palette.text}>{`${sessionPrompt.value}▌`}</Text>
          <Text color={palette.muted}>Enter confirm · Esc cancel</Text>
        </Box>
      )}

      <Box justifyContent="space-between" paddingX={1}>
        <Text color={palette.muted}>{footerLine.left}</Text>
        <Text color={palette.muted}>{footerLine.right}</Text>
      </Box>
      {(state.status && state.status !== "Ready") || selectedChars > 0 ? (
        <Box paddingX={1}>
          <Text color={palette.muted}>
            {truncate(
              `${selectedChars > 0 ? `Selected ${selectedChars} chars (Ctrl+Shift+C to copy)` : ""}${selectedChars > 0 && state.status && state.status !== "Ready" ? " · " : ""}${state.status && state.status !== "Ready" ? state.status : ""}`,
              Math.max(20, termSize.columns - 4),
            )}
          </Text>
        </Box>
      ) : null}
    </Box>
  );
}

function OperationalTelemetrySummary({
  op,
  diagLogs,
  palette,
  columns,
}: {
  op: OperationalStatusSnapshot;
  diagLogs: readonly TuiDiagnosticLogEntry[];
  palette: Palette;
  columns: number;
}) {
  const execLabel = op.execution.isolated ? "OS-isolated" : "NON-ISOLATED";
  const execColor = op.execution.isolated ? palette.success : palette.warning;
  const provColor =
    op.provider.state === "connected"
      ? palette.success
      : op.provider.state === "loading"
        ? palette.muted
        : palette.error;
  const idxColor =
    op.index.state === "ready"
      ? palette.success
      : op.index.state === "persistence_failed"
        ? palette.error
        : op.index.state === "indexing"
          ? palette.accent
          : palette.muted;
  const ctxStr =
    op.context.limitTokens > 0
      ? `${formatCompactTokens(op.context.usedTokens)}/${formatCompactTokens(op.context.limitTokens)} (${formatCompactTokens(op.context.remainingTokens)} left)`
      : `${formatCompactTokens(op.context.usedTokens)} tok`;
  const compactStr =
    op.context.compactionState === "compacting"
      ? " compacting"
      : op.context.compactions > 0
        ? ` compacted×${op.context.compactions}`
        : "";
  const budgetStr =
    op.budget.remainingTokens !== null
      ? `${formatCompactTokens(op.budget.consumedTokens)}/${formatCompactTokens(op.budget.remainingTokens)} left`
      : `${formatCompactTokens(op.budget.consumedTokens)} tok ($${op.budget.consumedUsd.toFixed(4)})`;
  const taskStr =
    op.task.state === "idle"
      ? "idle"
      : op.task.state === "cancelling"
        ? "cancelling…"
        : op.task.state === "cancelled"
          ? "cancelled"
          : `${op.task.iteration}/${op.task.maxIterations}${op.task.currentTool ? ` ${op.task.currentTool}` : ""}${op.task.elapsedMs !== undefined ? ` ${(op.task.elapsedMs / 1000).toFixed(1)}s` : ""}`;
  const recentLogs = diagLogs.slice(-5);
  const maxLogWidth = Math.max(24, columns - 8);
  return (
    <Box flexDirection="column">
      <Text color={palette.muted}>
        <Text color={provColor}>{`prov:${op.provider.state}`}</Text>
        {` · model:${op.model.id} (${op.model.provider}) · route:${op.routing.mode}${op.routing.reason ? ` (${op.routing.reason})` : ""}`}
      </Text>
      <Text color={palette.muted}>
        <Text bold color={execColor}>{`exec:${execLabel}`}</Text>
        {` · perm:${op.permissions.profile} · `}
        <Text color={idxColor}>{`idx:${op.index.state}`}</Text>
        {` · ctx:${ctxStr}${compactStr}`}
      </Text>
      <Text color={palette.muted}>
        {`budget:${budgetStr} · task:${taskStr}`}
      </Text>
      {recentLogs.length > 0 && (
        <Box flexDirection="column" marginTop={1}>
          <Text bold color={palette.panelTitle}>
            Recent diagnostics
          </Text>
          {recentLogs.map((entry) => (
            <Text
              key={entry.id}
              color={
                entry.level === "error"
                  ? palette.error
                  : entry.level === "warn"
                    ? palette.warning
                    : palette.muted
              }
            >
              {truncate(`[${entry.level}] ${entry.message}`, maxLogWidth)}
            </Text>
          ))}
        </Box>
      )}
    </Box>
  );
}

export async function runTui(runtime: TuiRuntime): Promise<void> {
  const restoreConsole = installTuiConsoleInterceptor();
  // Alternate screen buffer (\x1b[?1049h). Terminal mouse capture is opt-in
  // via CHAMP_TUI_MOUSE=1 so that terminals preserve native text selection and
  // copy behaviour (click-drag highlight, Ctrl+Shift+C, Cmd+C, right-click copy)
  // out of the box without hijacking mouse events.
  const mouse = process.env.CHAMP_TUI_MOUSE === "1";
  const mouseOn = mouse ? "\x1b[?1002h\x1b[?1006h" : "";
  const mouseOff = mouse ? "\x1b[?1006l\x1b[?1002l\x1b[?1000l" : "";
  // Restore the terminal even on an abrupt exit, otherwise the shell keeps
  // receiving mouse escape codes.
  const restoreOnExit = () => process.stdout.write(`${mouseOff}\x1b[?25h`);
  process.once("exit", restoreOnExit);
  process.stdout.write(`\x1b[?1049h\x1b[2J\x1b[H\x1b[?25l${mouseOn}`);

  // Capture frame geometry before Ink paints and resolve async boot state
  // before mounting. The first frame is therefore the final frame.
  const frameCapture: TuiFrameCapture = { rows: [] };
  const originalWrite = process.stdout.write;
  const write = originalWrite.bind(process.stdout);
  process.stdout.write = ((chunk: string | Uint8Array, ...rest: unknown[]) => {
    if (typeof chunk === "string") {
      const plain = chunk.replace(ANSI_STYLE, "");
      if (
        (plain.includes("Session") && plain.includes("│")) ||
        plain.includes("1 Chat")
      ) {
        frameCapture.rows = plain.split("\n");
      }
    }
    return write(chunk, ...(rest as []));
  }) as typeof process.stdout.write;

  let instance: ReturnType<typeof render> | undefined;
  try {
    const [theme, endpoints] = await Promise.all([
      detectTheme(themeEnvForRuntime(runtime)),
      runtime.refreshEndpoints().catch(() => runtime.initialEndpoints),
    ]);
    instance = render(
      <App
        runtime={runtime}
        boot={{ theme, endpoints }}
        frameCapture={frameCapture}
      />,
      { patchConsole: false },
    );
    await instance.waitUntilExit();
  } finally {
    instance?.clear();
    process.stdout.write = originalWrite;
    process.off("exit", restoreOnExit);
    process.stdout.write(`${mouseOff}\x1b[?25h\x1b[?1049l`);
    restoreConsole();
  }
}
