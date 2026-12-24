/**
 * Top header chrome for main.js chat shell (W-WV W.1).
 */

import { el, iconButton } from "./dom-helpers";
import type { SettingsPanelProps } from "./components/SettingsPanel";

export interface ChatShellHeaderState {
  providerStatus: SettingsPanelProps["providerStatus"];
  yoloMode: boolean;
  autocompleteEnabled: boolean;
  settingsRegistry?: SettingsPanelProps["settingsRegistry"];
  showAdvancedSettings?: boolean;
}

export interface MountChatShellHeaderDeps {
  getState: () => ChatShellHeaderState;
  postMessage: (msg: unknown) => void;
  mountSettingsPanel?: (
    container: HTMLElement,
    props: SettingsPanelProps,
  ) => void;
}

export interface ChatShellHeaderHandle {
  header: HTMLElement;
  headerLeft: HTMLElement;
  headerSubtitle: HTMLElement;
  modelChip: HTMLButtonElement;
  settingsPanel: HTMLElement;
  renderSettingsPanel: () => void;
  updateMemoryBadge: (count: number) => void;
  setOpenSessionOverflowMenu: (open: () => void) => void;
}

export function mountChatShellHeader(
  deps: MountChatShellHeaderDeps,
): ChatShellHeaderHandle {
  const { getState, postMessage, mountSettingsPanel } = deps;

  let openSessionOverflowMenu: () => void = () => {};

  const header = el("div", { class: "header" });
  const headerLeft = el("div", { class: "header-left" });
  const headerTitleRow = el("div", { class: "header-title-row" });
  const headerTitle = el("div", { class: "header-title" }, ["Champ"]);
  const v =
    typeof (window as unknown as { __CHAMP_VERSION__?: string })
      .__CHAMP_VERSION__ === "string" &&
    (window as unknown as { __CHAMP_VERSION__?: string }).__CHAMP_VERSION__
      ? (window as unknown as { __CHAMP_VERSION__: string }).__CHAMP_VERSION__
      : "";
  const headerVersion = el("span", { class: "header-version" }, [
    v ? `v${v}` : "",
  ]);
  headerTitleRow.append(headerTitle, headerVersion);
  const headerSubtitle = el("div", { class: "header-subtitle" }, ["loading…"]);
  const modelChip = el(
    "button",
    { class: "model-chip", title: "Switch model" },
    ["…"],
  ) as HTMLButtonElement;
  headerLeft.append(headerTitleRow, headerSubtitle, modelChip);

  const headerRight = el("div", { class: "header-right" });
  const newChatBtn = iconButton("codicon-add", "New chat", () => {
    postMessage({ type: "newSessionRequest" });
  });
  const historyBtn = iconButton("codicon-history", "Chat history", (ev) => {
    ev.stopPropagation();
    openSessionOverflowMenu();
  });

  const settingsPanel = el("div", { class: "settings-panel" });
  settingsPanel.setAttribute("hidden", "true");

  function renderSettingsPanel(): void {
    const state = getState();
    mountSettingsPanel?.(settingsPanel, {
      providerStatus: state.providerStatus,
      yoloMode: state.yoloMode,
      autocompleteEnabled: state.autocompleteEnabled,
      settingsRegistry: state.settingsRegistry,
      showAdvancedSettings: state.showAdvancedSettings,
      onSettingSave: (key, value) =>
        postMessage({ type: "updateSetting", key, value }),
      onSaved: () => {
        settingsPanel.setAttribute("hidden", "true");
        headerSubtitle.textContent = "reloading…";
        modelChip.textContent = "…";
      },
      onYoloChange: (enabled) => {
        getState().yoloMode = enabled;
        renderSettingsPanel();
      },
      onAutocompleteChange: (enabled) => {
        getState().autocompleteEnabled = enabled;
        renderSettingsPanel();
      },
      onShowAdvancedChange: (show) => {
        getState().showAdvancedSettings = show;
        renderSettingsPanel();
      },
    });
  }

  const settingsBtn = iconButton("codicon-settings-gear", "Settings", () => {
    if (settingsPanel.hasAttribute("hidden")) {
      settingsPanel.removeAttribute("hidden");
      renderSettingsPanel();
    } else {
      settingsPanel.setAttribute("hidden", "true");
    }
  });
  const helpBtn = iconButton("codicon-question", "Show user guide", () => {
    postMessage({ type: "showHelpRequest" });
  });

  const memoryBadgeBtn = el(
    "button",
    { class: "icon-btn", title: "Memory Bank (empty)" },
    ["🧠"],
  ) as HTMLButtonElement;
  memoryBadgeBtn.addEventListener("click", () => {
    postMessage({ type: "openMemoryBank" });
  });

  function updateMemoryBadge(count: number): void {
    memoryBadgeBtn.textContent = count > 0 ? `🧠 ${count}` : "🧠";
    memoryBadgeBtn.title =
      count > 0
        ? `${count} memories stored — click to view`
        : "Memory Bank (empty)";
  }

  headerRight.append(
    newChatBtn,
    historyBtn,
    memoryBadgeBtn,
    settingsBtn,
    helpBtn,
  );
  header.append(headerLeft, headerRight);

  return {
    header,
    headerLeft,
    headerSubtitle,
    modelChip,
    settingsPanel,
    renderSettingsPanel,
    updateMemoryBadge,
    setOpenSessionOverflowMenu: (open) => {
      openSessionOverflowMenu = open;
    },
  };
}
