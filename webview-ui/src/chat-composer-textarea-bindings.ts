/**
 * Textarea input / keydown wiring: skills, @ hint, history, send (W-WV W.1).
 */

import type { SkillSuggestion } from "./chat-skill-autocomplete";

export interface ComposerTextareaBindingsState {
  skillSuggestions: SkillSuggestion[];
  skillHighlight: number;
  inputHistory: string[];
  historyIndex: number;
  historyDraft: string;
}

export interface ComposerTextareaBindingsDeps {
  state: ComposerTextareaBindingsState;
  getTextarea: () => HTMLTextAreaElement;
  getSkillDropdown: () => HTMLElement;
  handleSkillInput: () => void;
  closeSkillDropdown: () => void;
  setSkillHighlight: (idx: number) => void;
  acceptSkillCompletion: () => void;
  showAtHint: () => void;
  hideAtHint: () => void;
  autoResizeTextarea: () => void;
  updatePrimaryBtn: () => void;
  sendCurrentInput: () => void;
}

export function bindComposerTextarea(deps: ComposerTextareaBindingsDeps): void {
  const {
    state,
    getTextarea,
    getSkillDropdown,
    handleSkillInput,
    closeSkillDropdown,
    setSkillHighlight,
    acceptSkillCompletion,
    showAtHint,
    hideAtHint,
    autoResizeTextarea,
    updatePrimaryBtn,
    sendCurrentInput,
  } = deps;

  let skillDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  const textarea = getTextarea();

  textarea.addEventListener("input", () => {
    autoResizeTextarea();
    updatePrimaryBtn();
    const value = textarea.value;
    if (!value.match(/^\/([A-Za-z][\w-]*)?$/)) {
      closeSkillDropdown();
    } else {
      clearTimeout(skillDebounceTimer ?? undefined);
      skillDebounceTimer = setTimeout(() => handleSkillInput(), 150);
    }
    const atMatch = value.match(/(^|\s)@$/);
    if (atMatch) showAtHint();
    else hideAtHint();
  });

  textarea.addEventListener("keydown", (ev) => {
    const skillDropdown = getSkillDropdown();
    if (state.skillSuggestions.length > 0 && !skillDropdown.hidden) {
      if (ev.key === "ArrowDown") {
        ev.preventDefault();
        setSkillHighlight(state.skillHighlight + 1);
        return;
      }
      if (ev.key === "ArrowUp") {
        ev.preventDefault();
        setSkillHighlight(state.skillHighlight - 1);
        return;
      }
      if (
        ev.key === "Tab" ||
        (ev.key === "Enter" && !ev.metaKey && !ev.ctrlKey)
      ) {
        ev.preventDefault();
        acceptSkillCompletion();
        return;
      }
      if (ev.key === "Escape") {
        ev.preventDefault();
        closeSkillDropdown();
        return;
      }
    }
    if (ev.key === "ArrowUp" || ev.key === "ArrowDown") {
      const cursorPos = textarea.selectionStart;
      const textBefore = textarea.value.slice(0, cursorPos);
      const isOnFirstLine =
        !textBefore.includes("\n") || textarea.selectionStart === 0;
      const isOnLastLine = !textarea.value.slice(cursorPos).includes("\n");

      if (
        ev.key === "ArrowUp" &&
        isOnFirstLine &&
        state.inputHistory.length > 0
      ) {
        ev.preventDefault();
        if (state.historyIndex === -1) {
          state.historyDraft = textarea.value;
          state.historyIndex = state.inputHistory.length - 1;
        } else if (state.historyIndex > 0) {
          state.historyIndex--;
        }
        textarea.value = state.inputHistory[state.historyIndex];
        textarea.classList.add("history-mode");
        autoResizeTextarea();
        updatePrimaryBtn();
        textarea.selectionStart = textarea.selectionEnd = textarea.value.length;
        return;
      }

      if (ev.key === "ArrowDown" && isOnLastLine && state.historyIndex !== -1) {
        ev.preventDefault();
        if (state.historyIndex < state.inputHistory.length - 1) {
          state.historyIndex++;
          textarea.value = state.inputHistory[state.historyIndex];
        } else {
          state.historyIndex = -1;
          textarea.value = state.historyDraft;
          state.historyDraft = "";
          textarea.classList.remove("history-mode");
        }
        autoResizeTextarea();
        updatePrimaryBtn();
        textarea.selectionStart = textarea.selectionEnd = textarea.value.length;
        return;
      }
    }

    if (ev.key === "Enter" && !ev.shiftKey && !ev.metaKey && !ev.ctrlKey) {
      ev.preventDefault();
      hideAtHint();
      sendCurrentInput();
    }
  });
}
