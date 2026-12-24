/**
 * Copy buttons on fenced code blocks in the message list (W-WV W.1).
 */

import { injectRunButtons as injectRunButtonsImpl } from "./bash-run-button";

export interface MessageCodeCopyDeps {
  messagesContainer: HTMLElement;
  postMessage: (msg: unknown) => void;
}

export function createMessageCodeCopy(deps: MessageCodeCopyDeps): {
  injectRunButtons: () => void;
  bindDelegatedCodeCopyClick: () => void;
} {
  const { messagesContainer, postMessage } = deps;

  function injectCopyButton(pre: HTMLPreElement): void {
    if (pre.querySelector(".copy-btn")) return;
    const btn = document.createElement("button");
    btn.className = "copy-btn";
    btn.title = "Copy code";
    btn.textContent = "⎘";
    btn.addEventListener("click", () => {
      const code = pre.querySelector("code");
      const text = code
        ? code.dataset.rawCode || code.textContent
        : pre.textContent;
      postMessage({ type: "copyToClipboard", text: text || "" });
      btn.textContent = "✓";
      setTimeout(() => {
        btn.textContent = "⎘";
      }, 1500);
    });
    pre.style.position = "relative";
    pre.appendChild(btn);
  }

  function injectRunButtons(): void {
    injectRunButtonsImpl(injectCopyButton);
    document.querySelectorAll("pre").forEach((pre) => {
      injectCopyButton(pre as HTMLPreElement);
    });
  }

  function bindDelegatedCodeCopyClick(): void {
    messagesContainer.addEventListener("click", (e) => {
      const target = e.target as HTMLElement;
      const btn = target.closest(".code-copy-btn");
      if (!btn) return;
      const code = btn.closest(".code-block-wrapper")?.querySelector("code");
      if (!code) return;
      postMessage({
        type: "copyToClipboard",
        text: code.textContent || "",
      });
      btn.textContent = "✓ Copied";
      setTimeout(() => {
        btn.textContent = "Copy";
      }, 1500);
    });
  }

  return { injectRunButtons, bindDelegatedCodeCopyClick };
}
