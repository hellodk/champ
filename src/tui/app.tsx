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
  type TuiScreen,
} from "./state";
import {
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
} from "./transcript";
import {
  isLeftButton,
  isWheelButton,
  parseTuiMouseEvents,
  wheelDelta,
} from "./mouse-selection";
import {
  isEndKey,
  isHomeKey,
  routeMcpKey,
  routePaletteKey,
  routePlanKey,
  routeReviewKey,
  sanitizePaste,
} from "./input-router";
import {
  ANSI_STYLE,
  computeChangedFilesFromToolRecords,
  formatModeBadge,
  lineDisplayText,
  parseMouseScrollDelta,
  transcriptGeometry,
} from "./screens/chat-controller";
import { renderTurnLine } from "./screens/transcript-line";

export { parseMouseScrollDelta };
import {
  extractSelection,
  positionFromScreen,
  splitLineSelection,
  type TextSelection,
} from "./selection";
import { isCopyShortcut, writeToClipboard } from "./clipboard";
import { shouldSubmitOnEnter } from "./composer";
import { contextBudget } from "./insights";
import {
  buildPaletteActions,
  filterPaletteActions,
  formatPaletteCommandInput,
} from "./palette";
import { type PlanStepInput } from "./plan";
import { type RecoverySnapshot } from "./recovery";
import type { ToolPreview } from "../tools/types";
import type { TuiConfigEntry, TuiRuntime, TuiTeamRunSummary } from "./runtime";
import { dedupeEndpointSummaries, resolveTuiSelection } from "./endpoints";
import { filterSessions } from "../session/search";
import { filterModels } from "./model-picker";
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
  formatHeaderChrome,
  formatHeaderLine,
  formatVersionLabel,
  formatTabLabel,
  HEADER_SEP,
  isAlwaysAllowApprovalInput,
  sectionRule,
  formatResponsiveFooter,
  layoutBreakpoint,
  layoutTabs,
  truncateSingleLine as truncate,
} from "./chrome";
import { AgentsScreen } from "./screens/agents";
import { buildTasksPanelRows } from "./task-list";
import {
  getTerminalJobManager,
  type TerminalJobRecord,
} from "../safety/terminal-job-manager";
import { ToolActivityCard } from "./screens/tool-activity-card";
import {
  ContextRail,
  shouldShowContextRail,
  chatTranscriptWidth,
} from "./screens/context-rail";
import { clampListCursor } from "./list-viewport";
import { ApprovalPanel } from "./screens/approval";
import { ChatComposer, chatHint, chatPlaceholder } from "./screens/chat";
import {
  DiagnosticsModal,
  OperationalTelemetrySummary,
} from "./screens/diagnostics";
import { ModelsScreen, SETUP_FIELDS, type SetupField } from "./screens/models";
import {
  initialOnboardingState,
  providersForOnboardingSource,
  STEP2_FOCUS_ORDER,
  type OnboardingViewState,
} from "./screens/onboarding";
import {
  ContextScreen,
  HelpScreen,
  McpScreen,
  PlanScreen,
  ReviewScreen,
  SessionsScreen,
  UsageScreen,
} from "./screens/secondary";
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
import { canonicalChatCommand, commandSuggestions } from "../cli/commands";
import { CONFIG_KEYS } from "../cli/config-editor";
import {
  cursorSegments,
  deleteAtCursor,
  deleteBeforeCursor,
  insertAtCursor,
  moveCursor,
  type CursorField,
} from "./text-edit";

