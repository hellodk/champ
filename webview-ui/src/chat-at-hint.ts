/**
 * @-reference popover for the chat composer (W-WV W.1).
 */

import { el } from "./dom-helpers";

const AT_HINT_HTML = `
  <div class="at-hint-title">Context references</div>
  <div class="at-hint-grid">
    <span class="at-hint-sym">@Files(path)</span><span class="at-hint-desc">File contents</span>
    <span class="at-hint-sym">@Folders(path)</span><span class="at-hint-desc">Directory listing</span>
    <span class="at-hint-sym">@Code</span><span class="at-hint-desc">Editor selection</span>
    <span class="at-hint-sym">@Git</span><span class="at-hint-desc">Diff &amp; recent commits</span>
    <span class="at-hint-sym">@Codebase</span><span class="at-hint-desc">Semantic search</span>
    <span class="at-hint-sym">@Symbols(name)</span><span class="at-hint-desc">Workspace symbols</span>
    <span class="at-hint-sym">@Web</span><span class="at-hint-desc">Web search</span>
  </div>`;

export function createAtHintPopover(): {
  element: HTMLElement;
  showAtHint: () => void;
  hideAtHint: () => void;
} {
  const element = el("div", { class: "at-hint", hidden: "true" });
  element.innerHTML = AT_HINT_HTML;

  function showAtHint(): void {
    element.removeAttribute("hidden");
  }

  function hideAtHint(): void {
    element.setAttribute("hidden", "true");
  }

  return { element, showAtHint, hideAtHint };
}
