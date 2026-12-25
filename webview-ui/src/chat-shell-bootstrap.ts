/**
 * Chat webview shell bootstrap (#337 / #600).
 * Replaces legacy hand-written `static/main.js` — runs from `index.tsx` after ChampPanels is attached.
 */
import type { ChatMessageStreamHandle } from "./chat-message-stream";
import type { ComposerPickersHandle } from "./composer-mode-model-pickers";

interface VsCodeApi {
  postMessage(message: unknown): void;
  getState(): Record<string, unknown> | undefined;
  setState(state: Record<string, unknown>): void;
}

interface ChatShellState {
  mode: string;
  messages: Array<{
    role: string;
    text: string;
    toolCalls?: Array<unknown>;
  }>;
  streaming: boolean;
  streamingHasText: boolean;
  currentAssistantMessage: HTMLElement | null;
  reasoningContent: string;
  isThinking: boolean;
  hasThinking: boolean;
  thinkingBlock: HTMLElement | null;
  messageQueue: string[];
  inputHistory: string[];
  historyIndex: number;
  historyDraft: string;
  activeSessionId: string | null;
  skillSuggestions: unknown[];
  skillHighlight: number;
  lastSkillPrefix: string | null;
  providerStatus: {
    state: string;
    providerName?: string;
    modelName?: string;
    errorMessage?: string;
    available: Array<{
      providerName: string;
      modelName: string;
      label: string;
      unavailable?: string;
    }>;
  };
  yoloMode: boolean;
  autocompleteEnabled: boolean;
  sessionInputTokens: number;
  sessionOutputTokens: number;
  estimatedCostUsd: number;
  operationalStatus: unknown;
  operationalDetailsOpen: boolean;
}

function panels() {
  const p = window.ChampPanels;
  if (!p?.renderMarkdown || !p.mountChatShellHeader) {
    throw new Error("ChampPanels missing (bootstrap order bug)");
  }
  return p;
}

