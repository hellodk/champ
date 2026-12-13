import { useEffect, useState } from "preact/hooks";

export interface SkillSuggestion {
  name: string;
  description: string;
  example?: string;
}

export interface SkillDropdownProps {
  suggestions: readonly SkillSuggestion[];
  highlightedIndex: number;
  onHover?: (index: number) => void;
  onSelect?: (index: number) => void;
}

export function SkillDropdown({
  suggestions,
  highlightedIndex,
  onHover,
  onSelect,
}: SkillDropdownProps): JSX.Element {
  const [activeIdx, setActiveIdx] = useState(highlightedIndex);

  useEffect(() => {
    setActiveIdx(highlightedIndex);
  }, [highlightedIndex, suggestions]);

  useEffect(() => {
    const onHighlight = (event: Event): void => {
      const idx = (event as CustomEvent<{ index?: number }>).detail?.index;
      if (typeof idx === "number") setActiveIdx(idx);
    };
    window.addEventListener("champ:skillHighlight", onHighlight);
    return () =>
      window.removeEventListener("champ:skillHighlight", onHighlight);
  }, []);

  return (
    <>
      {suggestions.map((suggestion, idx) => (
        <div
          key={suggestion.name}
          class={`skill-row${idx === activeIdx ? " highlighted" : ""}`}
          onMouseEnter={() => {
            setActiveIdx(idx);
            onHover?.(idx);
          }}
          onMouseDown={(ev) => {
            ev.preventDefault();
            setActiveIdx(idx);
            onSelect?.(idx);
          }}
        >
          <div class="skill-name">{`/${suggestion.name}`}</div>
          <div class="skill-desc">{suggestion.description}</div>
          {suggestion.example ? (
            <div class="skill-example">{suggestion.example}</div>
          ) : null}
        </div>
      ))}
    </>
  );
}
