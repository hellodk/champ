/**
 * Composer send/stop, input history, textarea resize, and queue badge (W-WV W.1).
 */

export interface ComposerInputState {
  streaming: boolean;
  messageQueue: string[];
  inputHistory: string[];
  historyIndex: number;
  historyDraft: string;
  activeSessionId: string | null;
  currentAssistantMessage: HTMLElement | null;
  streamingHasText: boolean;
}

export interface ComposerInputDeps {
  state: ComposerInputState;
  getTextarea: () => HTMLTextAreaElement;
  primaryBtn: HTMLButtonElement;
  queueBadge: HTMLElement;
  getVscodeState: () => Record<string, unknown>;
  setVscodeState: (state: Record<string, unknown>) => void;
  getActiveSessionId: () => string | null | undefined;
  postMessage: (msg: unknown) => void;
  closeSkillDropdown: () => void;
  hideAtHint: () => void;
  appendMessage: (role: string, text: string) => HTMLElement;
  renderAttachChips: () => void;
  clearPendingFiles: () => void;
  showTourHintIfNeeded: () => void;
  getChatStream: () => {
    armStreamingWatchdog: () => void;
    clearStreamingWatchdog: () => void;
  } | null;
}

export function createComposerInputController(deps: ComposerInputDeps): {
  updatePrimaryBtn: () => void;
  autoResizeTextarea: () => void;
  updateQueueBadge: () => void;
  saveInputHistory: () => void;
  loadInputHistory: (sessionId: string) => string[];
  sendCurrentInput: () => void;
  setStreaming: (streaming: boolean) => void;
} {
  const {
    state,
    getTextarea,
    primaryBtn,
    queueBadge,
    getVscodeState,
    setVscodeState,
    getActiveSessionId,
    postMessage,
    closeSkillDropdown,
    hideAtHint,
    appendMessage,
    renderAttachChips,
    clearPendingFiles,
    showTourHintIfNeeded,
    getChatStream,
  } = deps;

  function updatePrimaryBtn(): void {
    const textarea = getTextarea();
    const hasText = textarea.value.trim().length > 0;
    if (state.streaming) {
      primaryBtn.style.display = "";
      primaryBtn.className = "primary-btn primary-btn--stop";
      primaryBtn.title = "Stop";
      primaryBtn.innerHTML = "■";
    } else if (hasText) {
      primaryBtn.style.display = "";
      primaryBtn.className = "primary-btn primary-btn--send";
      primaryBtn.title = "Send (Enter)";
      primaryBtn.innerHTML = "▶";
    } else {
      primaryBtn.style.display = "none";
    }
  }

  function autoResizeTextarea(): void {
    const textarea = getTextarea();
    textarea.style.height = "auto";
    textarea.style.height = `${Math.min(textarea.scrollHeight, 200)}px`;
  }

  function updateQueueBadge(): void {
    const n = state.messageQueue.length;
    queueBadge.style.display = n === 0 ? "none" : "";
    queueBadge.textContent = n === 1 ? "1 queued" : `${n} queued`;
  }

  function saveInputHistory(): void {
    try {
      const sessionId = state.activeSessionId || getActiveSessionId();
      if (!sessionId) return;
      const s = getVscodeState();
      const histories = (s.inputHistories as Record<string, string[]>) || {};
      histories[sessionId] = state.inputHistory.slice(-50);
      setVscodeState({ ...s, inputHistories: histories });
    } catch {
      /* storage failure must not break send */
    }
  }

  function loadInputHistory(sessionId: string): string[] {
    try {
      const s = getVscodeState();
      return (s.inputHistories as Record<string, string[]>)?.[sessionId] || [];
    } catch {
      return [];
    }
  }

  function setStreaming(streaming: boolean): void {
    state.streaming = streaming;
    updatePrimaryBtn();
    const chatStream = getChatStream();
    if (streaming) {
      chatStream?.armStreamingWatchdog();
    } else {
      chatStream?.clearStreamingWatchdog();
    }
    if (!streaming && state.currentAssistantMessage) {
      const body = state.currentAssistantMessage.querySelector(".body");
      if (body) {
        body.classList.remove("streaming-cursor");
        body.classList.remove("thinking");
      }
      state.currentAssistantMessage = null;
      state.streamingHasText = false;
    }
    if (!streaming && state.messageQueue.length > 0) {
      const next = state.messageQueue.shift()!;
      updateQueueBadge();
      setTimeout(() => {
        const textarea = getTextarea();
        textarea.value = next;
        sendCurrentInput();
      }, 50);
    }
  }

  function sendCurrentInput(): void {
    const textarea = getTextarea();
    const text = textarea.value.trim();
    if (!text) return;

    if (state.inputHistory[state.inputHistory.length - 1] !== text) {
      state.inputHistory.push(text);
      saveInputHistory();
    }
    state.historyIndex = -1;
    state.historyDraft = "";
    textarea.classList.remove("history-mode");

    if (state.streaming) {
      state.messageQueue.push(text);
      textarea.value = "";
      updateQueueBadge();
      return;
    }
    closeSkillDropdown();
    hideAtHint();
    postMessage({ type: "userMessage", text });
    showTourHintIfNeeded();
    appendMessage("user", text);
    state.currentAssistantMessage = appendMessage("assistant", "");
    state.streamingHasText = false;
    const cursorBody = state.currentAssistantMessage.querySelector(".body");
    if (cursorBody) cursorBody.classList.add("thinking");
    textarea.value = "";
    autoResizeTextarea();
    clearPendingFiles();
    renderAttachChips();
    setStreaming(true);
  }

  return {
    updatePrimaryBtn,
    autoResizeTextarea,
    updateQueueBadge,
    saveInputHistory,
    loadInputHistory,
    sendCurrentInput,
    setStreaming,
  };
}

export function bindComposerPrimaryButton(
  primaryBtn: HTMLButtonElement,
  handlers: {
    isStreaming: () => boolean;
    cancelRequest: () => void;
    sendCurrentInput: () => void;
    setStreaming: (streaming: boolean) => void;
  },
): void {
  primaryBtn.addEventListener("click", () => {
    if (handlers.isStreaming()) {
      handlers.cancelRequest();
      handlers.setStreaming(false);
    } else {
      handlers.sendCurrentInput();
    }
  });
}