export function bootstrapChatShell(vscode: VsCodeApi): void {
  const P = panels();
  const state: ChatShellState = {
    mode: "agent",
    messages: [],
    streaming: false,
    streamingHasText: false,
    currentAssistantMessage: null,
    reasoningContent: "",
    isThinking: false,
    hasThinking: false,
    thinkingBlock: null,
    messageQueue: [],
    inputHistory: [],
    historyIndex: -1,
    historyDraft: "",
    activeSessionId: null,
    skillSuggestions: [],
    skillHighlight: -1,
    lastSkillPrefix: null,
    providerStatus: { state: "loading", available: [] },
    yoloMode: false,
    autocompleteEnabled: true,
    sessionInputTokens: 0,
    sessionOutputTokens: 0,
    estimatedCostUsd: 0,
    operationalStatus: null,
    operationalDetailsOpen: false,
  };

  const root = document.getElementById("app");
  if (!root) return;

  const {
    header,
    headerLeft,
    headerSubtitle,
    modelChip,
    settingsPanel,
    renderSettingsPanel,
    updateMemoryBadge,
    setOpenSessionOverflowMenu,
  } = P.mountChatShellHeader({
    getState: () => state,
    postMessage: (m) => vscode.postMessage(m),
    mountSettingsPanel: (container, props) =>
      P.mountSettingsPanel(container, props),
  });

  let renderEmptyState = () => {};
  const addModelDialogueHook: { open: () => void } = { open: () => {} };

  const { tabBar, sessionChrome } = P.mountChatSessionTabBar({
    postMessage: (m) => vscode.postMessage(m),
    mountSessionTabBar: (container, callbacks) =>
      P.mountSessionTabBar(container, callbacks),
    setOpenSessionOverflowMenu,
  });

  const {
    messagesContainer,
    messagesWrapper,
    getUserScrolledUp,
    showScrollPill,
    scrollMessagesToBottom,
  } = P.mountChatMessagesScroll();

  const { actionBar, activityLogHost, mcpPanel, activityLog, renderMcpPanel } =
    P.mountChatActionBar({
      postMessage: (m) => vscode.postMessage(m),
      getMessagesContainer: () => messagesContainer,
      getMessages: () => state.messages,
      sessionChrome,
      mountMcpPanel: (container, props) => P.mountMcpPanel(container, props),
      mountActivityLogPanel: (container) => P.mountActivityLogPanel(container),
    });

  const fileAttachments = P.createChatFileAttachments({
    postMessage: (m) => vscode.postMessage(m),
  });

  let composerPickers: ComposerPickersHandle | null = null;

  const inputMount = P.mountChatInputArea({
    state,
    postMessage: (m) => vscode.postMessage(m),
    modelChip,
    onAddLocalModel: () => addModelDialogueHook.open(),
    onAfterModeChange: () => {
      if (state.messages.length === 0) renderEmptyState();
    },
    fileAttachments,
    mountChatComposer: (container, props) =>
      P.mountChatComposer(container, props),
    mountSkillDropdown: (container, props) =>
      P.mountSkillDropdown(container, props),
  });
  composerPickers = inputMount.composerPickers;
  Object.assign(
    addModelDialogueHook,
    P.createAddModelDialogueController({
      mountAddModelDialogue: (container, props) =>
        P.mountAddModelDialogue(container, props),
      setPickerLabelsAfterSave: (model) =>
        composerPickers!.setPickerLabelsAfterSave(model),
    }),
  );

  const {
    inputArea,
    textarea,
    skillDropdown,
    primaryBtn,
    queueBadge,
    metricsFooter,
    workflowStrip,
    operationalPanel,
    workflowStripHost,
    opStatusHost,
    handleSkillInput,
    renderSkillDropdown,
    setSkillHighlight,
    acceptSkillCompletion,
    closeSkillDropdown,
    showAtHint,
    hideAtHint,
    bindTextareaPaste,
    syncSessionTokenCounter,
  } = inputMount;

  root.append(
    header,
    opStatusHost,
    tabBar,
    actionBar,
    mcpPanel,
    activityLogHost,
    workflowStripHost,
    settingsPanel,
    messagesWrapper,
    inputArea,
  );

  const { showTourHintIfNeeded } = P.createTourHintController({
    messagesContainer,
  });

  const providerStatusChrome = P.createProviderStatusController({
    headerSubtitle,
    headerLeft,
    modelChip,
    modelPickerBtn: composerPickers.parts.modelPickerBtn,
    getModelAutoMode: () => composerPickers!.getModelAutoMode(),
    postMessage: (msg) => vscode.postMessage(msg),
  });

  function renderProviderStatus() {
    providerStatusChrome.update(state.providerStatus);
  }
  renderProviderStatus();

  let chatStream: ChatMessageStreamHandle | null = null;
  let appendMessage = (): HTMLElement => {
    throw new Error("chat stream not ready");
  };
  let appendStreamDelta = () => {};
  let appendThinking = () => {};
  let finalizeThinkingBlock = () => {};
  let scheduleStreamRender = () => {};
  let appendToolCallCard = () => {};
  let updateToolCallResult = () => {};
  let showError = () => {};
  let showPiiNotice = () => {};
  let showApprovalDialog = () => {};

  let updatePrimaryBtn = () => {};
  let autoResizeTextarea = () => {};
  let sendCurrentInput = () => {};
  let setStreaming = (_streaming: boolean) => {};
  let updateQueueBadge = () => {};
  let saveInputHistory = () => {};
  let loadInputHistory = (): string[] => [];

  chatStream = P.createChatMessageStream({
    messagesContainer,
    state,
    getUserScrolledUp,
    showScrollPill,
    scrollMessagesToBottom,
    postMessage: (msg) => vscode.postMessage(msg),
    setStreaming: (streaming) => setStreaming(streaming),
    onWatchdogFire: () => {
      if (state.streaming) {
        console.warn(
          "[champ] stream watchdog fired: no deltas for 180s — forcing streaming off",
        );
        setStreaming(false);
      }
    },
    getTextarea: () => textarea,
    sendCurrentInput: () => sendCurrentInput(),
    onEmptyPromptSelect: (text) => {
      textarea.value = text;
      textarea.dispatchEvent(new Event("input"));
      textarea.focus();
    },
  });

  appendMessage = chatStream.appendMessage.bind(chatStream);
  appendStreamDelta = chatStream.appendStreamDelta.bind(chatStream);
  appendThinking = chatStream.appendThinking.bind(chatStream);
  finalizeThinkingBlock = chatStream.finalizeThinkingBlock.bind(chatStream);
  scheduleStreamRender = chatStream.scheduleStreamRender.bind(chatStream);
  appendToolCallCard = chatStream.appendToolCallCard.bind(chatStream);
  updateToolCallResult = chatStream.updateToolCallResult.bind(chatStream);
  showError = chatStream.showError.bind(chatStream);
  showPiiNotice = chatStream.showPiiNotice.bind(chatStream);
  showApprovalDialog = chatStream.showApprovalDialog.bind(chatStream);
  renderEmptyState = chatStream.renderEmptyState.bind(chatStream);
  renderEmptyState();

  ({
    updatePrimaryBtn,
    autoResizeTextarea,
    updateQueueBadge,
    saveInputHistory,
    loadInputHistory,
    sendCurrentInput,
    setStreaming,
  } = P.createComposerInputController({
    state,
    getTextarea: () => textarea,
    primaryBtn,
    queueBadge,
    getVscodeState: () => vscode.getState() || {},
    setVscodeState: (s) => vscode.setState(s),
    getActiveSessionId: () => sessionChrome.getActiveSessionId(),
    postMessage: (m) => vscode.postMessage(m),
    closeSkillDropdown,
    hideAtHint,
    appendMessage,
    renderAttachChips: fileAttachments.renderAttachChips,
    clearPendingFiles: fileAttachments.clearPendingFiles,
    showTourHintIfNeeded,
    getChatStream: () => chatStream,
  }));

  P.bindComposerPrimaryButton(primaryBtn, {
    isStreaming: () => state.streaming,
    cancelRequest: () => vscode.postMessage({ type: "cancelRequest" }),
    sendCurrentInput: () => sendCurrentInput(),
    setStreaming: (s) => setStreaming(s),
  });

  P.bindComposerTextarea({
    state,
    getTextarea: () => textarea,
    getSkillDropdown: () => skillDropdown,
    handleSkillInput,
    closeSkillDropdown,
    setSkillHighlight,
    acceptSkillCompletion,
    showAtHint,
    hideAtHint,
    autoResizeTextarea,
    updatePrimaryBtn,
    sendCurrentInput,
  });

  bindTextareaPaste(textarea);

  function mountOnboardingPanel(templates: unknown) {
    messagesContainer.innerHTML = "";
    P.mountOnboarding(messagesContainer, {
      templates: (templates as never) || [],
      onDismiss: renderEmptyState,
      onComplete: renderEmptyState,
    });
  }

  const { injectRunButtons, bindDelegatedCodeCopyClick } =
    P.createMessageCodeCopy({
      messagesContainer,
      postMessage: (m) => vscode.postMessage(m),
    });
  bindDelegatedCodeCopyClick();

  P.installExtensionMessageListener({
    state,
    postMessage: (m) => vscode.postMessage(m),
    messagesContainer,
    messagesWrapper,
    textarea,
    settingsPanel,
    chatStream,
    pendingFiles: fileAttachments.pendingFiles,
    activityLog,
    sessionChrome,
    metricsFooter,
    workflowStrip,
    operationalPanel,
    setStreaming,
    injectRunButtons,
    renderAttachChips: fileAttachments.renderAttachChips,
    saveInputHistory,
    loadInputHistory,
    updateQueueBadge,
    updatePrimaryBtn,
    syncSessionTokenCounter,
    showTourHintIfNeeded,
    renderSkillDropdown,
    renderProviderStatus,
    renderSettingsPanel,
    mountOnboardingPanel,
    renderMcpPanel,
    updateMemoryBadge,
    appendMessage,
    appendStreamDelta,
    appendThinking,
    finalizeThinkingBlock,
    scheduleStreamRender,
    appendToolCallCard,
    updateToolCallResult,
    showApprovalDialog,
    showError,
    showPiiNotice,
    renderEmptyState,
  });

  try {
    const s = vscode.getState() || {};
    if (s.inputHistories) {
      // Populated when sessionList arrives.
    }
  } catch {
    /* optional */
  }

  P.initChatSearch();
  vscode.postMessage({ type: "requestHistory" });
}
