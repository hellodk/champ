/*
 * Champ chat UI — vanilla JS webview entry point.
 *
 * Layout (Chat UI v2 — Phase A):
 *
 *   ┌──────────────────────────────────────────┐
 *   │ Top header                               │
 *   │   Champ                       [+] [⚙] [?]│
 *   │   <provider:model> indicator             │
 *   ├──────────────────────────────────────────┤
 *   │ Messages                                 │
 *   │  ...                                     │
 *   ├──────────────────────────────────────────┤
 *   │ Input area                               │
 *   │  [skill autocomplete dropdown]           │
 *   │  textarea                                │
 *   │  ── bottom bar ──                        │
 *   │  [Mode ▾] [Model ▾]        [Cancel][Send]│
 *   └──────────────────────────────────────────┘
 *
 * Handles message routing between the host and the DOM. Intentionally
 * framework-free to keep the bundle tiny and avoid a webview build
 * step.
 */
(function () {
  'use strict';

  // VS Code webview API handle — acquired once in the host HTML bootstrap
  // (or here in standalone harnesses) and shared via window.vscode.
  const vscode = window.vscode || acquireVsCodeApi();
  window.vscode = vscode;

  if (!window.ChampPanels?.renderMarkdown || !window.ChampPanels?.highlightPendingBlocks) {
    throw new Error('ChampPanels markdown bridge missing (load components.js first)');
  }
  if (!window.ChampPanels?.el || !window.ChampPanels?.createSkillAutocomplete || !window.ChampPanels?.mountChatShellHeader) {
    throw new Error('ChampPanels shell helpers missing (load components.js first)');
  }
  const renderMarkdown = window.ChampPanels.renderMarkdown;
  const highlightPendingBlocks = window.ChampPanels.highlightPendingBlocks;
  const { el } = window.ChampPanels;

  const state = {
    mode: 'agent',
    messages: /** @type {Array<{role: string, text: string, toolCalls?: Array<any>}>} */ ([]),
    streaming: false,
    streamingHasText: false,
    currentAssistantMessage: /** @type {HTMLElement|null} */ (null),
    /** Reasoning content accumulated for the current assistant response. */
    reasoningContent: '',
    /** True while the model is emitting chain-of-thought. */
    isThinking: false,
    /** True once any reasoning has been emitted this stream. */
    hasThinking: false,
    /** Reference to the current collapsible thinking block element (if any). */
    thinkingBlock: /** @type {HTMLElement|null} */ (null),
    /** Messages typed while a response is in-flight; sent in order after stream ends. */
    messageQueue: /** @type {string[]} */ ([]),
    /** Sent message history for up/down arrow navigation (terminal-style). */
    inputHistory: /** @type {string[]} */ ([]),
    /** Current position in inputHistory when navigating. -1 = not navigating. */
    historyIndex: -1,
    /** Draft saved when the user starts navigating history. */
    historyDraft: '',
    /** Active session ID, used to persist per-session input history. */
    activeSessionId: null,
    /** @type {Array<{name: string, description: string}>} */
    skillSuggestions: [],
    /** Index of the highlighted dropdown row, -1 when closed. */
    skillHighlight: -1,
    /** Last prefix we asked the host for, used to ignore stale responses. */
    lastSkillPrefix: null,
    /** Last providerStatus we received — used to render the header indicator
     *  and the bottom-bar model dropdown. */
    providerStatus: {
      state: 'loading',
      providerName: undefined,
      modelName: undefined,
      errorMessage: undefined,
      available: /** @type {Array<{providerName: string, modelName: string, label: string, unavailable?: string}>} */ ([]),
    },
    /** Whether YOLO mode (skip approval prompts) is enabled. */
    yoloMode: false,
    /** Whether inline autocomplete is enabled. */
    autocompleteEnabled: true,
    /** Running token count for the current chat session. */
    sessionInputTokens: 0,
    sessionOutputTokens: 0,
    estimatedCostUsd: 0,
    /** Unified operational status snapshot pushed by the extension host. */
    operationalStatus: null,
    operationalDetailsOpen: false,
  };

  // Tour / onboarding hints (sessionStorage-backed, one-time per session)
  let tourShown = sessionStorage.getItem('champ-tour-shown') === 'true';
  const addModelDialogueHook = { open: () => {} };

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

  // -------------------------------------------------------------------
  // DOM construction — tab bar (browser-style session tabs)
  // -------------------------------------------------------------------

  const tabBar = el('div', { class: 'tab-bar' });
  const sessionChromeHost = el('div', { class: 'session-chrome-host' });
  const sessionChrome = window.ChampPanels?.mountSessionTabBar?.(sessionChromeHost, {
    onSwitchSession: (sessionId) =>
      vscode.postMessage({ type: 'switchSessionRequest', sessionId }),
    onDeleteSession: (sessionId) =>
      vscode.postMessage({ type: 'deleteSessionRequest', sessionId }),
    onNewSession: () => vscode.postMessage({ type: 'newSessionRequest' }),
    onRestoreDeleted: (label) =>
      vscode.postMessage({ type: 'newSessionRequest', label }),
  });
  if (!sessionChrome) throw new Error('Champ Preact SessionTabBar failed to mount');
  setOpenSessionOverflowMenu(() => sessionChrome.openSessionMenu());
  tabBar.append(sessionChromeHost);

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

  /** @type {import('../src/chat-message-stream').ChatMessageStreamHandle | null} */
  let chatStream = null;
  /** @type {() => void} */
  let renderEmptyState = () => {};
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

  // -------------------------------------------------------------------
  // DOM construction — input area + bottom bar
  // -------------------------------------------------------------------

  const inputArea = el('div', { class: 'input-area' });

  const {
    pendingFiles,
    attachBtn,
    renderAttachChips,
    clearPendingFiles,
    bindChatBoxDragDrop,
    bindTextareaPaste,
  } = window.ChampPanels.createChatFileAttachments({
    postMessage: (m) => vscode.postMessage(m),
  });
  const composerHost = el('div', { class: 'preact-chat-composer' });
  const composerParts = window.ChampPanels?.mountChatComposer?.(composerHost, { onRemoveAttachment: (index) => { pendingFiles.splice(index, 1); renderAttachChips(); } });
  if (!composerParts) throw new Error('Champ Preact ChatComposer failed to mount');
  const textarea = composerParts.textarea;
  const attachChips = composerParts.attachChips;
  // Keep the imperative autocomplete dropdown outside the Preact-owned composer root.
  const skillDropdown = el('div', { class: 'skill-dropdown', hidden: 'true' });
  const {
    handleSkillInput,
    renderSkillDropdown,
    setSkillHighlight,
    acceptSkillCompletion,
    closeSkillDropdown,
  } = window.ChampPanels.createSkillAutocomplete({
    state,
    getTextarea: () => textarea,
    skillDropdown,
    mountSkillDropdown: (container, props) =>
      window.ChampPanels?.mountSkillDropdown?.(container, props),
    postMessage: (m) => vscode.postMessage(m),
  });
  // Bottom bar: Mode picker, Model picker, Cancel/Send buttons.
  const bottomBar = el('div', { class: 'bottom-bar' });

  const composerPickers = window.ChampPanels?.mountComposerModeModelPickers?.({
    getMode: () => state.mode,
    setMode: (m) => { state.mode = m; },
    getProviderStatus: () => state.providerStatus,
    getModelChip: () => modelChip,
    onAfterModeChange: () => { if (state.messages.length === 0) renderEmptyState(); },
    onAddLocalModel: () => addModelDialogueHook.open(),
    postMessage: (msg) => vscode.postMessage(msg),
  });
  if (!composerPickers) throw new Error('Champ composer mode/model pickers failed to mount');
  const { modePickerBtn, modelPickerBtn, modePickerPopup, modelPickerPopup } = composerPickers.parts;
  modelChip.addEventListener('click', (ev) => {
    ev.stopPropagation();
    composerPickers.openModelPickerFromHeader();
  });

  const bottomSpacer = el('div', { class: 'bottom-spacer' });

  // Primary action button — shows Send (blue ▶) when text is present,
  // shows Stop (red ■) while streaming. Hidden when idle with no text.
  // Named primaryBtn to avoid collision with the existing actionBtn() helper above.
  const primaryBtn = el('button', { class: 'primary-btn', title: 'Send' });
  primaryBtn.style.display = 'none';

  const queueBadge = el('span', { class: 'queue-badge' });
  queueBadge.style.cssText = 'display:none;font-size:11px;opacity:0.7;padding:0 6px;white-space:nowrap;align-self:center;';

  let updatePrimaryBtn = () => {};
  let autoResizeTextarea = () => {};
  let sendCurrentInput = () => {};
  let setStreaming = () => {};
  let updateQueueBadge = () => {};
  let saveInputHistory = () => {};
  let loadInputHistory = () => [];

  primaryBtn.addEventListener('click', () => {
    if (state.streaming) {
      vscode.postMessage({ type: 'cancelRequest' });
      setStreaming(false);
    } else {
      sendCurrentInput();
    }
  });

  bottomBar.append(modePickerBtn, modelPickerBtn, bottomSpacer, queueBadge, primaryBtn);

  // Move attachBtn into the bottom bar (left-most item, before mode picker).
  // The textarea now lives directly inside the unified chatBox.
  bottomBar.prepend(attachBtn);

  // Unified chat input box — textarea on top, bottom strip inside the same border.
  const chatBox = el('div', { class: 'chat-box' });
  chatBox.append(composerHost, bottomBar);

  bindChatBoxDragDrop(chatBox);

  const metricsFooterHost = el('div', { class: 'metrics-footer-host' });
  const metricsFooter = window.ChampPanels?.mountMetricsFooter?.(metricsFooterHost);
  if (!metricsFooter) throw new Error('Champ Preact metrics footer failed to mount');

  // @ hint popover — shown when the user types a bare '@'.
  const atHintEl = el('div', { class: 'at-hint', hidden: 'true' });
  atHintEl.innerHTML = `
    <div class="at-hint-title">Context references</div>
    <div class="at-hint-grid">
      <span class="at-hint-sym">@Files(path)</span><span class="at-hint-desc">File contents</span>
      <span class="at-hint-sym">@Folders(path)</span><span class="at-hint-desc">Directory listing</span>
      <span class="at-hint-sym">@Code</span><span class="at-hint-desc">Editor selection</span>
      <span class="at-hint-sym">@Git</span><span class="at-hint-desc">Diff &amp; recent commits</span>
      <span class="at-hint-sym">@Codebase</span><span class="at-hint-desc">Semantic search</span>
      <span class="at-hint-sym">@Symbols(name)</span><span class="at-hint-desc">Workspace symbols</span>
      <span class="at-hint-sym">@Web</span><span class="at-hint-desc">Web search</span>
    </div>`;

  function showAtHint() { atHintEl.removeAttribute('hidden'); }
  function hideAtHint() { atHintEl.setAttribute('hidden', 'true'); }

  const sessionTokenCounterHost = el('div', { class: 'session-token-counter-host' });
  const sessionTokenCounter = window.ChampPanels?.mountSessionTokenCounter?.(sessionTokenCounterHost);
  if (!sessionTokenCounter) throw new Error('Champ Preact session token counter failed to mount');

  function syncSessionTokenCounter() {
    sessionTokenCounter.update({
      sessionInputTokens: state.sessionInputTokens,
      sessionOutputTokens: state.sessionOutputTokens,
      estimatedCostUsd: state.estimatedCostUsd,
    });
  }

  inputArea.append(skillDropdown, atHintEl, chatBox, modePickerPopup, modelPickerPopup, metricsFooterHost, sessionTokenCounterHost);

  const workflowStripHost = el('div', { class: 'workflow-strip-host' });
  const workflowStrip = window.ChampPanels?.mountWorkflowStripPanel?.(workflowStripHost);
  if (!workflowStrip) throw new Error('Champ Preact WorkflowStripPanel failed to mount');

  const opStatusHost = el('div', { class: 'op-status-host' });
  const operationalPanel = window.ChampPanels?.mountOperationalStatusPanel?.(opStatusHost, {
    getDetailsOpen: () => state.operationalDetailsOpen,
    setDetailsOpen: (open) => { state.operationalDetailsOpen = open; },
  });
  if (!operationalPanel) throw new Error('Champ Preact OperationalStatusPanel failed to mount');

  root.append(header, opStatusHost, tabBar, actionBar, mcpPanel, activityLogHost, workflowStripHost, settingsPanel, messagesWrapper, inputArea);

  const providerStatusChrome = window.ChampPanels?.createProviderStatusController?.({
    headerSubtitle,
    headerLeft,
    modelChip,
    modelPickerBtn,
    getModelAutoMode: () => composerPickers.getModelAutoMode(),
    postMessage: (msg) => vscode.postMessage(msg),
  });
  if (!providerStatusChrome) throw new Error('Champ provider status controller failed to mount');

  function renderProviderStatus() {
    providerStatusChrome.update(state.providerStatus);
  }

  renderProviderStatus();

  // -------------------------------------------------------------------
  // Message handling
  // -------------------------------------------------------------------

  function showTourHintIfNeeded() {
    if (tourShown) return;
    tourShown = true;
    sessionStorage.setItem('champ-tour-shown', 'true');
    const banner = el('div', { class: 'tour-banner' });
    banner.append(
      el('span', { class: 'tour-text' }, [
        '💡 Tip: Use @ for context (@Files, @Codebase, @Git), / for slash commands, and switch modes (Ask/Agent/Plan) in the bottom bar.'
      ]),
      Object.assign(el('button', { class: 'tour-dismiss' }, ['✕']), {
        onclick: () => banner.remove()
      })
    );
    messagesContainer.insertBefore(banner, messagesContainer.firstChild);
  }

  if (!window.ChampPanels?.createChatMessageStream) {
    throw new Error('ChampPanels chat message stream missing (load components.js first)');
  }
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

  if (!window.ChampPanels?.createComposerInputController) {
    throw new Error('ChampPanels composer input controller missing (load components.js first)');
  }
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
    renderAttachChips,
    clearPendingFiles,
    showTourHintIfNeeded,
    getChatStream: () => chatStream,
  }));

  let skillDebounceTimer = null;
  textarea.addEventListener('input', () => {
    autoResizeTextarea();
    updatePrimaryBtn();
    const value = textarea.value;
    if (!value.match(/^\/([A-Za-z][\w-]*)?$/)) {
      closeSkillDropdown();
    } else {
      clearTimeout(skillDebounceTimer);
      skillDebounceTimer = setTimeout(() => handleSkillInput(), 150);
    }
    const atMatch = value.match(/(^|\s)@$/);
    if (atMatch) showAtHint();
    else hideAtHint();
  });

  textarea.addEventListener('keydown', (ev) => {
    if (state.skillSuggestions.length > 0 && !skillDropdown.hidden) {
      if (ev.key === 'ArrowDown') {
        ev.preventDefault();
        setSkillHighlight(state.skillHighlight + 1);
        return;
      }
      if (ev.key === 'ArrowUp') {
        ev.preventDefault();
        setSkillHighlight(state.skillHighlight - 1);
        return;
      }
      if (ev.key === 'Tab' || (ev.key === 'Enter' && !ev.metaKey && !ev.ctrlKey)) {
        ev.preventDefault();
        acceptSkillCompletion();
        return;
      }
      if (ev.key === 'Escape') {
        ev.preventDefault();
        closeSkillDropdown();
        return;
      }
    }
    if (ev.key === 'ArrowUp' || ev.key === 'ArrowDown') {
      const cursorPos = textarea.selectionStart;
      const textBefore = textarea.value.slice(0, cursorPos);
      const isOnFirstLine = !textBefore.includes('\n') || textarea.selectionStart === 0;
      const isOnLastLine = !textarea.value.slice(cursorPos).includes('\n');

      if (ev.key === 'ArrowUp' && isOnFirstLine && state.inputHistory.length > 0) {
        ev.preventDefault();
        if (state.historyIndex === -1) {
          state.historyDraft = textarea.value;
          state.historyIndex = state.inputHistory.length - 1;
        } else if (state.historyIndex > 0) {
          state.historyIndex--;
        }
        textarea.value = state.inputHistory[state.historyIndex];
        textarea.classList.add('history-mode');
        autoResizeTextarea();
        updatePrimaryBtn();
        textarea.selectionStart = textarea.selectionEnd = textarea.value.length;
        return;
      }

      if (ev.key === 'ArrowDown' && isOnLastLine && state.historyIndex !== -1) {
        ev.preventDefault();
        if (state.historyIndex < state.inputHistory.length - 1) {
          state.historyIndex++;
          textarea.value = state.inputHistory[state.historyIndex];
        } else {
          state.historyIndex = -1;
          textarea.value = state.historyDraft;
          state.historyDraft = '';
          textarea.classList.remove('history-mode');
        }
        autoResizeTextarea();
        updatePrimaryBtn();
        textarea.selectionStart = textarea.selectionEnd = textarea.value.length;
        return;
      }
    }

    if (ev.key === 'Enter' && !ev.shiftKey && !ev.metaKey && !ev.ctrlKey) {
      ev.preventDefault();
      hideAtHint();
      sendCurrentInput();
    }
  });

  bindTextareaPaste(textarea);

  // -------------------------------------------------------------------
  // Onboarding (first-run) panel — delegated to Preact OnboardingPanel
  // -------------------------------------------------------------------

  function mountOnboardingPanel(templates) {
    messagesContainer.innerHTML = '';
    window.ChampPanels?.mountOnboarding?.(messagesContainer, {
      templates: templates || [],
      onDismiss: renderEmptyState,
      onComplete: renderEmptyState,
    });
  }

  if (!window.ChampPanels?.installExtensionMessageListener) {
    throw new Error('ChampPanels extension message listener missing (load components.js first)');
  }
  window.ChampPanels.installExtensionMessageListener({
    state,
    postMessage: (m) => vscode.postMessage(m),
    messagesContainer,
    messagesWrapper,
    textarea,
    settingsPanel,
    chatStream,
    pendingFiles,
    activityLog,
    sessionChrome,
    metricsFooter,
    workflowStrip,
    operationalPanel,
    setStreaming,
    injectRunButtons,
    renderAttachChips,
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

  // -------------------------------------------------------------------
  // Add Local Model Dialogue
  // -------------------------------------------------------------------

  function showAddModelDialogue() {
    const host = document.createElement('div');
    document.body.appendChild(host);
    window.ChampPanels?.mountAddModelDialogue?.(host, {
      onClose: () => host.remove(),
      onSaved: ({ model }) => {
        composerPickers.setPickerLabelsAfterSave(model);
      },
    });
  }
  addModelDialogueHook.open = showAddModelDialogue;

  // ---------------------------------------------------------------------------
  // Phase 1 — Copy button on every code block (Feature 1)
  // ---------------------------------------------------------------------------

  function injectCopyButton(pre) {
    if (pre.querySelector('.copy-btn')) return; // idempotent
    const btn = document.createElement('button');
    btn.className = 'copy-btn';
    btn.title = 'Copy code';
    btn.textContent = '⎘';
    btn.addEventListener('click', () => {
      const code = pre.querySelector('code');
      const text = code ? (code.dataset.rawCode || code.textContent) : pre.textContent;
      vscode.postMessage({ type: 'copyToClipboard', text: text || '' });
      btn.textContent = '✓';
      setTimeout(() => { btn.textContent = '⎘'; }, 1500);
    });
    pre.style.position = 'relative';
    pre.appendChild(btn);
  }

  // ---------------------------------------------------------------------------
  // Run button injection (delegates to authoritative webview-ui/src/bash-run-button.ts)
  // ---------------------------------------------------------------------------

  function injectRunButtons() {
    window.ChampPanels?.injectRunButtons?.(injectCopyButton);
    // Sweep all pre elements that didn't get a run button (non-bash blocks).
    document.querySelectorAll('pre').forEach(injectCopyButton);
  }

  // Delegated copy handler for code blocks.
  messagesContainer.addEventListener('click', (e) => {
    const btn = e.target.closest('.code-copy-btn');
    if (!btn) return;
    const code = btn.closest('.code-block-wrapper')?.querySelector('code');
    if (!code) return;
    vscode.postMessage({ type: 'copyToClipboard', text: code.textContent || '' });
    btn.textContent = '✓ Copied';
    setTimeout(() => { btn.textContent = 'Copy'; }, 1500);
  });

  // Restore persisted input history if available.
  try {
    const s = vscode.getState() || {};
    if (s.inputHistories) {
      // Will be populated properly when sessionList arrives.
    }
  } catch {}
  // Phase 1 (Feature 4): initialise the conversation search bar.
  window.ChampPanels?.initChatSearch?.();
  // Signal readiness to the host.
  vscode.postMessage({ type: 'requestHistory' });
})();
