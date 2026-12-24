/*
 * Champ chat UI — vanilla JS webview entry point.
 *
 * Thin bootstrap: acquire vscode API, mount ChampPanels layout, wire stream listener.
 */
(function () {
  'use strict';

  const vscode = window.vscode || acquireVsCodeApi();
  window.vscode = vscode;

  if (!window.ChampPanels?.renderMarkdown || !window.ChampPanels?.highlightPendingBlocks) {
    throw new Error('ChampPanels markdown bridge missing (load components.js first)');
  }
  if (!window.ChampPanels?.mountChatShellHeader) {
    throw new Error('ChampPanels shell helpers missing (load components.js first)');
  }
  const state = {
    mode: 'agent',
    messages: /** @type {Array<{role: string, text: string, toolCalls?: Array<any>}>} */ ([]),
    streaming: false,
    streamingHasText: false,
    currentAssistantMessage: /** @type {HTMLElement|null} */ (null),
    reasoningContent: '',
    isThinking: false,
    hasThinking: false,
    thinkingBlock: /** @type {HTMLElement|null} */ (null),
    messageQueue: /** @type {string[]} */ ([]),
    inputHistory: /** @type {string[]} */ ([]),
    historyIndex: -1,
    historyDraft: '',
    activeSessionId: null,
    skillSuggestions: [],
    skillHighlight: -1,
    lastSkillPrefix: null,
    providerStatus: {
      state: 'loading',
      providerName: undefined,
      modelName: undefined,
      errorMessage: undefined,
      available: /** @type {Array<{providerName: string, modelName: string, label: string, unavailable?: string}>} */ ([]),
    },
    yoloMode: false,
    autocompleteEnabled: true,
    sessionInputTokens: 0,
    sessionOutputTokens: 0,
    estimatedCostUsd: 0,
    operationalStatus: null,
    operationalDetailsOpen: false,
  };

  const root = document.getElementById('app');

  const {
    header,
    headerLeft,
    headerSubtitle,
    modelChip,
    settingsPanel,
    renderSettingsPanel,
    updateMemoryBadge,
    setOpenSessionOverflowMenu,
  } = window.ChampPanels.mountChatShellHeader({
    getState: () => state,
    postMessage: (m) => vscode.postMessage(m),
    mountSettingsPanel: (container, props) =>
      window.ChampPanels?.mountSettingsPanel?.(container, props),
  });

  let renderEmptyState = () => {};
  const addModelDialogueHook = { open: () => {} };

  const { tabBar, sessionChrome } = window.ChampPanels.mountChatSessionTabBar({
    postMessage: (m) => vscode.postMessage(m),
    mountSessionTabBar: (container, callbacks) =>
      window.ChampPanels.mountSessionTabBar(container, callbacks),
    setOpenSessionOverflowMenu,
  });

  const {
    messagesContainer,
    messagesWrapper,
    getUserScrolledUp,
    showScrollPill,
    scrollMessagesToBottom,
  } = window.ChampPanels.mountChatMessagesScroll();

  const {
    actionBar,
    activityLogHost,
    mcpPanel,
    activityLog,
    renderMcpPanel,
  } = window.ChampPanels.mountChatActionBar({
    postMessage: (m) => vscode.postMessage(m),
    getMessagesContainer: () => messagesContainer,
    getMessages: () => state.messages,
    sessionChrome,
    mountMcpPanel: (container, props) =>
      window.ChampPanels?.mountMcpPanel?.(container, props),
    mountActivityLogPanel: (container) =>
      window.ChampPanels?.mountActivityLogPanel?.(container),
  });

  const fileAttachments = window.ChampPanels.createChatFileAttachments({
    postMessage: (m) => vscode.postMessage(m),
  });

  /** @type {import('../src/composer-mode-model-pickers').ComposerPickersHandle | null} */
  let composerPickers = null;

  const inputMount = window.ChampPanels.mountChatInputArea({
    state,
    postMessage: (m) => vscode.postMessage(m),
    modelChip,
    onAddLocalModel: () => addModelDialogueHook.open(),
    onAfterModeChange: () => { if (state.messages.length === 0) renderEmptyState(); },
    fileAttachments,
    mountChatComposer: (container, props) =>
      window.ChampPanels.mountChatComposer(container, props),
    mountSkillDropdown: (container, props) =>
      window.ChampPanels.mountSkillDropdown(container, props),
  });
  composerPickers = inputMount.composerPickers;
  Object.assign(
    addModelDialogueHook,
    window.ChampPanels.createAddModelDialogueController({
      mountAddModelDialogue: (container, props) =>
        window.ChampPanels?.mountAddModelDialogue?.(container, props),
      setPickerLabelsAfterSave: (model) =>
        composerPickers.setPickerLabelsAfterSave(model),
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

  const { showTourHintIfNeeded } = window.ChampPanels.createTourHintController({
    messagesContainer,
  });

  const providerStatusChrome = window.ChampPanels?.createProviderStatusController?.({
    headerSubtitle,
    headerLeft,
    modelChip,
    modelPickerBtn: composerPickers.parts.modelPickerBtn,
    getModelAutoMode: () => composerPickers.getModelAutoMode(),
    postMessage: (msg) => vscode.postMessage(msg),
  });
  if (!providerStatusChrome) throw new Error('Champ provider status controller failed to mount');

  function renderProviderStatus() {
    providerStatusChrome.update(state.providerStatus);
  }
  renderProviderStatus();

  /** @type {import('../src/chat-message-stream').ChatMessageStreamHandle | null} */
  let chatStream = null;
  let appendMessage = () => { throw new Error('chat stream not ready'); };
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
  let setStreaming = () => {};
  let updateQueueBadge = () => {};
  let saveInputHistory = () => {};
  let loadInputHistory = () => [];

  chatStream = window.ChampPanels.createChatMessageStream({
    messagesContainer,
    state,
    getUserScrolledUp,
    showScrollPill,
    scrollMessagesToBottom,
    postMessage: (msg) => vscode.postMessage(msg),
    setStreaming: (streaming) => setStreaming(streaming),
    onWatchdogFire: () => {
      if (state.streaming) {
        console.warn('[champ] stream watchdog fired: no deltas for 180s — forcing streaming off');
        setStreaming(false);
      }
    },
    getTextarea: () => textarea,
    sendCurrentInput: () => sendCurrentInput(),
    onEmptyPromptSelect: (text) => {
      textarea.value = text;
      textarea.dispatchEvent(new Event('input'));
      textarea.focus();
    },
  });
  ({
    appendMessage,
    appendStreamDelta,
    appendThinking,
    finalizeThinkingBlock,
    scheduleStreamRender,
    appendToolCallCard,
    updateToolCallResult,
    showError,
    showPiiNotice,
    showApprovalDialog,
    renderEmptyState,
  } = {
    appendMessage: chatStream.appendMessage.bind(chatStream),
    appendStreamDelta: chatStream.appendStreamDelta.bind(chatStream),
    appendThinking: chatStream.appendThinking.bind(chatStream),
    finalizeThinkingBlock: chatStream.finalizeThinkingBlock.bind(chatStream),
    scheduleStreamRender: chatStream.scheduleStreamRender.bind(chatStream),
    appendToolCallCard: chatStream.appendToolCallCard.bind(chatStream),
    updateToolCallResult: chatStream.updateToolCallResult.bind(chatStream),
    showError: chatStream.showError.bind(chatStream),
    showPiiNotice: chatStream.showPiiNotice.bind(chatStream),
    showApprovalDialog: chatStream.showApprovalDialog.bind(chatStream),
    renderEmptyState: chatStream.renderEmptyState.bind(chatStream),
  });
  renderEmptyState();

  ({
    updatePrimaryBtn,
    autoResizeTextarea,
    updateQueueBadge,
    saveInputHistory,
    loadInputHistory,
    sendCurrentInput,
    setStreaming,
  } = window.ChampPanels.createComposerInputController({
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

  window.ChampPanels.bindComposerPrimaryButton(primaryBtn, {
    isStreaming: () => state.streaming,
    cancelRequest: () => vscode.postMessage({ type: 'cancelRequest' }),
    sendCurrentInput: () => sendCurrentInput(),
    setStreaming: (s) => setStreaming(s),
  });

  window.ChampPanels.bindComposerTextarea({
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

  function mountOnboardingPanel(templates) {
    messagesContainer.innerHTML = '';
    window.ChampPanels?.mountOnboarding?.(messagesContainer, {
      templates: templates || [],
      onDismiss: renderEmptyState,
      onComplete: renderEmptyState,
    });
  }

  const { injectRunButtons, bindDelegatedCodeCopyClick } =
    window.ChampPanels.createMessageCodeCopy({
      messagesContainer,
      postMessage: (m) => vscode.postMessage(m),
    });
  bindDelegatedCodeCopyClick();

  window.ChampPanels.installExtensionMessageListener({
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
  } catch {}
  window.ChampPanels?.initChatSearch?.();
  vscode.postMessage({ type: 'requestHistory' });
})();