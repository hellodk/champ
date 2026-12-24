/**
 * One-time onboarding tour banner in the message list (W-WV W.1).
 */

import { el } from "./dom-helpers";

const TOUR_STORAGE_KEY = "champ-tour-shown";

export interface TourHintDeps {
  messagesContainer: HTMLElement;
}

export function createTourHintController(deps: TourHintDeps): {
  showTourHintIfNeeded: () => void;
} {
  let tourShown = sessionStorage.getItem(TOUR_STORAGE_KEY) === "true";
  const { messagesContainer } = deps;

  function showTourHintIfNeeded(): void {
    if (tourShown) return;
    tourShown = true;
    sessionStorage.setItem(TOUR_STORAGE_KEY, "true");
    const banner = el("div", { class: "tour-banner" });
    banner.append(
      el("span", { class: "tour-text" }, [
        "💡 Tip: Use @ for context (@Files, @Codebase, @Git), / for slash commands, and switch modes (Ask/Agent/Plan) in the bottom bar.",
      ]),
      Object.assign(el("button", { class: "tour-dismiss" }, ["✕"]), {
        onclick: () => banner.remove(),
      }),
    );
    messagesContainer.insertBefore(banner, messagesContainer.firstChild);
  }

  return { showTourHintIfNeeded };
}
