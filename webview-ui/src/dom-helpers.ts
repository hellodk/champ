/**
 * Imperative DOM builders for main.js shell bootstrap (W-WV W.1).
 * Kept framework-free so main.js stays a thin entry without a second bundle.
 */

export function el(
  tag: string,
  attrs?: Record<string, string | undefined>,
  children?: Array<string | Node>,
): HTMLElement {
  const node = document.createElement(tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (k === "class") node.className = String(v);
      else if (k === "disabled" && v === "true")
        node.setAttribute("disabled", "disabled");
      else if (v !== undefined) node.setAttribute(k, String(v));
    }
  }
  if (children) {
    for (const child of children) {
      if (typeof child === "string")
        node.appendChild(document.createTextNode(child));
      else node.appendChild(child);
    }
  }
  return node;
}

export function codicon(name: string): HTMLElement {
  return el("i", { class: `codicon codicon-${name}` });
}

export function option(value: string, label: string): HTMLOptionElement {
  const o = document.createElement("option");
  o.value = value;
  o.textContent = label;
  return o;
}

export function iconButton(
  glyph: string,
  ariaLabel: string,
  onClick: (ev: MouseEvent) => void,
): HTMLButtonElement {
  const btn = el("button", {
    class: "icon-btn",
    title: ariaLabel,
    "aria-label": ariaLabel,
  });
  if (glyph?.startsWith("codicon-")) {
    btn.append(codicon(glyph.replace("codicon-", "")));
  } else if (glyph) {
    btn.append(document.createTextNode(glyph));
  }
  btn.addEventListener("click", onClick);
  return btn;
}
