/**
 * Chat composer column: attachments, skill dropdown, bottom bar, metrics (W-WV W.1).
 */

import { el } from "./dom-helpers";
import type { ChatComposerParts } from "./components/ChatComposer";
import {
  mountMetricsFooter,
  mountSessionTokenCounter,
  type MetricsFooterHandle,
  type SessionTokenCounterHandle,
} from "./components/ChatInputMetrics";
import {
  mountWorkflowStripPanel,
  type WorkflowStripPanelHandle,
} from "./components/WorkflowStripPanel";
import {
  mountOperationalStatusPanel,
  type OperationalStatusPanelHandle,
} from "./components/OperationalStatusPanel";
import {
  mountComposerModeModelPickers,
  type ComposerPickersDeps,
  type ComposerPickersHandle,
} from "./composer-mode-model-pickers";
import {
  createSkillAutocomplete,
  type SkillAutocompleteState,
} from "./chat-skill-autocomplete";
import { createAtHintPopover } from "./chat-at-hint";
import type { ChatFileAttachmentsHandle } from "./chat-file-attachments";
import type { SkillDropdownProps } from "./components/SkillDropdown";

export interface ChatInputAreaState extends SkillAutocompleteState {
  mode: string;
  messages: unknown[];
  providerStatus: ReturnType<ComposerPickersDeps["getProviderStatus"]>;
  operationalDetailsOpen: boolean;
  sessionInputTokens: number;
  sessionOutputTokens: number;
  estimatedCostUsd: number;
}

export interface ChatInputAreaMountDeps {
  state: ChatInputAreaState;
  postMessage: (msg: unknown) => void;
  modelChip: HTMLElement;
  onAddLocalModel: () => void;
  onAfterModeChange: () => void;
  fileAttachments: Pick<
    ChatFileAttachmentsHandle,
    | "pendingFiles"
    | "attachBtn"
    | "renderAttachChips"
    | "bindChatBoxDragDrop"
    | "bindTextareaPaste"
  >;
  mountChatComposer: (
    container: HTMLElement,
    props: { onRemoveAttachment: (index: number) => void },
  ) => ChatComposerParts;
  mountSkillDropdown: (
    container: HTMLElement,
    props: SkillDropdownProps,
  ) => void;
}

export interface ChatInputAreaMountResult {
  inputArea: HTMLElement;
  textarea: HTMLTextAreaElement;
  skillDropdown: HTMLElement;
  primaryBtn: HTMLButtonElement;
  queueBadge: HTMLElement;
  composerPickers: ComposerPickersHandle;
  metricsFooter: MetricsFooterHandle;
  sessionTokenCounter: SessionTokenCounterHandle;
  workflowStrip: WorkflowStripPanelHandle;
  operationalPanel: OperationalStatusPanelHandle;
  workflowStripHost: HTMLElement;
  opStatusHost: HTMLElement;
  handleSkillInput: () => void;
  renderSkillDropdown: ReturnType<
    typeof createSkillAutocomplete
  >["renderSkillDropdown"];
  setSkillHighlight: (idx: number) => void;
  acceptSkillCompletion: () => void;
  closeSkillDropdown: () => void;
  showAtHint: () => void;
  hideAtHint: () => void;
  bindTextareaPaste: (textarea: HTMLTextAreaElement) => void;
  syncSessionTokenCounter: () => void;
}

export function mountChatInputArea(
  deps: ChatInputAreaMountDeps,
): ChatInputAreaMountResult {
  const { state, postMessage, modelChip, fileAttachments } = deps;
  const inputArea = el("div", { class: "input-area" });

  const composerHost = el("div", { class: "preact-chat-composer" });
  const composerParts = deps.mountChatComposer(composerHost, {
    onRemoveAttachment: (index) => {
      fileAttachments.pendingFiles.splice(index, 1);
      fileAttachments.renderAttachChips();
    },
  });
  const textarea = composerParts.textarea;

  const skillDropdown = el("div", { class: "skill-dropdown", hidden: "true" });
  const skillAutocomplete = createSkillAutocomplete({
    state,
    getTextarea: () => textarea,
    skillDropdown,
    mountSkillDropdown: (container, props) =>
      deps.mountSkillDropdown(container, props),
    postMessage,
  });

  const bottomBar = el("div", { class: "bottom-bar" });
  const composerPickers = mountComposerModeModelPickers({
    getMode: () => state.mode,
    setMode: (m) => {
      state.mode = m;
    },
    getProviderStatus: () => state.providerStatus,
    getModelChip: () => modelChip as HTMLButtonElement,
    onAfterModeChange: deps.onAfterModeChange,
    onAddLocalModel: deps.onAddLocalModel,
    postMessage,
  });
  const { modePickerBtn, modelPickerBtn, modePickerPopup, modelPickerPopup } =
    composerPickers.parts;
  modelChip.addEventListener("click", (ev) => {
    ev.stopPropagation();
    composerPickers.openModelPickerFromHeader();
  });

  const bottomSpacer = el("div", { class: "bottom-spacer" });
  const primaryBtn = el("button", {
    class: "primary-btn",
    title: "Send",
  }) as HTMLButtonElement;
  primaryBtn.style.display = "none";

  const queueBadge = el("span", { class: "queue-badge" });
  queueBadge.style.cssText =
    "display:none;font-size:11px;opacity:0.7;padding:0 6px;white-space:nowrap;align-self:center;";

  bottomBar.append(
    modePickerBtn,
    modelPickerBtn,
    bottomSpacer,
    queueBadge,
    primaryBtn,
  );
  bottomBar.prepend(fileAttachments.attachBtn);

  const chatBox = el("div", { class: "chat-box" });
  chatBox.append(composerHost, bottomBar);
  fileAttachments.bindChatBoxDragDrop(chatBox);

  const metricsFooterHost = el("div", { class: "metrics-footer-host" });
  const metricsFooter = mountMetricsFooter(metricsFooterHost);

  const { element: atHintEl, showAtHint, hideAtHint } = createAtHintPopover();

  const sessionTokenCounterHost = el("div", {
    class: "session-token-counter-host",
  });
  const sessionTokenCounter = mountSessionTokenCounter(sessionTokenCounterHost);

  function syncSessionTokenCounter(): void {
    sessionTokenCounter.update({
      sessionInputTokens: state.sessionInputTokens,
      sessionOutputTokens: state.sessionOutputTokens,
      estimatedCostUsd: state.estimatedCostUsd,
    });
  }

  inputArea.append(
    skillDropdown,
    atHintEl,
    chatBox,
    modePickerPopup,
    modelPickerPopup,
    metricsFooterHost,
    sessionTokenCounterHost,
  );

  const workflowStripHost = el("div", { class: "workflow-strip-host" });
  const workflowStrip = mountWorkflowStripPanel(workflowStripHost);

  const opStatusHost = el("div", { class: "op-status-host" });
  const operationalPanel = mountOperationalStatusPanel(opStatusHost, {
    getDetailsOpen: () => state.operationalDetailsOpen,
    setDetailsOpen: (open) => {
      state.operationalDetailsOpen = open;
    },
  });

  return {
    inputArea,
    textarea,
    skillDropdown,
    primaryBtn,
    queueBadge,
    composerPickers,
    metricsFooter,
    sessionTokenCounter,
    workflowStrip,
    operationalPanel,
    workflowStripHost,
    opStatusHost,
    ...skillAutocomplete,
    showAtHint,
    hideAtHint,
    bindTextareaPaste: fileAttachments.bindTextareaPaste,
    syncSessionTokenCounter,
  };
}
