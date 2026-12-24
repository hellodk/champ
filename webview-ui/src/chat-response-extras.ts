/**
 * Post-response regenerate button, follow-up chips, and conversation search (W-WV W.1).
 */

export function getSuggestedFollowUps(responseText: string): string[] {
  const lower = responseText.toLowerCase();
  if (
    lower.includes("```") ||
    lower.includes("function") ||
    lower.includes("class ")
  ) {
    return [
      "Explain this code",
      "Write tests for this",
      "What could go wrong?",
    ];
  }
  if (
    lower.includes("error") ||
    lower.includes("exception") ||
    lower.includes("failed")
  ) {
    return ["How do I fix this?", "Show me an example", "What causes this?"];
  }
  if (
    lower.includes("because") ||
    lower.includes("means") ||
    lower.includes("refers to")
  ) {
    return [
      "Give me an example",
      "What are the alternatives?",
      "Go deeper on this",
    ];
  }
  return ["Can you elaborate?", "Show me an example", "What should I do next?"];
}

export function injectRegenerateButton(
  msgEl: HTMLElement,
  postMessage: (msg: unknown) => void,
): void {
  document.getElementById("champ-regen-btn")?.remove();
  const btn = document.createElement("button");
  btn.id = "champ-regen-btn";
  btn.className = "regen-btn";
  btn.textContent = "↺ Regenerate";
  btn.title = "Re-run the last prompt with a fresh response";
  btn.addEventListener("click", () => {
    btn.remove();
    document.getElementById("champ-followups")?.remove();
    postMessage({ type: "regenerateResponse" });
  });
  msgEl.parentNode?.insertBefore(btn, msgEl.nextSibling);
}

export function injectFollowUps(
  msgEl: HTMLElement,
  responseText: string,
  postMessage: (msg: unknown) => void,
): void {
  document.getElementById("champ-followups")?.remove();
  const suggestions = getSuggestedFollowUps(responseText);
  const container = document.createElement("div");
  container.id = "champ-followups";
  container.className = "followup-chips";
  for (const s of suggestions) {
    const chip = document.createElement("button");
    chip.className = "followup-chip";
    chip.textContent = s;
    chip.addEventListener("click", () => {
      container.remove();
      document.getElementById("champ-regen-btn")?.remove();
      const input =
        document.getElementById("userInput") ||
        document.querySelector("textarea");
      if (input instanceof HTMLTextAreaElement) {
        input.value = s;
        input.dispatchEvent(new Event("input"));
      }
      postMessage({ type: "userMessage", text: s });
    });
    container.appendChild(chip);
  }
  msgEl.parentNode?.insertBefore(container, msgEl.nextSibling);
}

export function initChatSearch(): void {
  if (document.getElementById("chat-search")) return;
  const bar = document.createElement("div");
  bar.id = "chat-search";
  bar.innerHTML =
    '<input id="chat-search-input" type="text" placeholder="Search conversation…" /><button id="chat-search-clear" style="display:none">×</button>';
  const app = document.getElementById("app");
  if (!app) return;
  app.insertBefore(bar, app.firstChild);

  const input = document.getElementById(
    "chat-search-input",
  ) as HTMLInputElement | null;
  const clear = document.getElementById("chat-search-clear");
  if (!input || !clear) return;

  input.addEventListener("input", () => {
    const q = input.value.trim().toLowerCase();
    clear.style.display = q ? "" : "none";
    document.querySelectorAll(".message, .msg-row").forEach((node) => {
      if (!(node instanceof HTMLElement)) return;
      node.style.display =
        !q || node.textContent?.toLowerCase().includes(q) ? "" : "none";
    });
  });
  clear.addEventListener("click", () => {
    input.value = "";
    clear.style.display = "none";
    document.querySelectorAll(".message, .msg-row").forEach((node) => {
      if (node instanceof HTMLElement) node.style.display = "";
    });
  });
}
