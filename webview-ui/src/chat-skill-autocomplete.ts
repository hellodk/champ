/**
 * Slash-command (/skill) autocomplete for the chat composer (W-WV W.1).
 */

export interface SkillSuggestion {
  name: string;
  description: string;
}

export interface SkillAutocompleteState {
  skillSuggestions: SkillSuggestion[];
  skillHighlight: number;
  lastSkillPrefix: string | null;
}

export interface SkillAutocompleteDeps {
  state: SkillAutocompleteState;
  getTextarea: () => HTMLTextAreaElement;
  skillDropdown: HTMLElement;
  mountSkillDropdown: (
    container: HTMLElement,
    props: {
      suggestions: SkillSuggestion[];
      highlightedIndex: number;
      onHover?: (idx: number) => void;
      onSelect?: (idx: number) => void;
    },
  ) => void;
  postMessage: (msg: unknown) => void;
}

export function createSkillAutocomplete(deps: SkillAutocompleteDeps): {
  handleSkillInput: () => void;
  renderSkillDropdown: (suggestions: SkillSuggestion[], prefix: string) => void;
  setSkillHighlight: (idx: number) => void;
  acceptSkillCompletion: () => void;
  closeSkillDropdown: () => void;
} {
  const { state, getTextarea, skillDropdown, mountSkillDropdown, postMessage } =
    deps;

  function refreshHighlight(): void {
    window.dispatchEvent(
      new CustomEvent("champ:skillHighlight", {
        detail: { index: state.skillHighlight },
      }),
    );
  }

  function closeSkillDropdown(): void {
    if (
      skillDropdown.hasAttribute("hidden") &&
      state.skillSuggestions.length === 0
    ) {
      return;
    }
    state.skillSuggestions = [];
    state.skillHighlight = -1;
    state.lastSkillPrefix = null;
    mountSkillDropdown(skillDropdown, {
      suggestions: [],
      highlightedIndex: -1,
    });
    skillDropdown.setAttribute("hidden", "true");
  }

  function setSkillHighlight(idx: number): void {
    if (state.skillSuggestions.length === 0) return;
    const n = state.skillSuggestions.length;
    state.skillHighlight = ((idx % n) + n) % n;
    refreshHighlight();
  }

  function acceptSkillCompletion(): void {
    const pick = state.skillSuggestions[state.skillHighlight];
    if (!pick) return;
    const textarea = getTextarea();
    textarea.value = `/${pick.name} `;
    textarea.focus();
    textarea.selectionStart = textarea.selectionEnd = textarea.value.length;
    closeSkillDropdown();
  }

  function handleSkillInput(): void {
    const value = getTextarea().value;
    const match = value.match(/^\/([A-Za-z][\w-]*)?$/);
    if (!match) {
      closeSkillDropdown();
      return;
    }
    const prefix = match[1] || "";
    state.lastSkillPrefix = prefix;
    postMessage({ type: "skillAutocompleteRequest", prefix });
  }

  function renderSkillDropdown(
    suggestions: SkillSuggestion[],
    prefix: string,
  ): void {
    if (state.lastSkillPrefix !== prefix) return;
    state.skillSuggestions = suggestions;
    if (suggestions.length === 0) {
      closeSkillDropdown();
      return;
    }
    state.skillHighlight = 0;
    mountSkillDropdown(skillDropdown, {
      suggestions,
      highlightedIndex: state.skillHighlight,
      onHover: (idx) => setSkillHighlight(idx),
      onSelect: (idx) => {
        setSkillHighlight(idx);
        acceptSkillCompletion();
      },
    });
    skillDropdown.removeAttribute("hidden");
  }

  return {
    handleSkillInput,
    renderSkillDropdown,
    setSkillHighlight,
    acceptSkillCompletion,
    closeSkillDropdown,
  };
}
