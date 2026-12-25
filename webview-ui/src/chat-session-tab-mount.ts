/**
 * Browser-style session tab bar host (W-WV W.1).
 */

import { el } from "./dom-helpers";
import type { SessionTabBarHandle } from "./components/SessionTabBar";

export interface ChatSessionTabMountDeps {
  postMessage: (msg: unknown) => void;
  mountSessionTabBar: (
    container: HTMLElement,
    callbacks: {
      onSwitchSession: (sessionId: string) => void;
      onDeleteSession: (sessionId: string) => void;
      onNewSession: () => void;
      onRestoreDeleted: (label: string) => void;
    },
  ) => SessionTabBarHandle;
  setOpenSessionOverflowMenu: (open: () => void) => void;
}

export function mountChatSessionTabBar(deps: ChatSessionTabMountDeps): {
  tabBar: HTMLElement;
  sessionChrome: SessionTabBarHandle;
} {
  const tabBar = el("div", { class: "tab-bar" });
  const sessionChromeHost = el("div", { class: "session-chrome-host" });
  const sessionChrome = deps.mountSessionTabBar(sessionChromeHost, {
    onSwitchSession: (sessionId) =>
      deps.postMessage({ type: "switchSessionRequest", sessionId }),
    onDeleteSession: (sessionId) =>
      deps.postMessage({ type: "deleteSessionRequest", sessionId }),
    onNewSession: () => deps.postMessage({ type: "newSessionRequest" }),
    onRestoreDeleted: (label) =>
      deps.postMessage({ type: "newSessionRequest", label }),
  });
  deps.setOpenSessionOverflowMenu(() => sessionChrome.openSessionMenu());
  tabBar.append(sessionChromeHost);
  return { tabBar, sessionChrome };
}
