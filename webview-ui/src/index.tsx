// webview-ui/src/index.tsx — Preact app entry point
import { render } from "preact";
import { DiffOverlayPanel } from "./components/DiffOverlayPanel";
import { AgentGraphPanel } from "./components/AgentGraphPanel";
import { McpMarketplacePanel } from "./components/McpMarketplacePanel";
import { MemoryPanel } from "./components/MemoryPanel";
import { TeamBuilderPanel } from "./components/TeamBuilderPanel";
import { RulesEditorPanel } from "./components/RulesEditorPanel";
import {
  OnboardingPanel,
  type OnboardingPanelProps,
} from "./components/OnboardingPanel";
import {
  SettingsPanel,
  type SettingsPanelProps,
} from "./components/SettingsPanel";
import { McpPanel, type McpPanelProps } from "./components/McpPanel";
import {
  AddModelDialogue,
  type AddModelDialogueProps,
} from "./components/AddModelDialogue";
import {
  ApprovalDialog,
  type ApprovalDialogProps,
} from "./components/ApprovalDialog";
import { handleTerminalChunk, injectRunButtons } from "./bash-run-button";
import {
  ChatComposer,
  type ChatComposerProps,
  type ChatComposerParts,
} from "./components/ChatComposer";
import {
  ToolActivityCard,
  type ToolActivityCardProps,
} from "./components/ToolActivityCard";
import {
  MessageEditor,
  type MessageEditorProps,
} from "./components/MessageEditor";
import {
  SkillDropdown,
  type SkillDropdownProps,
} from "./components/SkillDropdown";
import { EmptyState, type EmptyStateProps } from "./components/EmptyState";
import {
  mountSessionTabBar as mountSessionTabBarImpl,
  type SessionTabBarCallbacks,
  type SessionTabBarHandle,
} from "./components/SessionTabBar";
import {
  mountActivityLogPanel as mountActivityLogPanelImpl,
  type ActivityLogPanelHandle,
} from "./components/ActivityLogPanel";
import {
  mountMetricsFooter as mountMetricsFooterImpl,
  mountSessionTokenCounter as mountSessionTokenCounterImpl,
  type MetricsFooterHandle,
  type SessionTokenCounterHandle,
} from "./components/ChatInputMetrics";
import {
  mountWorkflowStripPanel as mountWorkflowStripPanelImpl,
  type WorkflowStripPanelHandle,
} from "./components/WorkflowStripPanel";
import {
  mountOperationalStatusPanel as mountOperationalStatusPanelImpl,
  type OperationalStatusPanelCallbacks,
  type OperationalStatusPanelHandle,
} from "./components/OperationalStatusPanel";
import {
  createProviderStatusController as createProviderStatusControllerImpl,
  type ProviderStatusController,
  type ProviderStatusControllerDeps,
} from "./provider-status-controller";
import {
  mountComposerModeModelPickers as mountComposerModeModelPickersImpl,
  type ComposerPickersDeps,
  type ComposerPickersHandle,
} from "./composer-mode-model-pickers";
import {
  renderMarkdown,
  highlightPendingBlocks,
  applyHighlightToBlock,
} from "./markdown-render";
import {
  createChatMessageStream,
  type ChatMessageStreamDeps,
  type ChatMessageStreamHandle,
} from "./chat-message-stream";
import {
  appendEditSummaryPanel,
  appendFileEditDiffCard,
} from "./chat-edit-messages";
import {
  initChatSearch,
  injectFollowUps,
  injectRegenerateButton,
} from "./chat-response-extras";
import {
  installExtensionMessageListener,
  type ExtensionMessageListenerDeps,
} from "./chat-extension-message-listener";
import { el, codicon, option, iconButton } from "./dom-helpers";
import { createSkillAutocomplete } from "./chat-skill-autocomplete";
import {
  bindComposerPrimaryButton,
  createComposerInputController,
} from "./chat-composer-input";
import {
  mountChatShellHeader,
  type ChatShellHeaderHandle,
} from "./chat-shell-header";
import {
  mountChatActionBar,
  type ChatActionBarHandle,
} from "./chat-action-bar";
import {
  createChatFileAttachments,
  type ChatFileAttachmentsHandle,
} from "./chat-file-attachments";
import {
  mountChatMessagesScroll,
  type ChatMessagesScrollHandle,
} from "./chat-messages-scroll";
import { createAtHintPopover } from "./chat-at-hint";
import { createTourHintController } from "./chat-tour-hint";
import { bindComposerTextarea } from "./chat-composer-textarea-bindings";
import { createMessageCodeCopy } from "./chat-code-copy";
import { createAddModelDialogueController } from "./chat-add-model-dialogue";
import { mountChatSessionTabBar } from "./chat-session-tab-mount";
import { mountChatInputArea } from "./chat-input-area-mount";

function App(): JSX.Element {
  const isMemoryPanel = (
    window as unknown as { __CHAMP_MEMORY_PANEL__?: boolean }
  ).__CHAMP_MEMORY_PANEL__;
  if (isMemoryPanel) {
    return <MemoryPanel />;
  }
  return (
    <>
      <DiffOverlayPanel />
      <AgentGraphPanel />
      <McpMarketplacePanel />
    </>
  );
}

