/**
 * Action bar below session tabs (W-WV W.1).
 */

import { el, codicon } from "./dom-helpers";
import type { ActivityLogPanelHandle } from "./components/ActivityLogPanel";
import type { McpPanelProps } from "./components/McpPanel";

export interface MountChatActionBarDeps {
  postMessage: (msg: unknown) => void;
  getMessagesContainer: () => HTMLElement;
  getMessages: () => Array<{ role: string; text: string }>;
  sessionChrome: { deleteActiveSession: () => void };
  mountMcpPanel?: (container: HTMLElement, props: McpPanelProps) => void;
  mountActivityLogPanel?: (
    container: HTMLElement,
  ) => ActivityLogPanelHandle | undefined;
}

export interface ChatActionBarHandle {
  actionBar: HTMLElement;
  activityLogHost: HTMLElement;
  mcpPanel: HTMLElement;
  activityLog: ActivityLogPanelHandle;
  renderMcpPanel: (servers: McpPanelProps["servers"]) => void;
}

function actionBtn(
  label: string,
  title: string,
  onClick: () => void,
): HTMLButtonElement {
  const btn = el("button", { class: "action-btn", title }) as HTMLButtonElement;
  if (label && label.startsWith("codicon-")) {
    btn.append(codicon(label.replace("codicon-", "")));
  } else {
    btn.append(document.createTextNode(label || ""));
  }
  btn.addEventListener("click", onClick);
  return btn;
}

export function mountChatActionBar(
  deps: MountChatActionBarDeps,
): ChatActionBarHandle {
  const {
    postMessage,
    getMessagesContainer,
    getMessages,
    sessionChrome,
    mountMcpPanel,
    mountActivityLogPanel,
  } = deps;

  const actionBar = el("div", { class: "action-bar" });
  let compactMode = false;

  const compactBtn = actionBtn("codicon-list-flat", "Compact view", () => {
    compactMode = !compactMode;
    getMessagesContainer().classList.toggle("compact", compactMode);
    compactBtn.classList.toggle("active", compactMode);
  });
  const deleteChatBtn = actionBtn("codicon-trash", "Delete chat", () => {
    sessionChrome.deleteActiveSession();
  });
  const copyChatBtn = actionBtn("codicon-copy", "Copy chat", () => {
    const text = getMessages()
      .map((m) => `${m.role}: ${m.text}`)
      .join("\n\n");
    postMessage({ type: "copyToClipboard", text });
  });
  const actionSpacer = el("div", { class: "action-spacer" });

  const mcpPanel = el("div", { class: "mcp-panel" });
  mcpPanel.setAttribute("hidden", "true");

  function renderMcpPanel(servers: McpPanelProps["servers"]): void {
    mountMcpPanel?.(mcpPanel, { servers: servers || [] });
  }

  const mcpBtn = actionBtn("codicon-plug", "MCP servers", () => {
    if (mcpPanel.hasAttribute("hidden")) {
      mcpPanel.removeAttribute("hidden");
    } else {
      mcpPanel.setAttribute("hidden", "true");
    }
  });

  const multiAgentBtn = el("button", {
    class: "action-btn multi-agent-btn",
    title: "Run Multi-Agent Workflow",
  }) as HTMLButtonElement;
  multiAgentBtn.append(codicon("run-all"), document.createTextNode(" Run"));
  multiAgentBtn.addEventListener("click", () =>
    postMessage({ type: "runMultiAgent" }),
  );

  const activityLogHost = el("div", { class: "activity-log-host" });
  const activityLog = mountActivityLogPanel?.(activityLogHost);
  if (!activityLog) {
    throw new Error("Champ Preact ActivityLogPanel failed to mount");
  }

  const activityBtn = actionBtn("codicon-history", "Activity log", () => {
    activityLog.toggle();
  });

  const teamsActionBtn = actionBtn(
    "codicon-organization",
    "Run agent team",
    () => {
      postMessage({ type: "runTeam" });
    },
  );

  actionBar.append(
    mcpBtn,
    multiAgentBtn,
    activityBtn,
    teamsActionBtn,
    compactBtn,
    deleteChatBtn,
    copyChatBtn,
    actionSpacer,
  );

  return {
    actionBar,
    activityLogHost,
    mcpPanel,
    activityLog,
    renderMcpPanel,
  };
}
