/**
 * Messages list container, scroll pill, and scroll tracking (W-WV W.1).
 */

import { el } from "./dom-helpers";

export interface ChatMessagesScrollHandle {
  messagesContainer: HTMLElement;
  messagesWrapper: HTMLElement;
  scrollPill: HTMLElement;
  getUserScrolledUp: () => boolean;
  showScrollPill: () => void;
  scrollMessagesToBottom: () => void;
}

export function mountChatMessagesScroll(): ChatMessagesScrollHandle {
  const messagesContainer = el("div", { class: "messages" });

  const scrollPill = el("div", { class: "scroll-pill", hidden: "true" }, [
    "↓ New messages",
  ]);
  scrollPill.addEventListener("click", () => {
    messagesContainer.scrollTop = messagesContainer.scrollHeight;
    scrollPill.setAttribute("hidden", "true");
  });

  let userScrolledUp = false;
  messagesContainer.addEventListener("scroll", () => {
    const { scrollTop, scrollHeight, clientHeight } = messagesContainer;
    const atBottom = scrollHeight - scrollTop - clientHeight < 40;
    userScrolledUp = !atBottom;
    if (atBottom) {
      scrollPill.setAttribute("hidden", "true");
    }
  });

  const messagesWrapper = el("div", { class: "messages-wrapper" });
  messagesWrapper.append(messagesContainer, scrollPill);

  return {
    messagesContainer,
    messagesWrapper,
    scrollPill,
    getUserScrolledUp: () => userScrolledUp,
    showScrollPill: () => scrollPill.removeAttribute("hidden"),
    scrollMessagesToBottom: () => {
      messagesContainer.scrollTop = messagesContainer.scrollHeight;
    },
  };
}
