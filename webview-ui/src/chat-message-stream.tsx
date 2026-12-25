/**
 * Chat message list DOM: append, stream deltas, thinking, tool cards, errors.
 * Extracted from main.js (W-WV W.1).
 */
import { render } from "preact";
import {
  MessageEditor,
  type MessageEditorProps,
} from "./components/MessageEditor";
import {
  ToolActivityCard,
  type ToolActivityCardProps,
} from "./components/ToolActivityCard";
import { EmptyState, type EmptyStateProps } from "./components/EmptyState";
import {
  ApprovalDialog,
  type ApprovalDialogProps,
} from "./components/ApprovalDialog";
import { highlightPendingBlocks, renderMarkdown } from "./markdown-render";

const STREAM_WATCHDOG_MS = 180_000;

type ElAttrs = Record<string, string | boolean | undefined>;

function el(
  tag: string,
  attrs: ElAttrs = {},
  children: (string | Node)[] = [],
): HTMLElement {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === false) continue;
    if (k === "class") node.className = String(v);
    else if (k === "hidden" && v) node.setAttribute("hidden", "true");
    else if (k === "textContent") node.textContent = String(v);
    else node.setAttribute(k, String(v));
  }
  for (const c of children) {
    node.append(typeof c === "string" ? document.createTextNode(c) : c);
  }
  return node;
}

function codicon(name: string): HTMLElement {
  return el("i", { class: `codicon codicon-${name}` });
}

export interface ChatMessageRecord {
  role: string;
  text: string;
  toolCalls?: unknown[];
}

export interface ChatMessageStreamState {
  messages: ChatMessageRecord[];
  currentAssistantMessage: HTMLElement | null;
  streamingHasText: boolean;
  isThinking: boolean;
  hasThinking: boolean;
  thinkingBlock: HTMLElement | null;
  mode: string;
}

export interface ChatMessageStreamDeps {
  messagesContainer: HTMLElement;
  state: ChatMessageStreamState;
  getUserScrolledUp: () => boolean;
  showScrollPill: () => void;
  scrollMessagesToBottom: () => void;
  postMessage: (msg: unknown) => void;
  setStreaming: (streaming: boolean) => void;
  onWatchdogFire: () => void;
  getTextarea: () => HTMLTextAreaElement;
  sendCurrentInput: () => void;
  onEmptyPromptSelect: (text: string) => void;
}

export interface ChatMessageStreamHandle {
  appendMessage(role: string, text: string): HTMLElement;
  appendStreamDelta(text: string): void;
  appendThinking(text: string): void;
  finalizeThinkingBlock(): void;
  scheduleStreamRender(isFinal: boolean): void;
  appendToolCallCard(toolName: string, args: unknown): HTMLElement;
  updateToolCallResult(
    toolName: string,
    result: string,
    success: boolean,
  ): void;
  showError(message: string): void;
  showPiiNotice(summary: string): void;
  showApprovalDialog(
    id: string,
    description: string,
    preview: ApprovalDialogProps["preview"],
  ): void;
  renderEmptyState(): void;
  armStreamingWatchdog(): void;
  clearStreamingWatchdog(): void;
  resetSessionAutoApprove(): void;
  getLastAssistantMessage(): HTMLElement | null;
}