// Main chat view — always mounted
const root = document.getElementById("champ-panels");
if (root) {
  render(<App />, root);
}

// Team builder view — mounted by team-builder-panel.ts
function mountTeamBuilder(container: HTMLElement): void {
  render(<TeamBuilderPanel />, container);
}

// Rules editor view — mounted by rules-editor-panel.ts
function mountRulesEditor(container: HTMLElement): void {
  render(<RulesEditorPanel />, container);
}

// 4-step onboarding wizard — mounted into messagesContainer by main.js
function mountOnboarding(
  container: HTMLElement,
  props: OnboardingPanelProps = {},
): void {
  render(<OnboardingPanel {...props} />, container);
}

function mountSettingsPanel(
  container: HTMLElement,
  props: SettingsPanelProps = {},
): void {
  render(<SettingsPanel {...props} />, container);
}

function mountMcpPanel(
  container: HTMLElement,
  props: McpPanelProps = {},
): void {
  render(<McpPanel {...props} />, container);
}

function mountAddModelDialogue(
  container: HTMLElement,
  props: AddModelDialogueProps = {},
): void {
  render(
    <AddModelDialogue
      {...props}
      onClose={() => {
        render(null, container);
        props.onClose?.();
      }}
    />,
    container,
  );
}

function mountChatComposer(
  container: HTMLElement,
  props: ChatComposerProps,
): ChatComposerParts {
  render(<ChatComposer {...props} />, container);
  const textarea = container.querySelector("textarea[data-champ-composer]");
  const attachChips = container.querySelector(".attach-chips");
  if (!textarea || !attachChips)
    throw new Error("ChatComposer failed to mount");
  return {
    textarea: textarea as HTMLTextAreaElement,
    attachChips: attachChips as HTMLDivElement,
  };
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
function mountMessageEditor(
  container: HTMLElement,
  props: MessageEditorProps,
): void {
  render(<MessageEditor {...props} />, container);
}
function mountSkillDropdown(
  container: HTMLElement,
  props: SkillDropdownProps,
): void {
  render(<SkillDropdown {...props} />, container);
}
function mountEmptyState(container: HTMLElement, props: EmptyStateProps): void {
  render(<EmptyState {...props} />, container);
}

function mountSessionTabBar(
  container: HTMLElement,
  callbacks: SessionTabBarCallbacks,
): SessionTabBarHandle {
  return mountSessionTabBarImpl(container, callbacks);
}

function mountActivityLogPanel(container: HTMLElement): ActivityLogPanelHandle {
  return mountActivityLogPanelImpl(container);
}

function mountMetricsFooter(container: HTMLElement): MetricsFooterHandle {
  return mountMetricsFooterImpl(container);
}

function mountSessionTokenCounter(
  container: HTMLElement,
): SessionTokenCounterHandle {
  return mountSessionTokenCounterImpl(container);
}

function mountWorkflowStripPanel(
  container: HTMLElement,
): WorkflowStripPanelHandle {
  return mountWorkflowStripPanelImpl(container);
}

function mountOperationalStatusPanel(
  container: HTMLElement,
  callbacks: OperationalStatusPanelCallbacks,
): OperationalStatusPanelHandle {
  return mountOperationalStatusPanelImpl(container, callbacks);
}

function createProviderStatusController(
  deps: ProviderStatusControllerDeps,
): ProviderStatusController {
  return createProviderStatusControllerImpl(deps);
}

function mountComposerModeModelPickers(
  deps: ComposerPickersDeps,
): ComposerPickersHandle {
  return mountComposerModeModelPickersImpl(deps);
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

// Expose mount functions and shared DOM helpers for the webview scripts
declare global {
  interface Window {
    ChampPanels: {
      mountTeamBuilder: (container: HTMLElement) => void;
      mountRulesEditor: (container: HTMLElement) => void;
      mountOnboarding: (
        container: HTMLElement,
        props?: OnboardingPanelProps,
      ) => void;
      mountSettingsPanel: (
        container: HTMLElement,
        props?: SettingsPanelProps,
      ) => void;
      mountMcpPanel: (container: HTMLElement, props?: McpPanelProps) => void;
      mountAddModelDialogue: (
        container: HTMLElement,
        props?: AddModelDialogueProps,
      ) => void;
      mountApprovalDialog: (
        container: HTMLElement,
        props: ApprovalDialogProps,
      ) => void;
      mountChatComposer: (
        container: HTMLElement,
        props: ChatComposerProps,
      ) => ChatComposerParts;
      mountToolActivityCard: (
        container: HTMLElement,
        props: ToolActivityCardProps,
      ) => void;
      updateToolActivityCard: (
        container: HTMLElement,
        props: ToolActivityCardProps,
      ) => void;
      mountMessageEditor: (
        container: HTMLElement,
        props: MessageEditorProps,
      ) => void;
      mountSkillDropdown: (
        container: HTMLElement,
        props: SkillDropdownProps,
      ) => void;
      mountEmptyState: (container: HTMLElement, props: EmptyStateProps) => void;
      mountSessionTabBar: (
        container: HTMLElement,
        callbacks: SessionTabBarCallbacks,
      ) => SessionTabBarHandle;
      mountActivityLogPanel: (container: HTMLElement) => ActivityLogPanelHandle;
      mountMetricsFooter: (container: HTMLElement) => MetricsFooterHandle;
      mountSessionTokenCounter: (
        container: HTMLElement,
      ) => SessionTokenCounterHandle;
      mountWorkflowStripPanel: (
        container: HTMLElement,
      ) => WorkflowStripPanelHandle;
      mountOperationalStatusPanel: (
        container: HTMLElement,
        callbacks: OperationalStatusPanelCallbacks,
      ) => OperationalStatusPanelHandle;
      createProviderStatusController: (
        deps: ProviderStatusControllerDeps,
      ) => ProviderStatusController;
      mountComposerModeModelPickers: (
        deps: ComposerPickersDeps,
      ) => ComposerPickersHandle;
      renderMarkdown: typeof renderMarkdown;
      highlightPendingBlocks: typeof highlightPendingBlocks;
      applyHighlightToBlock: typeof applyHighlightToBlock;
      injectRunButtons: typeof injectRunButtons;
      handleTerminalChunk: typeof handleTerminalChunk;
      createChatMessageStream: (
        deps: ChatMessageStreamDeps,
      ) => ChatMessageStreamHandle;
      appendFileEditDiffCard: typeof appendFileEditDiffCard;
      appendEditSummaryPanel: typeof appendEditSummaryPanel;
      injectRegenerateButton: typeof injectRegenerateButton;
      injectFollowUps: typeof injectFollowUps;
      initChatSearch: typeof initChatSearch;
      installExtensionMessageListener: (
        deps: ExtensionMessageListenerDeps,
      ) => () => void;
      el: typeof el;
      codicon: typeof codicon;
      option: typeof option;
      iconButton: typeof iconButton;
      createSkillAutocomplete: typeof createSkillAutocomplete;
      createComposerInputController: typeof createComposerInputController;
      mountChatShellHeader: typeof mountChatShellHeader;
      mountChatActionBar: typeof mountChatActionBar;
      createChatFileAttachments: typeof createChatFileAttachments;
      mountChatMessagesScroll: typeof mountChatMessagesScroll;
      createAtHintPopover: typeof createAtHintPopover;
      createTourHintController: typeof createTourHintController;
      bindComposerTextarea: typeof bindComposerTextarea;
      createMessageCodeCopy: typeof createMessageCodeCopy;
      createAddModelDialogueController: typeof createAddModelDialogueController;
      mountChatSessionTabBar: typeof mountChatSessionTabBar;
      mountChatInputArea: typeof mountChatInputArea;
      bindComposerPrimaryButton: typeof bindComposerPrimaryButton;
    };
  }
}

// The bundle is compiled as an IIFE with globalName "ChampPanels" by
// esbuild.webview.mjs — so we attach to `window.ChampPanels` directly.
window.ChampPanels = Object.assign(window.ChampPanels ?? {}, {
  mountTeamBuilder,
  mountRulesEditor,
  mountOnboarding,
  mountSettingsPanel,
  mountMcpPanel,
  mountAddModelDialogue,
  mountApprovalDialog,
  mountChatComposer,
  mountToolActivityCard,
  updateToolActivityCard,
  mountMessageEditor,
  mountSkillDropdown,
  mountEmptyState,
  mountSessionTabBar,
  mountActivityLogPanel,
  mountMetricsFooter,
  mountSessionTokenCounter,
  mountWorkflowStripPanel,
  mountOperationalStatusPanel,
  createProviderStatusController,
  mountComposerModeModelPickers,
  renderMarkdown,
  highlightPendingBlocks,
  applyHighlightToBlock,
  injectRunButtons,
  handleTerminalChunk,
  createChatMessageStream,
  appendFileEditDiffCard,
  appendEditSummaryPanel,
  injectRegenerateButton,
  injectFollowUps,
  initChatSearch,
  installExtensionMessageListener,
  el,
  codicon,
  option,
  iconButton,
  createSkillAutocomplete,
  createComposerInputController,
  mountChatShellHeader,
  mountChatActionBar,
  createChatFileAttachments,
  mountChatMessagesScroll,
  createAtHintPopover,
  createTourHintController,
  bindComposerTextarea,
  createMessageCodeCopy,
  createAddModelDialogueController,
  mountChatSessionTabBar,
  mountChatInputArea,
  bindComposerPrimaryButton,
});

import { bootstrapChatShell } from "./chat-shell-bootstrap";

export type {
  ChatShellHeaderHandle,
  ChatActionBarHandle,
  ChatFileAttachmentsHandle,
  ChatMessagesScrollHandle,
};

// #app chat shell — legacy static/main.js retired (#600).
if (document.getElementById("app")) {
  const w = window as Window & {
    vscode?: {
      postMessage(message: unknown): void;
      getState(): Record<string, unknown> | undefined;
      setState(state: Record<string, unknown>): void;
    };
  };
  if (w.vscode) {
    bootstrapChatShell(w.vscode);
  }
}
