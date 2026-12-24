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
  const renderMarkdown = window.ChampPanels.renderMarkdown;
  const highlightPendingBlocks = window.ChampPanels.highlightPendingBlocks;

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

  // -------------------------------------------------------------------
  // DOM construction — top header
  // -------------------------------------------------------------------

  const root = document.getElementById('app');

  // Top header: app title + model indicator on the left, icon buttons on the right.
  const header = el('div', { class: 'header' });
  const headerLeft = el('div', { class: 'header-left' });
  const headerTitleRow = el('div', { class: 'header-title-row' });
  const headerTitle = el('div', { class: 'header-title' }, ['Champ']);
  const v = typeof window.__CHAMP_VERSION__ === 'string' && window.__CHAMP_VERSION__ ? window.__CHAMP_VERSION__ : '';
  const headerVersion = el('span', { class: 'header-version' }, [v ? `v${v}` : '']);
  headerTitleRow.append(headerTitle, headerVersion);
  const headerSubtitle = el('div', { class: 'header-subtitle' }, ['loading…']);
  const modelChip = el('button', { class: 'model-chip', title: 'Switch model' }, ['…']);
  headerLeft.append(headerTitleRow, headerSubtitle, modelChip);

  const headerRight = el('div', { class: 'header-right' });
  const newChatBtn = iconButton('codicon-add', 'New chat', () => {
    vscode.postMessage({ type: 'newSessionRequest' });
  });
  const historyBtn = iconButton('codicon-history', 'Chat history', (ev) => {
    ev.stopPropagation();
    openSessionOverflowMenu();
  });
  /** Wired after SessionTabBar mounts (tab bar is below header). */
  let openSessionOverflowMenu = () => {};
  // Settings panel — toggled by the gear icon in the header.
  const settingsPanel = el('div', { class: 'settings-panel' });
  settingsPanel.setAttribute('hidden', 'true');

  function renderSettingsPanel() {
    window.ChampPanels?.mountSettingsPanel?.(settingsPanel, {
      providerStatus: state.providerStatus,
      yoloMode: state.yoloMode,
      autocompleteEnabled: state.autocompleteEnabled,
      settingsRegistry: state.settingsRegistry,
      showAdvancedSettings: state.showAdvancedSettings,
      onSettingSave: (key, value) => vscode.postMessage({ type: 'updateSetting', key, value }),
      onSaved: () => {
        settingsPanel.setAttribute('hidden', 'true');
        headerSubtitle.textContent = 'reloading…';
        modelChip.textContent = '…';
      },
      onYoloChange: (enabled) => {
        state.yoloMode = enabled;
        renderSettingsPanel();
      },
      onAutocompleteChange: (enabled) => {
        state.autocompleteEnabled = enabled;
        renderSettingsPanel();
      },
      onShowAdvancedChange: (show) => {
        state.showAdvancedSettings = show;
        renderSettingsPanel();
      },
    });
  }

  const settingsBtn = iconButton('codicon-settings-gear', 'Settings', () => {
    if (settingsPanel.hasAttribute('hidden')) {
      settingsPanel.removeAttribute('hidden');
      renderSettingsPanel();
    } else {
      settingsPanel.setAttribute('hidden', 'true');
    }
  });
  const helpBtn = iconButton('codicon-question', 'Show user guide', () => {
    vscode.postMessage({ type: 'showHelpRequest' });
  });

  // Memory badge button — shows count of stored memories; click opens Memory Bank panel.
  const memoryBadgeBtn = el('button', { class: 'icon-btn', title: 'Memory Bank (empty)' }, ['🧠']);
  memoryBadgeBtn.addEventListener('click', () => {
    vscode.postMessage({ type: 'openMemoryBank' });
  });
  function updateMemoryBadge(count) {
    memoryBadgeBtn.textContent = count > 0 ? `🧠 ${count}` : '🧠';
    memoryBadgeBtn.title = count > 0 ? `${count} memories stored — click to view` : 'Memory Bank (empty)';
  }

  headerRight.append(newChatBtn, historyBtn, memoryBadgeBtn, settingsBtn, helpBtn);

  header.append(headerLeft, headerRight);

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
  openSessionOverflowMenu = () => sessionChrome.openSessionMenu();
  tabBar.append(sessionChromeHost);

  // -------------------------------------------------------------------
  // DOM construction — action bar (below tabs, above messages)
  // -------------------------------------------------------------------

  const actionBar = el('div', { class: 'action-bar' });
  let compactMode = false;

  function actionBtn(label, title, onClick) {
    const btn = el('button', { class: 'action-btn', title });
    if (label && label.startsWith('codicon-')) {
      btn.append(codicon(label.replace('codicon-', '')));
    } else {
      btn.append(document.createTextNode(label || ''));
    }
    btn.addEventListener('click', onClick);
    return btn;
  }

  const compactBtn = actionBtn('codicon-list-flat', 'Compact view', () => {
    compactMode = !compactMode;
    messagesContainer.classList.toggle('compact', compactMode);
    compactBtn.classList.toggle('active', compactMode);
  });
  const deleteChatBtn = actionBtn('codicon-trash', 'Delete chat', () => {
    sessionChrome.deleteActiveSession();
  });
  const copyChatBtn = actionBtn('codicon-copy', 'Copy chat', () => {
    const text = state.messages
      .map(m => `${m.role}: ${m.text}`)
      .join('\n\n');
    vscode.postMessage({ type: 'copyToClipboard', text });
  });
  const actionSpacer = el('div', { class: 'action-spacer' });

  // MCP status panel — toggled by the plug button in the action bar.
  const mcpPanel = el('div', { class: 'mcp-panel' });
  mcpPanel.setAttribute('hidden', 'true');

  function renderMcpPanel(servers) {
    window.ChampPanels?.mountMcpPanel?.(mcpPanel, { servers: servers || [] });
  }

  const mcpBtn = actionBtn('codicon-plug', 'MCP servers', () => {
    if (mcpPanel.hasAttribute('hidden')) {
      mcpPanel.removeAttribute('hidden');
    } else {
      mcpPanel.setAttribute('hidden', 'true');
    }
  });

  // ⚡ Run Agents button — labeled so it's easy to spot
  const multiAgentBtn = el('button', {
    class: 'action-btn multi-agent-btn',
    title: 'Run Multi-Agent Workflow',
  });
  multiAgentBtn.append(codicon('run-all'), document.createTextNode(' Run'));
  multiAgentBtn.addEventListener('click', () => vscode.postMessage({ type: 'runMultiAgent' }));

  const activityLogHost = el('div', { class: 'activity-log-host' });
  const activityLog = window.ChampPanels?.mountActivityLogPanel?.(activityLogHost);
  if (!activityLog) throw new Error('Champ Preact ActivityLogPanel failed to mount');

  const activityBtn = actionBtn('codicon-history', 'Activity log', () => {
    activityLog.toggle();
  });

  const teamsActionBtn = actionBtn('codicon-organization', 'Run agent team', () => {
    vscode.postMessage({ type: 'runTeam' });
  });
  actionBar.append(mcpBtn, multiAgentBtn, activityBtn, teamsActionBtn, compactBtn, deleteChatBtn, copyChatBtn, actionSpacer);

  // -------------------------------------------------------------------
  // DOM construction — messages list
  // -------------------------------------------------------------------

  const messagesContainer = el('div', { class: 'messages' });

  // Scroll pill — floating "↓ new messages" affordance shown when the
  // user scrolls up during streaming. Clicking it jumps to the bottom.
  const scrollPill = el('div', { class: 'scroll-pill', hidden: 'true' }, ['↓ New messages']);
  scrollPill.addEventListener('click', () => {
    messagesContainer.scrollTop = messagesContainer.scrollHeight;
    scrollPill.setAttribute('hidden', 'true');
  });

  // Track whether the user has manually scrolled up.
  let userScrolledUp = false;
  messagesContainer.addEventListener('scroll', () => {
    const { scrollTop, scrollHeight, clientHeight } = messagesContainer;
    const atBottom = scrollHeight - scrollTop - clientHeight < 40;
    userScrolledUp = !atBottom;
    if (atBottom) {
      scrollPill.setAttribute('hidden', 'true');
    }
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

  /** @type {Array<{filename: string, contentBase64: string, mimeType: string, previewUrl?: string}>} */
  const pendingFiles = [];
  const composerHost = el('div', { class: 'preact-chat-composer' });
  const composerParts = window.ChampPanels?.mountChatComposer?.(composerHost, { onRemoveAttachment: (index) => { pendingFiles.splice(index, 1); renderAttachChips(); } });
  if (!composerParts) throw new Error('Champ Preact ChatComposer failed to mount');
  const textarea = composerParts.textarea;
  const attachChips = composerParts.attachChips;
  // Keep the imperative autocomplete dropdown outside the Preact-owned composer root.
  const skillDropdown = el('div', { class: 'skill-dropdown', hidden: 'true' });
  const attachBtn = el('button', { class: 'attach-btn', title: 'Attach file (or paste/drop image)', 'aria-label': 'Attach file or paste image' });
  attachBtn.append(codicon('attach'));
  attachBtn.addEventListener('click', () => vscode.postMessage({ type: 'openFilePickerRequest' }));
  function renderAttachChips() {
    window.dispatchEvent(new CustomEvent('champ:attachmentsUpdated', { detail: pendingFiles.map(file => ({ filename: file.filename, previewUrl: file.previewUrl })) }));
  }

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

  primaryBtn.addEventListener('click', () => {
    if (state.streaming) {
      vscode.postMessage({ type: 'cancelRequest' });
      setStreaming(false);
    } else {
      sendCurrentInput();
    }
  });

  function updatePrimaryBtn() {
    const hasText = textarea.value.trim().length > 0;
    if (state.streaming) {
      primaryBtn.style.display = '';
      primaryBtn.className = 'primary-btn primary-btn--stop';
      primaryBtn.title = 'Stop';
      primaryBtn.innerHTML = '■';
    } else if (hasText) {
      primaryBtn.style.display = '';
      primaryBtn.className = 'primary-btn primary-btn--send';
      primaryBtn.title = 'Send (Enter)';
      primaryBtn.innerHTML = '▶';
    } else {
      primaryBtn.style.display = 'none';
    }
  }

  bottomBar.append(modePickerBtn, modelPickerBtn, bottomSpacer, queueBadge, primaryBtn);

  let skillDebounceTimer = null;
  textarea.addEventListener('input', () => {
    autoResizeTextarea();
    updatePrimaryBtn();
    // Close dropdown immediately if no longer a slash-command prefix.
    const value = textarea.value;
    if (!value.match(/^\/([A-Za-z][\w-]*)?$/)) {
      closeSkillDropdown();
    } else {
      // Debounce the extension-host round-trip so rapid typing doesn't lag.
      clearTimeout(skillDebounceTimer);
      skillDebounceTimer = setTimeout(() => handleSkillInput(), 150);
    }
    // Show @ hint popover when user types a bare '@' (at start or after space).
    const atMatch = value.match(/(^|\s)@$/);
    if (atMatch) {
      showAtHint();
    } else {
      hideAtHint();
    }
  });

  function autoResizeTextarea() {
    textarea.style.height = 'auto';
    textarea.style.height = Math.min(textarea.scrollHeight, 200) + 'px';
  }

  textarea.addEventListener('keydown', (ev) => {
    // Dropdown navigation takes priority over send-on-enter when open.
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
    // Terminal-style history navigation with ArrowUp / ArrowDown.
    // Only activates when the cursor is at the very first line (Up) or
    // last line (Down) of the textarea, so multi-line editing still works.
    if (ev.key === 'ArrowUp' || ev.key === 'ArrowDown') {
      const lines = textarea.value.split('\n');
      const cursorPos = textarea.selectionStart;
      const textBefore = textarea.value.slice(0, cursorPos);
      const isOnFirstLine = !textBefore.includes('\n') || textarea.selectionStart === 0;
      const isOnLastLine = !textarea.value.slice(cursorPos).includes('\n');

      if (ev.key === 'ArrowUp' && isOnFirstLine && state.inputHistory.length > 0) {
        ev.preventDefault();
        if (state.historyIndex === -1) {
          // Save current draft before starting navigation.
          state.historyDraft = textarea.value;
          state.historyIndex = state.inputHistory.length - 1;
        } else if (state.historyIndex > 0) {
          state.historyIndex--;
        }
        textarea.value = state.inputHistory[state.historyIndex];
        textarea.classList.add('history-mode');
        autoResizeTextarea();
        updatePrimaryBtn();
        // Move caret to end.
        textarea.selectionStart = textarea.selectionEnd = textarea.value.length;
        return;
      }

      if (ev.key === 'ArrowDown' && isOnLastLine && state.historyIndex !== -1) {
        ev.preventDefault();
        if (state.historyIndex < state.inputHistory.length - 1) {
          state.historyIndex++;
          textarea.value = state.inputHistory[state.historyIndex];
        } else {
          // Reached the bottom — restore the saved draft.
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

    // Enter sends, Shift+Enter inserts newline.
    if (ev.key === 'Enter' && !ev.shiftKey && !ev.metaKey && !ev.ctrlKey) {
      ev.preventDefault();
      hideAtHint();
      sendCurrentInput();
    }
  });

  // Image paste handler — intercept clipboard images before they
  // become text, convert to base64, and queue as an attachment.
  textarea.addEventListener('paste', (ev) => {
    const items = ev.clipboardData ? Array.from(ev.clipboardData.items) : [];
    const imageItem = items.find((i) => i.type.startsWith('image/'));
    if (!imageItem) return; // let normal paste proceed
    ev.preventDefault();
    const file = imageItem.getAsFile();
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      const result = /** @type {string} */ (reader.result);
      const base64 = result.split(',')[1] || '';
      pendingFiles.push({
        filename: file.name || `paste-${Date.now()}.png`,
        previewUrl: result, // data URL for thumbnail
      });
      renderAttachChips();
      vscode.postMessage({
        type: 'attachFileRequest',
        filename: file.name || `paste-${Date.now()}.png`,
        mimeType: file.type,
        contentBase64: base64,
      });
    };
    reader.readAsDataURL(file);
  });

  // Move attachBtn into the bottom bar (left-most item, before mode picker).
  // The textarea now lives directly inside the unified chatBox.
  bottomBar.prepend(attachBtn);

  // Unified chat input box — textarea on top, bottom strip inside the same border.
  const chatBox = el('div', { class: 'chat-box' });
  chatBox.append(composerHost, bottomBar);

  // Drag-and-drop image support — highlight chatBox on dragover,
  // read dropped image files and send as attachments.
  chatBox.addEventListener('dragover', (ev) => {
    if (!ev.dataTransfer) return;
    const hasImage = Array.from(ev.dataTransfer.items).some((i) =>
      i.kind === 'file' && i.type.startsWith('image/')
    );
    if (!hasImage) return;
    ev.preventDefault();
    ev.dataTransfer.dropEffect = 'copy';
    chatBox.classList.add('drag-over');
  });

  chatBox.addEventListener('dragleave', (ev) => {
    // Only remove the class when leaving the chatBox entirely (not a child).
    if (!chatBox.contains(/** @type {Node} */ (ev.relatedTarget))) {
      chatBox.classList.remove('drag-over');
    }
  });

  chatBox.addEventListener('drop', (ev) => {
    ev.preventDefault();
    chatBox.classList.remove('drag-over');
    const files = ev.dataTransfer ? Array.from(ev.dataTransfer.files) : [];
    for (const file of files) {
      if (!file.type.startsWith('image/')) continue;
      const reader = new FileReader();
      reader.onload = () => {
        const result = /** @type {string} */ (reader.result);
        const base64 = result.split(',')[1] || '';
        pendingFiles.push({ filename: file.name, previewUrl: result });
        renderAttachChips();
        vscode.postMessage({
          type: 'attachFileRequest',
          filename: file.name,
          mimeType: file.type,
          contentBase64: base64,
        });
      };
      reader.readAsDataURL(file);
    }
  });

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

  // Wrap messages + scroll pill in a positioned container.
  const messagesWrapper = el('div', { class: 'messages-wrapper' });
  messagesWrapper.append(messagesContainer, scrollPill);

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

  function updateQueueBadge() {
    const n = state.messageQueue.length;
    queueBadge.style.display = n === 0 ? 'none' : '';
    queueBadge.textContent = n === 1 ? '1 queued' : `${n} queued`;
  }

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

  function saveInputHistory() {
    try {
      const sessionId = state.activeSessionId || sessionChrome.getActiveSessionId();
      if (!sessionId) return; // no session ID yet — skip to avoid 'default' key corruption
      const s = vscode.getState() || {};
      const histories = s.inputHistories || {};
      histories[sessionId] = state.inputHistory.slice(-50);
      vscode.setState({ ...s, inputHistories: histories });
    } catch { /* storage failure must not break send */ }
  }

  function loadInputHistory(sessionId) {
    try {
      const s = vscode.getState() || {};
      return (s.inputHistories || {})[sessionId] || [];
    } catch { return []; }
  }

  function sendCurrentInput() {
    const text = textarea.value.trim();
    if (!text) return;

    // Record in history regardless of whether we send now or queue.
    if (state.inputHistory[state.inputHistory.length - 1] !== text) {
      state.inputHistory.push(text);
      saveInputHistory();        // persist immediately
    }
    state.historyIndex = -1;
    state.historyDraft = '';
    textarea.classList.remove('history-mode');

    // While a response is in-flight, queue the message instead of dropping it.
    if (state.streaming) {
      state.messageQueue.push(text);
      textarea.value = '';
      updateQueueBadge();
      return;
    }
    closeSkillDropdown();
    hideAtHint();
    vscode.postMessage({ type: 'userMessage', text });
    showTourHintIfNeeded();
    appendMessage('user', text);
    state.currentAssistantMessage = appendMessage('assistant', '');
    state.streamingHasText = false;
    // Show thinking dots until first token arrives.
    const cursorBody = state.currentAssistantMessage.querySelector('.body');
    if (cursorBody) cursorBody.classList.add('thinking');
    textarea.value = '';
    autoResizeTextarea();
    // Clear pending attachment chips after sending.
    pendingFiles.length = 0;
    renderAttachChips();
    setStreaming(true);
  }

  // -------------------------------------------------------------------
  // Skill autocomplete (slash commands)
  // -------------------------------------------------------------------

  /**
   * Called on every textarea input event. If the user has typed a /
   * at the very beginning of the input (and hasn't typed a space yet),
   * we send a skillAutocompleteRequest to the host. Otherwise we
   * close any open dropdown.
   */
  function handleSkillInput() {
    const value = textarea.value;
    // Only trigger when the FIRST character is / and there's no space
    // yet (i.e. we're still typing the command name).
    const match = value.match(/^\/([A-Za-z][\w-]*)?$/);
    if (!match) {
      closeSkillDropdown();
      return;
    }
    const prefix = match[1] || '';
    state.lastSkillPrefix = prefix;
    vscode.postMessage({ type: 'skillAutocompleteRequest', prefix });
  }

  function renderSkillDropdown(suggestions, prefix) {
    // Ignore stale responses.
    if (state.lastSkillPrefix !== prefix) return;
    state.skillSuggestions = suggestions;
    if (suggestions.length === 0) {
      closeSkillDropdown();
      return;
    }
    state.skillHighlight = 0;
    window.ChampPanels?.mountSkillDropdown?.(skillDropdown, {
      suggestions,
      highlightedIndex: state.skillHighlight,
      onHover: (idx) => setSkillHighlight(idx),
      onSelect: (idx) => {
        setSkillHighlight(idx);
        acceptSkillCompletion();
      },
    });
    skillDropdown.removeAttribute('hidden');
  }

  function setSkillHighlight(idx) {
    if (state.skillSuggestions.length === 0) return;
    const n = state.skillSuggestions.length;
    state.skillHighlight = ((idx % n) + n) % n;
    refreshHighlight();
  }

  function refreshHighlight() {
    window.dispatchEvent(new CustomEvent('champ:skillHighlight', { detail: { index: state.skillHighlight } }));
  }

  function acceptSkillCompletion() {
    const pick = state.skillSuggestions[state.skillHighlight];
    if (!pick) return;
    // Replace the in-progress /<prefix> with /<full-name> + a trailing
    // space so the user can immediately type their argument.
    textarea.value = `/${pick.name} `;
    textarea.focus();
    // Move the caret to end.
    textarea.selectionStart = textarea.selectionEnd = textarea.value.length;
    closeSkillDropdown();
  }

  function closeSkillDropdown() {
    if (skillDropdown.hasAttribute('hidden') && state.skillSuggestions.length === 0) return;
    state.skillSuggestions = [];
    state.skillHighlight = -1;
    state.lastSkillPrefix = null;
    window.ChampPanels?.mountSkillDropdown?.(skillDropdown, { suggestions: [], highlightedIndex: -1 });
    skillDropdown.setAttribute('hidden', 'true');
  }

  function setStreaming(streaming) {
    state.streaming = streaming;
    updatePrimaryBtn();
    if (streaming) {
      chatStream?.armStreamingWatchdog();
    } else {
      chatStream?.clearStreamingWatchdog();
    }
    if (!streaming && state.currentAssistantMessage) {
      const body = state.currentAssistantMessage.querySelector('.body');
      if (body) {
        body.classList.remove('streaming-cursor');
        body.classList.remove('thinking');
      }
      state.currentAssistantMessage = null;
      state.streamingHasText = false;
    }
    // Drain the queue: send the next message automatically after stream ends.
    if (!streaming && state.messageQueue.length > 0) {
      const next = state.messageQueue.shift();
      updateQueueBadge();
      setTimeout(() => {
        textarea.value = next;
        sendCurrentInput();
      }, 50);
    }
  }

  if (!window.ChampPanels?.createChatMessageStream) {
    throw new Error('ChampPanels chat message stream missing (load components.js first)');
  }
  chatStream = window.ChampPanels.createChatMessageStream({
    messagesContainer,
    state,
    getUserScrolledUp: () => userScrolledUp,
    showScrollPill: () => scrollPill.removeAttribute('hidden'),
    scrollMessagesToBottom: () => { messagesContainer.scrollTop = messagesContainer.scrollHeight; },
    postMessage: (msg) => vscode.postMessage(msg),
    setStreaming,
    onWatchdogFire: () => {
      if (state.streaming) {
        console.warn('[champ] stream watchdog fired: no deltas for 180s — forcing streaming off');
        setStreaming(false);
      }
    },
    getTextarea: () => textarea,
    sendCurrentInput,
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

  // -------------------------------------------------------------------
  // DOM helpers
  // -------------------------------------------------------------------

  function el(tag, attrs, children) {
    const node = document.createElement(tag);
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) {
        if (k === 'class') node.className = v;
        else if (k === 'disabled' && v === 'true') node.setAttribute('disabled', 'disabled');
        else if (v !== undefined) node.setAttribute(k, String(v));
      }
    }
    if (children) {
      for (const child of children) {
        if (typeof child === 'string') node.appendChild(document.createTextNode(child));
        else node.appendChild(child);
      }
    }
    return node;
  }

  /** Create a codicon <i> element: codicon('copy') → <i class="codicon codicon-copy"></i> */
  function codicon(name) {
    return el('i', { class: `codicon codicon-${name}` });
  }

  function option(value, label) {
    const o = document.createElement('option');
    o.value = value;
    o.textContent = label;
    return o;
  }

  /**
   * Build a header icon button. Uses a single character glyph rather
   * than an SVG to keep the bundle tiny — VS Code's font already
   * includes glyphs that look reasonable in any theme.
   */
  /**
   * Build a header icon button. If glyph starts with 'codicon-', render
   * as a codicon <i> element; otherwise use the glyph as text.
   */
  function iconButton(glyph, ariaLabel, onClick) {
    const btn = el('button', { class: 'icon-btn', title: ariaLabel, 'aria-label': ariaLabel });
    if (glyph && glyph.startsWith('codicon-')) {
      btn.append(codicon(glyph.replace('codicon-', '')));
    } else if (glyph) {
      btn.append(document.createTextNode(glyph));
    }
    btn.addEventListener('click', onClick);
    return btn;
  }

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
