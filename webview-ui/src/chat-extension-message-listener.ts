/**
 * Routes Extension→Webview postMessage events (extracted from main.js, W-WV W.1).
 */
import { handleTerminalChunk } from "./bash-run-button";
import {
  appendEditSummaryPanel,
  appendFileEditDiffCard,
  type FileEditDiffMessage,
} from "./chat-edit-messages";
import type {
  ChatMessageStreamHandle,
  ChatMessageStreamState,
} from "./chat-message-stream";
import {
  injectFollowUps,
  injectRegenerateButton,
} from "./chat-response-extras";
import type { EditSummaryMessage } from "./types";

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
    else node.setAttribute(k, String(v));
  }
  for (const c of children) {
    node.append(typeof c === "string" ? document.createTextNode(c) : c);
  }
  return node;
}

export interface ExtensionMessageListenerState extends ChatMessageStreamState {
  streaming: boolean;
  reasoningContent: string;
  messageQueue: string[];
  activeSessionId: string | null;
  inputHistory: string[];
  historyIndex: number;
  historyDraft: string;
  sessionInputTokens: number;
  sessionOutputTokens: number;
  estimatedCostUsd: number;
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
  settingsRegistry?: {
    categories: unknown[];
    settings: unknown[];
    values: Record<string, unknown>;
  };
  operationalStatus: unknown;
}

interface ActivityLogHandle {
  pushEntry: (toolName: string) => void;
  markResult: (toolName: string, success: boolean) => void;
  clear: () => void;
}

interface SessionChromeHandle {
  getActiveSessionId: () => string | null | undefined;
  updateSessions: (
    sessions: unknown[],
    activeSessionId?: string | null,
  ) => void;
}

interface MetricsFooterHandle {
  update: (msg: unknown) => void;
}

interface WorkflowStripHandle {
  updateRuns: (runs: unknown[]) => void;
}

interface OperationalPanelHandle {
  update: (status: unknown) => void;
}