export function createChatMessageStream(
  deps: ChatMessageStreamDeps,
): ChatMessageStreamHandle {
  const {
    messagesContainer,
    state,
    getUserScrolledUp,
    showScrollPill,
    scrollMessagesToBottom,
    postMessage,
    setStreaming,
    onWatchdogFire,
    getTextarea,
    sendCurrentInput,
    onEmptyPromptSelect,
  } = deps;

  let streamWatchdogTimer: ReturnType<typeof setTimeout> | null = null;
  let streamRenderQueued = false;
  let sessionAutoApprove = false;
  let lastAssistantMsg: HTMLElement | null = null;

  function armStreamingWatchdog(): void {
    clearStreamingWatchdog();
    streamWatchdogTimer = setTimeout(() => {
      streamWatchdogTimer = null;
      onWatchdogFire();
    }, STREAM_WATCHDOG_MS);
  }

  function clearStreamingWatchdog(): void {
    if (streamWatchdogTimer) {
      clearTimeout(streamWatchdogTimer);
      streamWatchdogTimer = null;
    }
  }

  function mountMessageEditor(
    container: HTMLElement,
    props: MessageEditorProps,
  ): void {
    render(<MessageEditor {...props} />, container);
  }

  function mountToolActivityCard(
    container: HTMLElement,
    props: ToolActivityCardProps,
  ): void {
    render(<ToolActivityCard {...props} />, container);
  }

  function updateToolActivityCard(
    container: HTMLElement,
    props: ToolActivityCardProps,
  ): void {
    render(<ToolActivityCard {...props} />, container);
  }

  function mountEmptyState(
    container: HTMLElement,
    props: EmptyStateProps,
  ): void {
    render(<EmptyState {...props} />, container);
  }

  function mountApprovalDialog(
    container: HTMLElement,
    props: ApprovalDialogProps,
  ): void {
    const unmount = () => render(null, container);
    render(
      <ApprovalDialog
        {...props}
        onAllow={() => {
          unmount();
          props.onAllow?.();
        }}
        onAllowSession={() => {
          unmount();
          props.onAllowSession?.();
        }}
        onDeny={() => {
          unmount();
          props.onDeny?.();
        }}
        onDenyStop={() => {
          unmount();
          props.onDenyStop?.();
        }}
      />,
      container,
    );
  }

  function flushStreamRender(isFinal: boolean): void {
    const body = state.currentAssistantMessage
      ? state.currentAssistantMessage.querySelector(".body")
      : null;
    if (!body) return;
    const raw = body.dataset.rawText || "";
    if (!raw && !isFinal) return;
    body.innerHTML = renderMarkdown(raw);
    if (isFinal) {
      highlightPendingBlocks(body);
    }
    if (getUserScrolledUp()) {
      showScrollPill();
    } else {
      scrollMessagesToBottom();
    }
  }

  function scheduleStreamRender(isFinal: boolean): void {
    if (isFinal) {
      streamRenderQueued = false;
      flushStreamRender(true);
      return;
    }
    if (streamRenderQueued) return;
    streamRenderQueued = true;
    requestAnimationFrame(() => {
      streamRenderQueued = false;
      flushStreamRender(false);
    });
  }

  function activateMessageEdit(
    messageEl: HTMLElement,
    bodyEl: HTMLElement,
    originalText: string,
    onConfirm: (newText: string) => void,
    onCancel: () => void,
  ): void {
    const mount = el("div", { class: "preact-message-editor" });
    bodyEl.innerHTML = "";
    bodyEl.append(mount);
    mountMessageEditor(mount, {
      value: originalText,
      onConfirm,
      onCancel,
    });
    const input = mount.querySelector("textarea");
    input?.focus();
    if (input instanceof HTMLTextAreaElement) {
      input.selectionStart = input.selectionEnd = input.value.length;
    }
  }

  function appendMessage(role: string, text: string): HTMLElement {
    if (state.messages.length === 0) {
      messagesContainer.innerHTML = "";
    }
    const msgIdx = state.messages.length;
    const msg: ChatMessageRecord = { role, text, toolCalls: [] };
    state.messages.push(msg);

    const messageEl = el("div", { class: `message ${role}` });
    const bodyEl = el("div", { class: "body" });
    if (text) {
      if (role === "assistant") {
        bodyEl.dataset.rawText = text;
        bodyEl.innerHTML = renderMarkdown(text);
        highlightPendingBlocks(bodyEl);
      } else {
        bodyEl.textContent = text;
      }
    }

    const actions = el("div", { class: "msg-actions" });

    if (role === "user") {
      const retryBtn = el("button", {
        class: "msg-action",
        title: "Retry",
      });
      retryBtn.append(codicon("refresh"));
      retryBtn.addEventListener("click", () => {
        const originalText = state.messages[msgIdx]?.text || text;
        state.messages.splice(msgIdx);
        state.currentAssistantMessage = null;
        messagesContainer.innerHTML = "";
        if (state.messages.length === 0) renderEmptyState();
        else {
          for (const m of state.messages) appendMessage(m.role, m.text);
        }
        const textarea = getTextarea();
        textarea.value = originalText;
        sendCurrentInput();
      });
      const copyBtn = el("button", { class: "msg-action", title: "Copy" });
      copyBtn.append(codicon("copy"));
      copyBtn.addEventListener("click", () => {
        postMessage({
          type: "copyToClipboard",
          text: bodyEl.textContent || "",
        });
      });
      const editBtn = el("button", { class: "msg-action", title: "Edit" });
      editBtn.append(codicon("edit"));
      editBtn.addEventListener("click", () => {
        const originalText = state.messages[msgIdx]?.text || text;
        activateMessageEdit(
          messageEl,
          bodyEl,
          originalText,
          (newText) => {
            bodyEl.textContent = newText;
            state.messages[msgIdx].text = newText;
            postMessage({
              type: "editUserMessage",
              originalText,
              newText,
            });
          },
          () => {
            bodyEl.textContent = state.messages[msgIdx]?.text || originalText;
          },
        );
      });
      actions.append(retryBtn, editBtn, copyBtn);
    }

    if (role === "assistant") {
      const copyBtn = el("button", { class: "msg-action", title: "Copy" });
      copyBtn.append(codicon("copy"));
      copyBtn.addEventListener("click", () => {
        postMessage({
          type: "copyToClipboard",
          text: bodyEl.textContent || "",
        });
      });
      const delBtn = el("button", { class: "msg-action", title: "Delete" });
      delBtn.append(codicon("trash"));
      delBtn.addEventListener("click", () => {
        state.messages.splice(msgIdx, 1);
        messageEl.remove();
      });
      actions.append(copyBtn, delBtn);
    }

    messageEl.append(bodyEl, actions);
    messagesContainer.append(messageEl);
    if (!getUserScrolledUp()) {
      scrollMessagesToBottom();
    }
    if (role === "assistant") {
      lastAssistantMsg = messageEl;
    }
    return messageEl;
  }

  function ensureThinkingBlock(): HTMLElement | null {
    if (state.thinkingBlock?.isConnected) return state.thinkingBlock;
    const msg = state.currentAssistantMessage;
    if (!msg) return null;
    const block = el("div", { class: "thinking-block collapsed" });
    const header = el("div", {
      class: "thinking-header",
      tabindex: "0",
      "aria-expanded": "false",
      role: "button",
    });
    const icon = el("span", { class: "thinking-icon", textContent: "🧠" });
    const label = el("span", {
      class: "thinking-label",
      textContent: "Thinking…",
    });
    const chevron = el("span", { class: "thinking-chevron" });
    header.append(icon, label, chevron);
    const body = el("div", { class: "thinking-body" });
    body.dataset.rawText = "";
    block.append(header, body);
    const toggle = () => {
      const collapsed = block.classList.toggle("collapsed");
      header.setAttribute("aria-expanded", String(!collapsed));
    };
    header.addEventListener("click", toggle);
    header.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        toggle();
      }
    });
    const bodyEl = msg.querySelector(".body");
    if (bodyEl) msg.insertBefore(block, bodyEl);
    else msg.prepend(block);
    state.thinkingBlock = block;
    return block;
  }

  function appendStreamDelta(text: string): void {
    armStreamingWatchdog();
    if (!state.currentAssistantMessage) {
      state.currentAssistantMessage = appendMessage("assistant", "");
      const b = state.currentAssistantMessage.querySelector(".body");
      if (b) b.classList.add("streaming-cursor");
    }
    const body = state.currentAssistantMessage?.querySelector(".body");
    if (!state.streamingHasText && body) {
      state.streamingHasText = true;
      body.classList.remove("thinking");
      body.classList.add("streaming-cursor");
    }
    if (body) {
      const raw = (body.dataset.rawText || "") + text;
      body.dataset.rawText = raw;
      scheduleStreamRender(false);
    }
  }

  function appendThinking(text: string): void {
    armStreamingWatchdog();
    if (!state.currentAssistantMessage) {
      state.currentAssistantMessage = appendMessage("assistant", "");
    }
    const block = ensureThinkingBlock();
    if (!block) return;
    state.isThinking = true;
    state.hasThinking = true;
    const body = state.currentAssistantMessage?.querySelector(".body");
    if (body?.classList.contains("thinking")) {
      body.classList.remove("thinking");
      if (state.streamingHasText) body.classList.add("streaming-cursor");
    }
    const tb = block.querySelector(".thinking-body");
    if (!(tb instanceof HTMLElement)) return;
    tb.dataset.rawText = (tb.dataset.rawText || "") + text;
    tb.textContent = tb.dataset.rawText;
    if (!getUserScrolledUp()) {
      scrollMessagesToBottom();
    }
  }

  function finalizeThinkingBlock(): void {
    if (!state.hasThinking) return;
    const label = state.thinkingBlock?.querySelector(".thinking-label");
    if (label) label.textContent = "Thinking";
  }

  function appendToolCallCard(toolName: string, args: unknown): HTMLElement {
    if (!state.currentAssistantMessage) {
      state.currentAssistantMessage = appendMessage("assistant", "");
      const body = state.currentAssistantMessage.querySelector(".body");
      if (body) body.classList.add("streaming-cursor");
    }
    const card = el("div", { class: "tool-card-host" });
    card.dataset.collapsed = "true";
    card.dataset.toolName = toolName;
    card.dataset.toolArgs = JSON.stringify(args || {});
    const copyCb = (t: string) =>
      postMessage({ type: "copyToClipboard", text: t });
    const openFileCb = (filePath: string) =>
      postMessage({ type: "openGeneratedFileRequest", filePath });
    mountToolActivityCard(card, {
      toolName,
      args: (args || {}) as ToolActivityCardProps["args"],
      onCopy: copyCb,
      onOpenFile: openFileCb,
    });
    state.currentAssistantMessage.append(card);
    scrollMessagesToBottom();
    return card;
  }

  function updateToolCallResult(
    toolName: string,
    result: string,
    success: boolean,
  ): void {
    const cards = messagesContainer.querySelectorAll(".tool-card-host");
    for (let i = cards.length - 1; i >= 0; i--) {
      const card = cards[i];
      if (!(card instanceof HTMLElement)) continue;
      if (card.dataset.toolName === toolName && !card.dataset.completed) {
        card.dataset.completed = "true";
        if (!success) card.classList.add("error");
        let args: ToolActivityCardProps["args"] = {};
        try {
          args = JSON.parse(card.dataset.toolArgs || "{}");
        } catch {
          args = {};
        }
        const copyCb = (t: string) =>
          postMessage({ type: "copyToClipboard", text: t });
        const openFileCb = (filePath: string) =>
          postMessage({ type: "openGeneratedFileRequest", filePath });
        updateToolActivityCard(card, {
          toolName,
          args,
          result: result || (success ? "Done" : "Failed"),
          success,
          onCopy: copyCb,
          onOpenFile: openFileCb,
        });
        return;
      }
    }
  }

  function getErrorHint(msg: string): string | null {
    if (/unauthorized|401|api.?key|authentication/i.test(msg)) {
      return "Run Champ: Set API Key from the command palette (Ctrl+Shift+P).";
    }
    if (/econnrefused|connection refused|ECONNREFUSED/i.test(msg)) {
      return "Is your local server running? For Ollama try: ollama serve";
    }
    if (/enotfound|network|getaddrinfo/i.test(msg)) {
      return "Check your network connection and provider base URL in .champ/config.yaml.";
    }
    if (/context.?length|token.?limit|too long/i.test(msg)) {
      return "The conversation is too long. Start a new chat or use a model with a larger context window.";
    }
    return null;
  }

  function showError(message: string): void {
    const messageEl = el("div", { class: "message error" });
    const bodyEl = el("div", { class: "body" });
    bodyEl.appendChild(document.createTextNode(message));
    const hint = getErrorHint(message);
    if (hint) {
      bodyEl.append(el("p", { class: "error-hint" }, [hint]));
    }
    messageEl.append(bodyEl);
    messagesContainer.append(messageEl);
    scrollMessagesToBottom();
    setStreaming(false);
  }

  function showPiiNotice(summary: string): void {
    const notice = el("div", { class: "pii-notice" });
    const em = el("em", {}, [summary]);
    notice.append(document.createTextNode("🔒 "), em);
    messagesContainer.append(notice);
    if (!getUserScrolledUp()) scrollMessagesToBottom();
    setTimeout(() => notice.remove(), 8000);
  }

  function showApprovalDialog(
    id: string,
    description: string,
    preview: ApprovalDialogProps["preview"],
  ): void {
    if (sessionAutoApprove) {
      postMessage({ type: "approvalResponse", id, approved: true });
      return;
    }
    const host = el("div");
    messagesContainer.append(host);
    mountApprovalDialog(host, {
      id,
      description,
      preview,
      onAllow: () => host.remove(),
      onAllowSession: () => {
        sessionAutoApprove = true;
        host.remove();
      },
      onDeny: () => host.remove(),
      onDenyStop: () => {
        host.remove();
        setStreaming(false);
      },
    });
    scrollMessagesToBottom();
  }

  function renderEmptyState(): void {
    messagesContainer.innerHTML = "";
    mountEmptyState(messagesContainer, {
      mode: state.mode || "agent",
      onSelectPrompt: (text: string) => onEmptyPromptSelect(text),
    });
  }

  function resetSessionAutoApprove(): void {
    sessionAutoApprove = false;
  }

  return {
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
    armStreamingWatchdog,
    clearStreamingWatchdog,
    resetSessionAutoApprove,
    getLastAssistantMessage: () => lastAssistantMsg,
  };
}