const SCREENS: Array<{ id: TuiScreen; label: string }> = [
  { id: "chat", label: "Chat" },
  { id: "sessions", label: "Sessions" },
  { id: "review", label: "Review" },
  { id: "tasks", label: "Tasks" },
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
  tasks: "Tasks",
  plan: "Plan",
  context: "Context",
  usage: "Usage",
  mcp: "MCP",
};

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
      borderStyle="single"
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
  const [toolDetailsExpanded, setToolDetailsExpanded] = useState(true);
  useEffect(() => {
    setToolDetailsExpanded(true);
  }, [state.inspectedToolId]);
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

  const transcriptWidth =
    state.screen === "chat"
      ? chatTranscriptWidth(termSize.columns, termSize.rows ?? 40)
      : Math.max(20, termSize.columns - 6);
  const viewportLines = computeTranscriptViewportLines(termSize.rows);
  const listAvailableRows = Math.max(1, Math.floor((termSize.rows ?? 40) - 12));
  const pageRows = (reservedRows: number, maxRows = Number.POSITIVE_INFINITY) =>
    Math.min(maxRows, Math.max(1, listAvailableRows - reservedRows));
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
  const completionIndexRef = useRef(0);
  completionIndexRef.current = completionIndex;
  const suggestionsRef = useRef<ReturnType<typeof commandSuggestions>>([]);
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
  const [workspaceFiles, setWorkspaceFiles] = useState<string[]>([]);
  const [mcpCursor, setMcpCursor] = useState(0);
  const [taskCursor, setTaskCursor] = useState(0);
  const [shellJobs, setShellJobs] = useState<TerminalJobRecord[]>([]);
  const [shellLogPreview, setShellLogPreview] = useState("");
  const tasksPanelRows = useMemo(
    () => buildTasksPanelRows(shellJobs, state.tasks),
    [shellJobs, state.tasks],
  );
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
  const hasExplicitPlan = useRef(false);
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
    if (state.screen === "tasks") {
      try {
        setShellJobs(getTerminalJobManager().list(runtime.header.workspace));
      } catch {
        if (alive) setShellJobs([]);
      }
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
    if (state.screen !== "tasks") return;
    const workspace = runtime.header.workspace;
    const tick = () => {
      try {
        setShellJobs(getTerminalJobManager().list(workspace));
      } catch {
        setShellJobs([]);
      }
    };
    tick();
    const timer = setInterval(tick, 2_000);
    return () => clearInterval(timer);
  }, [state.screen, runtime.header.workspace]);

  useEffect(() => {
    let alive = true;
    if (runtime.listCommands) {
      void runtime.listCommands().then((commands) => {
        if (alive) setRuntimeCommands(commands);
      });
    }
    if (runtime.listWorkspaceFiles) {
      void runtime.listWorkspaceFiles().then((files) => {
        if (alive) setWorkspaceFiles(files);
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
      {
        id: "action:context-rail-toggle",
        label: "Toggle workspace rail",
        description: "Show or hide the right-hand workspace panel",
        keywords: ["sidebar", "rail", "workspace", "context"],
      },
      {
        id: "action:verbosity-cycle",
        label: "Cycle transcript verbosity",
        description: "Low / medium / high activity detail (same as Ctrl-T)",
        keywords: ["verbosity", "thinking", "activity", "detail"],
      },
      {
        id: "action:screen-models",
        label: "Switch model",
        description: "Open Models to pick endpoint and model",
        keywords: ["model", "provider", "endpoint"],
        screen: "providers" as const,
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

  const suggestions = useMemo(() => {
    if (/^\/[^\s]*$/.test(state.input)) {
      return commandSuggestions(state.input, runtimeCommands);
    }
    const atMatch = /(?:^|\s)@([^\s]*)$/.exec(state.input);
    if (!atMatch) return [];
    const needle = atMatch[1].toLowerCase();
    const builtins = [
      { name: "@Codebase", description: "Semantic search across workspace" },
      { name: "@Git", description: "Git status, diff, and commits" },
      { name: "@Web", description: "Search the web" },
      { name: "@Terminal", description: "Recent terminal output" },
      { name: "@Files(", description: "Reference file(s) by path" },
      { name: "@Folders(", description: "Reference directory contents" },
    ];
    const builtinHits = builtins.filter(
      (b) => !needle || b.name.toLowerCase().includes(`@${needle}`),
    );
    const fileHits = workspaceFiles
      .filter((file) => !needle || file.toLowerCase().includes(needle))
      .slice(0, 6)
      .map((file) => ({
        name: `@Files(${file})`,
        description: "workspace file",
      }));
    return [...fileHits, ...builtinHits].slice(0, 8);
  }, [state.input, runtimeCommands, workspaceFiles]);
  suggestionsRef.current = suggestions;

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
              if (!hasExplicitPlan.current) {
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
              }
            },
            onToolResultEvent: (event) => {
              dispatch({ type: "tool/result", event });
              if (!hasExplicitPlan.current) {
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
                if (
                  !planSteps.current.some((step) => step.status === "active")
                ) {
                  const next = planSteps.current.find(
                    (step) => step.status === "pending",
                  );
                  if (next) next.status = "active";
                }
                dispatch({ type: "plan/set", steps: planSteps.current });
              }
            },
            onPlan: (steps) => {
              hasExplicitPlan.current = true;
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
          const slashCanonical = canonical ?? canonicalChatCommand(text);
          const commandText = slashCanonical
            ? [slashCanonical, ...text.trim().split(/\s+/).slice(1)].join(" ")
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
      const filtered = filterSessions(state.sessions, state.sessionFilter);
      const selected =
        filtered[clampListCursor(state.sessionCursor, filtered.length)];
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
      if (isAlwaysAllowApprovalInput(input, policyProfile)) {
        runtime.allowToolForSession?.(approval.preview, approval.description);
        approval.resolve(true);
        setApproval(null);
        return;
      }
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
        if (
          state.screen === "chat" &&
          isLeftButton(event.button) &&
          event.pressed &&
          suggestionsRef.current.length > 0
        ) {
          const rows = frameRowsRef.current.length || (termSize.rows ?? 24);
          if (event.row >= Math.max(0, rows - 14)) {
            const selected =
              suggestionsRef.current[
                Math.min(
                  completionIndexRef.current,
                  suggestionsRef.current.length - 1,
                )
              ];
            if (selected) {
              dispatch({ type: "input/set", value: selected.name });
              void submit();
            }
            continue;
          }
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
      const intent = routePaletteKey(
        input,
        key,
        state.paletteQuery,
        state.paletteCursor,
        visiblePaletteActions,
        pageRows(2, 10),
      );
      if (!intent) return;
      if (intent.type === "close") {
        dispatch({ type: "palette/close" });
      } else if (intent.type === "cursor") {
        dispatch({
          type: "palette/cursor",
          delta: intent.delta,
          max: intent.max,
        });
      } else if (intent.type === "query") {
        dispatch({ type: "palette/query", value: intent.value });
      } else {
        const selected = intent.action;
        if (selected.id === "action:onboarding") {
          openOnboarding();
        } else if (selected.id === "action:diagnostics") {
          openDiagnostics();
        } else if (selected.id === "action:context-rail-toggle") {
          dispatch({ type: "contextRail/toggle" });
        } else if (selected.id === "action:verbosity-cycle") {
          dispatch({ type: "verbosity/cycle" });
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
      const applyCompletion = (suggestionName: string) => {
        if (suggestionName.startsWith("@")) {
          const updated = state.input.replace(/@[^\s]*$/, `${suggestionName} `);
          dispatch({ type: "input/set", value: updated });
        } else {
          dispatch({ type: "input/set", value: `${suggestionName} ` });
        }
      };
      if (key.tab) {
        applyCompletion(selected.name);
        setCompletionIndex(0);
        return;
      }
      if (key.return) {
        const trimmed = state.input.trim();
        if (!selected.name.startsWith("@") && trimmed === selected.name) {
          void submit();
        } else {
          applyCompletion(selected.name);
        }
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
        if (state.inspectedToolId) {
          setToolDetailsExpanded((expanded) => !expanded);
        } else if (latestActivityGroupId(state.turns)) {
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
        if (key.pageUp) {
          setModelPicker((picker) => ({
            ...picker,
            cursor: Math.max(0, picker.cursor - pageRows(4, 12)),
          }));
          return;
        }
        if (key.pageDown) {
          setModelPicker((picker) => ({
            ...picker,
            cursor: Math.min(
              candidates.length - 1,
              picker.cursor + pageRows(4, 12),
            ),
          }));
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

      if (key.pageUp)
        dispatch({ type: "endpoints/cursor", delta: -pageRows(4) });
      else if (key.pageDown)
        dispatch({ type: "endpoints/cursor", delta: pageRows(4) });
      else if (key.upArrow) dispatch({ type: "endpoints/cursor", delta: -1 });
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

      if (key.pageUp) {
        setSettingsCursor((c) => Math.max(0, c - pageRows(4)));
        return;
      }
      if (key.pageDown) {
        setSettingsCursor((c) =>
          Math.min(Math.max(0, visibleDefs.length - 1), c + pageRows(4)),
        );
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
      const clampedSessionCursor = clampListCursor(
        state.sessionCursor,
        visibleSessions.length,
      );
      const selected = visibleSessions[clampedSessionCursor];
      if (key.pageUp)
        dispatch({ type: "sessions/cursor", delta: -pageRows(4) });
      else if (key.pageDown)
        dispatch({ type: "sessions/cursor", delta: pageRows(4) });
      else if (key.upArrow) dispatch({ type: "sessions/cursor", delta: -1 });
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
      const maxIdx = Math.max(0, tasksPanelRows.length - 1);
      const selected = tasksPanelRows[Math.min(taskCursor, maxIdx)];
      if (key.pageUp) {
        setTaskCursor((cursor) => Math.max(0, cursor - pageRows(5)));
      } else if (key.pageDown) {
        setTaskCursor((cursor) => Math.min(maxIdx, cursor + pageRows(5)));
      } else if (key.upArrow) {
        setTaskCursor((cursor) => Math.max(0, cursor - 1));
      } else if (key.downArrow) {
        setTaskCursor((cursor) => Math.min(maxIdx, cursor + 1));
      } else if (key.return && selected) {
        if (selected.kind === "shell") {
          const read = getTerminalJobManager().read(
            runtime.header.workspace,
            selected.job.id,
            { tailLines: 12 },
          );
          setShellLogPreview(
            "error" in read ? "" : read.output.replace(/\s+/g, " ").trim(),
          );
        } else {
          setShellLogPreview("");
        }
        setTaskDetailOpen((open) => !open);
      } else if (input.toLowerCase() === "a" && selected?.kind === "turn") {
        dispatch({ type: "tasks/start", sessionId: selected.task.sessionId });
      } else if (input.toLowerCase() === "x" && selected) {
        if (selected.kind === "shell" && selected.job.status === "running") {
          getTerminalJobManager().kill(
            runtime.header.workspace,
            selected.job.id,
          );
          setShellJobs(getTerminalJobManager().list(runtime.header.workspace));
        } else if (selected.kind === "turn") {
          queuedPrompts.current.delete(selected.task.id);
          dispatch({
            type: "tasks/finish",
            id: selected.task.id,
            status: "cancelled",
          });
        }
      }
      return;
    }

    if (state.screen === "plan") {
      const intent = routePlanKey(input, key, state.plan, pageRows(3));
      if (!intent) return;
      if (intent.type === "cursor") {
        setTaskCursor((cursor) =>
          Math.max(
            0,
            Math.min(Math.max(0, state.plan.length - 1), cursor + intent.delta),
          ),
        );
      } else if (intent.type === "advance") {
        dispatch({ type: "plan/advance" });
      } else {
        dispatch({ type: "plan/step", id: intent.id, status: "blocked" });
      }
      return;
    }

    if (state.screen === "context") {
      if (key.pageUp)
        setTaskCursor((cursor) => Math.max(0, cursor - pageRows(9)));
      else if (key.pageDown)
        setTaskCursor((cursor) =>
          Math.min(
            Math.max(0, recoverySnapshots.length - 1),
            cursor + pageRows(9),
          ),
        );
      else if (key.upArrow) {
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
      if (key.pageUp)
        setTaskCursor((cursor) => Math.max(0, cursor - pageRows(3)));
      else if (key.pageDown)
        setTaskCursor((cursor) =>
          Math.min(Math.max(0, state.usage.length - 1), cursor + pageRows(3)),
        );
      else if (key.upArrow) setTaskCursor((cursor) => Math.max(0, cursor - 1));
      else if (key.downArrow) {
        setTaskCursor((cursor) =>
          Math.min(Math.max(0, state.usage.length - 1), cursor + 1),
        );
      }
      return;
    }

    if (state.screen === "mcp") {
      const intent = routeMcpKey(
        input,
        key,
        state.mcpServers,
        mcpCursor,
        pageRows(2),
      );
      if (!intent) return;
      if (intent.type === "cursor") {
        setMcpCursor((cursor) =>
          Math.max(
            0,
            Math.min(
              Math.max(0, state.mcpServers.length - 1),
              cursor + intent.delta,
            ),
          ),
        );
      } else if (intent.action === "inspect") {
        void inspectMcp(intent.name);
      } else if (intent.action === "restart") {
        void restartMcp(intent.name);
      } else {
        void disconnectMcp(intent.name);
      }
      return;
    }

    if (state.screen === "review") {
      const selected = state.reviews[state.reviewCursor];
      const intent = routeReviewKey(input, key, selected?.id, pageRows(2));
      if (!intent) return;
      if (intent.type === "cursor") {
        dispatch({ type: "reviews/cursor", delta: intent.delta });
      } else {
        void reviewAction(intent.action, intent.id);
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
  const displayModel = shortModelName(
    state.selectedModel ?? runtime.header.model,
  );
  const filteredModels = endpoint
    ? filterModels(endpoint.models, modelPicker.filter)
    : [];
  const inspectedToolRecord = state.inspectedToolId
    ? state.toolRecords[state.inspectedToolId]
    : undefined;
  const activeTabId = state.sessionTabs[state.activeSessionTab];
  const activeGroup = primaryGroupFor(state.screen);
  const breakpoint = layoutBreakpoint(termSize.columns);
  const showContextRail =
    !state.contextRailHidden &&
    shouldShowContextRail(termSize.columns, termSize.rows ?? 40);
  const tabLabels = layoutTabs(
    PRIMARY_GROUPS.map((group) => group.label),
    termSize.columns,
  );
  const footerProvider = (() => {
    const ep = state.endpoints.find((e) => e.id === state.selectedEndpointId);
    return ep?.name ?? ep?.provider ?? runtime.header.routingMode ?? "";
  })();
  const budget = contextBudget(state.context);
  const changedFiles = computeChangedFilesFromToolRecords(state.toolRecords, 4);
  const runningTasks = state.tasks.filter(
    (task) => task.status === "running",
  ).length;
  const queuedTasks = state.tasks.filter(
    (task) => task.status === "queued",
  ).length;
  const healthyMcp = state.mcpServers.filter(
    (server) => server.health === "healthy",
  ).length;
  const composerLine = (line: string, index: number): string =>
    index === state.composer.row
      ? `${line.slice(0, state.composer.col)}▌${line.slice(state.composer.col)}`
      : line;

  const headerChrome = formatHeaderChrome({
    columns: termSize.columns,
    workspace: runtime.header.workspace,
    mode: formatModeBadge(activeMode).toLowerCase(),
    busy: state.busy,
    model: displayModel,
  });
  const { left: headerLeft, right: headerRight } = formatHeaderLine({
    columns: termSize.columns,
    workspace: runtime.header.workspace,
    mode: formatModeBadge(activeMode).toLowerCase(),
    busy: state.busy,
    model: displayModel,
  });
  const chromeRule = sectionRule(termSize.columns);
  const footerLine = formatResponsiveFooter({
    columns: termSize.columns,
    screen: state.screen,
    model: displayModel,
    provider: footerProvider,
    mode: formatModeBadge(activeMode).toLowerCase(),
    verbosity: state.transcriptConfig.verbosity,
    contextPercent: state.context.limit > 0 ? budget.percent : 0,
    version: runtime.header.version,
  });
  const versionLabel = formatVersionLabel(runtime.header.version);
  return (
    <Box flexDirection="column" height="100%" width="100%">
      <Box justifyContent="space-between" paddingX={1}>
        {breakpoint === "compact" ? (
          <Text color={palette.text}>{headerLeft}</Text>
        ) : (
          <Text>
            <Text bold color={palette.accent}>
              {headerChrome.brand}
            </Text>
            {versionLabel ? (
              <>
                <Text color={palette.muted}>{HEADER_SEP}</Text>
                <Text color={palette.muted}>{versionLabel}</Text>
              </>
            ) : null}
            {headerChrome.workspace ? (
              <>
                <Text color={palette.muted}>{HEADER_SEP}</Text>
                <Text color={palette.text}>{headerChrome.workspace}</Text>
              </>
            ) : null}
            <Text color={palette.muted}>{HEADER_SEP}</Text>
            <Text color={palette.highlight}>{headerChrome.mode}</Text>
            <Text color={palette.muted}>{HEADER_SEP}</Text>
            <Text color={headerChrome.busy ? palette.warning : palette.success}>
              {`● ${headerChrome.stateLabel}`}
            </Text>
          </Text>
        )}
        {headerRight ? (
          <Text color={palette.panelTitle}>{headerRight}</Text>
        ) : breakpoint === "compact" && termSize.columns >= 56 ? (
          <Text bold color={palette.accent}>
            champ
          </Text>
        ) : null}
      </Box>

      <Box
        paddingX={1}
        flexDirection={breakpoint === "compact" ? "column" : "row"}
        justifyContent="space-between"
      >
        <Box>
          {PRIMARY_GROUPS.map((group, index) => (
            <Box key={group.id} marginRight={1}>
              <Text
                bold={activeGroup.id === group.id}
                color={
                  activeGroup.id === group.id ? palette.accent : palette.muted
                }
              >
                {formatTabLabel(
                  index,
                  tabLabels[index] ?? group.id,
                  activeGroup.id === group.id,
                )}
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
                color={state.screen === sub ? palette.highlight : palette.muted}
              >
                {`${idx > 0 ? " · " : ""}${SCREEN_LABELS[sub]}`}
              </Text>
            ))}
          </Box>
        )}
      </Box>
      <Box paddingX={1}>
        <Text color={palette.border}>{chromeRule}</Text>
      </Box>

      {state.screen === "chat" && (
        <Box flexDirection="column" flexGrow={1} paddingX={1}>
          <Box
            flexDirection={showContextRail ? "row" : "column"}
            flexGrow={1}
            minHeight={6}
          >
            <Box
              flexDirection="column"
              flexGrow={1}
              minWidth={
                showContextRail ? Math.max(68, termSize.columns - 42) : 1
              }
            >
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
            </Box>
            {showContextRail && (
              <ContextRail
                palette={palette}
                workspace={runtime.header.workspace}
                model={displayModel}
                provider={footerProvider}
                route={state.operationalStatus.routing.mode}
                routingReason={state.operationalStatus.routing.reason}
                permissionProfile={state.operationalStatus.permissions.profile}
                yoloMode={state.operationalStatus.permissions.yoloMode}
                contextPercent={budget.percent}
                runningTasks={runningTasks}
                queuedTasks={queuedTasks}
                healthyMcp={healthyMcp}
                totalMcp={state.mcpServers.length}
                changedFiles={changedFiles}
                width={32}
              />
            )}
          </Box>
          {inspectedToolRecord && (
            <Panel
              title="Tool detail (Ctrl-E expand/collapse · Esc to close)"
              palette={palette}
            >
              <ToolActivityCard
                record={inspectedToolRecord}
                palette={palette}
                maxFieldChars={1200}
                expanded={toolDetailsExpanded}
                columns={termSize.columns}
              />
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
              <ContextRail
                palette={palette}
                workspace={runtime.header.workspace}
                model={displayModel}
                provider={footerProvider}
                route={state.operationalStatus.routing.mode}
                routingReason={state.operationalStatus.routing.reason}
                permissionProfile={state.operationalStatus.permissions.profile}
                yoloMode={state.operationalStatus.permissions.yoloMode}
                contextPercent={budget.percent}
                runningTasks={runningTasks}
                queuedTasks={queuedTasks}
                healthyMcp={healthyMcp}
                totalMcp={state.mcpServers.length}
                changedFiles={changedFiles}
                width={32}
              />
            </Panel>
          )}
          {suggestions.length > 0 && (
            <Box
              flexDirection="column"
              borderStyle="single"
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
          <ModelsScreen
            palette={palette}
            onboarding={onboarding}
            endpoints={state.endpoints}
            selectedEndpointId={state.selectedEndpointId}
            selectedModel={state.selectedModel}
            headerModel={runtime.header.model}
            routing={state.operationalStatus.routing}
            providerStatus={state.operationalStatus.provider}
            cursor={state.cursor}
            endpoint={endpoint}
            modelPicker={modelPicker}
            filteredModels={filteredModels}
            modelDetailsInspect={modelDetailsInspect}
            setup={state.setup}
            editingEndpointId={editingEndpointId}
            setupField={setupField}
            setupCursor={setupCursor}
            columns={termSize.columns}
            rows={termSize.rows}
          />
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
            rows={termSize.rows}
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
          <DiagnosticsModal
            palette={palette}
            diagnostics={state.diagnostics}
            doctorLines={doctorLines}
            columns={termSize.columns}
          />
        </Panel>
      )}

      {state.screen === "sessions" && (
        <Panel title="Sessions" palette={palette}>
          <SessionsScreen
            palette={palette}
            sessions={state.sessions}
            visibleSessions={visibleSessions}
            sessionTabs={state.sessionTabs}
            activeSessionTab={state.activeSessionTab}
            activeTabId={activeTabId}
            sessionFilter={state.sessionFilter}
            sessionCursor={state.sessionCursor}
            columns={termSize.columns}
            rows={termSize.rows}
          />
        </Panel>
      )}

      {state.screen === "review" && (
        <Panel title="Review" palette={palette}>
          <ReviewScreen
            palette={palette}
            reviews={state.reviews}
            reviewCursor={state.reviewCursor}
            columns={termSize.columns}
            rows={termSize.rows}
          />
        </Panel>
      )}

      {state.screen === "tasks" && (
        <Panel title="Tasks" palette={palette}>
          <AgentsScreen
            palette={palette}
            panelRows={tasksPanelRows}
            taskCursor={taskCursor}
            taskDetailOpen={taskDetailOpen}
            sessionExecutions={state.sessionExecutions}
            teamRuns={teamRuns}
            columns={termSize.columns}
            rows={termSize.rows}
            shellLogPreview={shellLogPreview}
          />
        </Panel>
      )}

      {state.screen === "plan" && (
        <Panel title="Execution plan" palette={palette}>
          <PlanScreen
            palette={palette}
            plan={state.plan}
            taskCursor={taskCursor}
            rows={termSize.rows}
            columns={termSize.columns}
          />
        </Panel>
      )}

      {state.screen === "context" && (
        <Panel title="Context" palette={palette}>
          <ContextScreen
            palette={palette}
            context={state.context}
            recovery={state.recovery}
            recoverySnapshots={recoverySnapshots}
            taskCursor={taskCursor}
            operationalStatus={state.operationalStatus}
            diagLogs={diagLogs}
            columns={termSize.columns}
            rows={termSize.rows}
          />
        </Panel>
      )}

      {state.screen === "usage" && (
        <Panel title="Usage & cost" palette={palette}>
          <UsageScreen
            palette={palette}
            usage={state.usage}
            taskCursor={taskCursor}
            columns={termSize.columns}
            rows={termSize.rows}
          />
        </Panel>
      )}

      {state.screen === "mcp" && (
        <Panel title="MCP servers" palette={palette}>
          <McpScreen
            palette={palette}
            mcpServers={state.mcpServers}
            mcpCursor={mcpCursor}
            mcpInspected={mcpInspected}
            columns={termSize.columns}
            rows={termSize.rows}
          />
        </Panel>
      )}

      {state.screen === "help" && (
        <Panel title="Help" palette={palette}>
          <HelpScreen
            palette={palette}
            advancedHelp={advancedHelp}
            columns={termSize.columns}
          />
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
              borderStyle="single"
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
          borderStyle="single"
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
          borderStyle="single"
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

      <Box paddingX={1}>
        <Text color={palette.border}>{chromeRule}</Text>
      </Box>
      <Box justifyContent="space-between" paddingX={1}>
        <Text color={palette.muted}>{footerLine.left}</Text>
        <Text color={palette.accent}>{footerLine.right}</Text>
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

export async function runTui(runtime: TuiRuntime): Promise<void> {
  if (!runtime.header.version || runtime.header.version === "unknown") {
    const { readPackageVersion } = await import("../package-version");
    runtime.header = {
      ...runtime.header,
      version: readPackageVersion(__dirname),
    };
  }
  const restoreConsole = installTuiConsoleInterceptor();
  // Alternate screen buffer (\x1b[?1049h). Terminal mouse capture is opt-in
  // via CHAMP_TUI_MOUSE=1 so that terminals preserve native text selection and
  // copy behaviour (click-drag highlight, Ctrl+Shift+C, Cmd+C, right-click copy)
  // out of the box without hijacking mouse events.
  const mouse = process.env.CHAMP_TUI_MOUSE !== "0";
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
    try {
      getTerminalJobManager().killAllRunning(runtime.header.workspace);
    } catch {
      // best-effort shutdown of background shells (A4)
    }
    try {
      const { resetLspSessionPool } =
        require("../lsp/lsp-pool") as typeof import("../lsp/lsp-pool");
      resetLspSessionPool();
    } catch {
      // ignore
    }
    process.stdout.write = originalWrite;
    process.off("exit", restoreOnExit);
    process.stdout.write(`${mouseOff}\x1b[?25h\x1b[?1049l`);
    restoreConsole();
  }
}