export interface ExtensionMessageListenerDeps {
  state: ExtensionMessageListenerState;
  postMessage: (msg: unknown) => void;
  messagesContainer: HTMLElement;
  messagesWrapper: HTMLElement;
  textarea: HTMLTextAreaElement;
  settingsPanel: HTMLElement;
  chatStream: ChatMessageStreamHandle | null;
  pendingFiles: Array<{ filename: string; previewUrl?: string }>;
  activityLog: ActivityLogHandle;
  sessionChrome: SessionChromeHandle;
  metricsFooter: MetricsFooterHandle;
  workflowStrip: WorkflowStripHandle;
  operationalPanel: OperationalPanelHandle;
  setStreaming: (streaming: boolean) => void;
  injectRunButtons: () => void;
  renderAttachChips: () => void;
  saveInputHistory: () => void;
  loadInputHistory: (sessionId: string) => string[];
  updateQueueBadge: () => void;
  updatePrimaryBtn: () => void;
  syncSessionTokenCounter: () => void;
  showTourHintIfNeeded: () => void;
  renderSkillDropdown: (suggestions: unknown[], prefix: string) => void;
  renderProviderStatus: () => void;
  renderSettingsPanel: () => void;
  mountOnboardingPanel: (templates: unknown[]) => void;
  renderMcpPanel: (servers: unknown[]) => void;
  updateMemoryBadge: (count: number) => void;
  appendMessage: ChatMessageStreamHandle["appendMessage"];
  appendStreamDelta: ChatMessageStreamHandle["appendStreamDelta"];
  appendThinking: ChatMessageStreamHandle["appendThinking"];
  finalizeThinkingBlock: ChatMessageStreamHandle["finalizeThinkingBlock"];
  scheduleStreamRender: ChatMessageStreamHandle["scheduleStreamRender"];
  appendToolCallCard: ChatMessageStreamHandle["appendToolCallCard"];
  updateToolCallResult: ChatMessageStreamHandle["updateToolCallResult"];
  showApprovalDialog: ChatMessageStreamHandle["showApprovalDialog"];
  showError: ChatMessageStreamHandle["showError"];
  showPiiNotice: ChatMessageStreamHandle["showPiiNotice"];
  renderEmptyState: ChatMessageStreamHandle["renderEmptyState"];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

export function routeExtensionMessage(
  raw: unknown,
  deps: ExtensionMessageListenerDeps,
): void {
  if (!isRecord(raw) || typeof raw.type !== "string") return;
  const msg = raw;
  const {
    state,
    postMessage,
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
  } = deps;

  switch (msg.type) {
    case "streamStart": {
      const userText =
        typeof msg.userText === "string" ? msg.userText : undefined;
      if (userText) appendMessage("user", userText);
      state.currentAssistantMessage = appendMessage("assistant", "");
      state.streamingHasText = false;
      state.reasoningContent = "";
      state.isThinking = false;
      state.hasThinking = false;
      state.thinkingBlock = null;
      const startBody = state.currentAssistantMessage?.querySelector(".body");
      if (startBody) startBody.classList.add("thinking");
      setStreaming(true);
      break;
    }
    case "thinkingDelta":
      state.reasoningContent += String(msg.text ?? "");
      appendThinking(String(msg.text ?? ""));
      break;
    case "streamDelta":
      appendStreamDelta(String(msg.text ?? ""));
      break;
    case "streamEnd":
      setStreaming(false);
      try {
        scheduleStreamRender(true);
        finalizeThinkingBlock();
      } catch (err) {
        console.error("[champ] streamEnd finalize threw:", err);
      }
      for (const card of messagesContainer.querySelectorAll(".tool-card")) {
        if (!(card instanceof HTMLElement)) continue;
        if (!card.dataset.completed) {
          card.dataset.completed = "true";
          const resultEl = card.querySelector(".tool-result");
          if (resultEl && resultEl.textContent === "Running…") {
            resultEl.textContent = "Done";
          }
        }
      }
      try {
        injectRunButtons();
      } catch (err) {
        console.error("[champ] injectRunButtons threw:", err);
      }
      {
        const lastMsg = chatStream?.getLastAssistantMessage();
        if (lastMsg) {
          const body = lastMsg.querySelector(".body");
          const responseText = body
            ? body.dataset.rawText || body.textContent || ""
            : "";
          injectRegenerateButton(lastMsg, postMessage);
          injectFollowUps(lastMsg, responseText, postMessage);
        }
      }
      break;
    case "toolCallStart":
      appendToolCallCard(String(msg.toolName ?? ""), msg.args);
      activityLog.pushEntry(String(msg.toolName ?? ""));
      break;
    case "toolCallResult":
      updateToolCallResult(
        String(msg.toolName ?? ""),
        String(msg.result ?? ""),
        msg.success !== false,
      );
      activityLog.markResult(String(msg.toolName ?? ""), msg.success !== false);
      injectRunButtons();
      break;
    case "approvalRequest":
      showApprovalDialog(
        String(msg.id ?? ""),
        String(msg.description ?? ""),
        msg.preview as Parameters<
          ChatMessageStreamHandle["showApprovalDialog"]
        >[2],
      );
      break;
    case "attachFileAdded":
      pendingFiles.push({ filename: String(msg.filename ?? "") });
      renderAttachChips();
      break;
    case "clearAttachments":
      pendingFiles.length = 0;
      renderAttachChips();
      break;
    case "piiNotice":
      showPiiNotice(String(msg.summary ?? ""));
      break;
    case "error":
      showError(String(msg.message ?? ""));
      if (state.streaming) setStreaming(false);
      break;
    case "modeChanged":
      state.mode = String(msg.mode ?? state.mode);
      if (state.messages.length === 0) renderEmptyState();
      break;
    case "conversationHistory":
      if (state.activeSessionId) saveInputHistory();
      state.messages = [];
      state.currentAssistantMessage = null;
      state.messageQueue = [];
      state.streaming = false;
      {
        const sessionId =
          state.activeSessionId || sessionChrome.getActiveSessionId();
        state.inputHistory = sessionId ? loadInputHistory(sessionId) : [];
      }
      state.historyIndex = -1;
      state.historyDraft = "";
      textarea.classList.remove("history-mode");
      updateQueueBadge();
      updatePrimaryBtn();
      chatStream?.resetSessionAutoApprove();
      activityLog.clear();
      state.sessionInputTokens = 0;
      state.sessionOutputTokens = 0;
      state.estimatedCostUsd = 0;
      syncSessionTokenCounter();
      if (Array.isArray(msg.messages) && msg.messages.length > 0) {
        messagesContainer.innerHTML = "";
        for (const m of msg.messages) {
          if (!isRecord(m)) continue;
          const role =
            m.role === "user"
              ? "user"
              : m.role === "assistant"
                ? "assistant"
                : null;
          if (role) {
            const text =
              typeof m.content === "string"
                ? m.content
                : JSON.stringify(m.content);
            appendMessage(role, text);
          }
        }
        state.currentAssistantMessage = null;
        injectRunButtons();
        showTourHintIfNeeded();
      } else {
        renderEmptyState();
      }
      break;
    case "ready":
      break;
    case "skillAutocompleteResponse":
      renderSkillDropdown(
        Array.isArray(msg.suggestions) ? msg.suggestions : [],
        String(msg.prefix ?? ""),
      );
      break;
    case "providerStatus":
      state.providerStatus = {
        state: String(msg.state ?? "loading"),
        providerName:
          typeof msg.providerName === "string" ? msg.providerName : undefined,
        modelName:
          typeof msg.modelName === "string" ? msg.modelName : undefined,
        errorMessage:
          typeof msg.errorMessage === "string" ? msg.errorMessage : undefined,
        available: Array.isArray(msg.available) ? msg.available : [],
      };
      renderProviderStatus();
      if (!settingsPanel.hasAttribute("hidden")) renderSettingsPanel();
      break;
    case "firstRunWelcome":
      mountOnboardingPanel(Array.isArray(msg.templates) ? msg.templates : []);
      break;
    case "settingUpdateResult":
      if (msg.success && state.settingsRegistry) {
        state.settingsRegistry.values = {
          ...(state.settingsRegistry.values || {}),
          [String(msg.key)]: msg.value,
        };
        renderSettingsPanel();
      }
      window.dispatchEvent(
        new CustomEvent("champ:settingUpdateResult", { detail: msg }),
      );
      break;
    case "settingsRegistry":
      state.settingsRegistry = {
        categories: Array.isArray(msg.categories) ? msg.categories : [],
        settings: Array.isArray(msg.settings) ? msg.settings : [],
        values: isRecord(msg.values) ? msg.values : {},
      };
      window.dispatchEvent(
        new CustomEvent("champ:settingsRegistry", { detail: msg }),
      );
      if (!settingsPanel.hasAttribute("hidden")) renderSettingsPanel();
      break;
    case "onboardingLocalDetected":
      window.dispatchEvent(
        new CustomEvent("champ:onboardingLocalDetected", { detail: msg }),
      );
      break;
    case "onboardingVerification":
      window.dispatchEvent(
        new CustomEvent("champ:onboardingVerification", { detail: msg }),
      );
      break;
    case "sessionList": {
      const activeId =
        typeof msg.activeSessionId === "string" ? msg.activeSessionId : null;
      if (activeId && activeId !== state.activeSessionId) {
        if (state.activeSessionId) saveInputHistory();
        state.activeSessionId = activeId;
        state.inputHistory = loadInputHistory(activeId);
        state.historyIndex = -1;
        state.historyDraft = "";
      }
      sessionChrome.updateSessions(
        Array.isArray(msg.sessions) ? msg.sessions : [],
        activeId ?? undefined,
      );
      break;
    }
    case "metricsUpdate":
      metricsFooter.update(msg);
      break;
    case "sessionTokenUsage":
      state.sessionInputTokens = Number(msg.sessionInputTokens) || 0;
      state.sessionOutputTokens = Number(msg.sessionOutputTokens) || 0;
      state.estimatedCostUsd = Number(msg.estimatedCostUsd) || 0;
      syncSessionTokenCounter();
      break;
    case "mcpStatus":
      renderMcpPanel(Array.isArray(msg.servers) ? msg.servers : []);
      break;
    case "workflowHistoryUpdate":
      workflowStrip.updateRuns(Array.isArray(msg.runs) ? msg.runs : []);
      break;
    case "fileEditDiff":
      appendFileEditDiffCard(
        messagesWrapper,
        msg as unknown as FileEditDiffMessage,
      );
      break;
    case "editSummary":
      appendEditSummaryPanel(
        messagesWrapper,
        msg as unknown as EditSummaryMessage,
        postMessage,
      );
      break;
    case "diffConflict":
      window.dispatchEvent(
        new CustomEvent("champ:diffConflict", { detail: msg }),
      );
      break;
    case "autoContextNotice": {
      const files = Array.isArray(msg.files) ? msg.files : [];
      if (files.length === 0) break;
      const notice = el("div", { class: "auto-context-notice" });
      notice.appendChild(el("span", { class: "auto-context-icon" }, ["📎"]));
      notice.appendChild(
        el("span", { class: "auto-context-text" }, [
          `Auto-included: ${files.map(String).join(", ")}`,
        ]),
      );
      messagesContainer.appendChild(notice);
      setTimeout(() => {
        notice.style.transition = "opacity 0.5s";
        notice.style.opacity = "0";
        setTimeout(() => notice.remove(), 500);
      }, 4000);
      break;
    }
    case "mcpMarketplaceOpen":
      window.dispatchEvent(
        new CustomEvent("champ:mcpMarketplaceOpen", { detail: msg }),
      );
      break;
    case "mcpMarketplaceEntries":
      window.dispatchEvent(
        new CustomEvent("champ:mcpMarketplaceEntries", { detail: msg }),
      );
      break;
    case "mcpMarketplaceInstallComplete":
      window.dispatchEvent(
        new CustomEvent("champ:mcpMarketplaceInstallComplete", { detail: msg }),
      );
      break;
    case "teamRunSnapshot":
      window.dispatchEvent(
        new CustomEvent("champ:teamUpdate", { detail: msg }),
      );
      break;
    case "hunkResolutionResult":
      window.dispatchEvent(
        new CustomEvent("champ:hunkResolutionResult", { detail: msg }),
      );
      break;
    case "memoryBadge":
      updateMemoryBadge(Number(msg.count) || 0);
      break;
    case "terminalOutputChunk":
      handleTerminalChunk(msg as Parameters<typeof handleTerminalChunk>[0]);
      break;
    case "operationalStatus":
      state.operationalStatus = msg.status;
      operationalPanel.update(state.operationalStatus);
      break;
    case "discoveredModels":
      break;
    default:
      break;
  }
}

export function installExtensionMessageListener(
  deps: ExtensionMessageListenerDeps,
): () => void {
  const handler = (event: MessageEvent) => {
    routeExtensionMessage(event.data, deps);
  };
  window.addEventListener("message", handler);
  return () => window.removeEventListener("message", handler);
}
