/**
 * Minimal markdown-to-HTML for assistant messages + lazy highlight.js.
 * Extracted from main.js (W-WV W.1).
 */

declare global {
  interface Window {
    hljs?: {
      getLanguage: (lang: string) => unknown;
      highlight: (
        code: string,
        opts: { language: string },
      ) => { value: string };
    };
    __CHAMP_HLJS_SRC__?: string;
  }
}

function escHtml(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/** Markdown → HTML (assistant transcript). */
export function renderMarkdown(md: string): string {
  if (!md) return "";

  const codeBlocks: { lang: string; code: string }[] = [];
  let text = md.replace(/```([\w-]*)\n([\s\S]*?)```/g, (_, lang, code) => {
    const idx = codeBlocks.length;
    codeBlocks.push({ lang, code });
    return `\x00CODE${idx}\x00`;
  });

  text = escHtml(text);
  text = text.replace(/`([^`\n]+)`/g, '<code class="inline-code">$1</code>');
  text = text.replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>");
  text = text.replace(/(^|[^*])\*([^*\n]+)\*/g, "$1<em>$2</em>");
  text = text.replace(/\[([^\]]+)\]\(([^)]+)\)/g, '<a href="$2">$1</a>');

  text = text.replace(/^######\s+(.+)$/gm, "<h6>$1</h6>");
  text = text.replace(/^#####\s+(.+)$/gm, "<h5>$1</h5>");
  text = text.replace(/^####\s+(.+)$/gm, "<h4>$1</h4>");
  text = text.replace(/^###\s+(.+)$/gm, "<h3>$1</h3>");
  text = text.replace(/^##\s+(.+)$/gm, "<h2>$1</h2>");
  text = text.replace(/^#\s+(.+)$/gm, "<h1>$1</h1>");

  const lines = text.split("\n");
  const out: string[] = [];
  let listType: "ul" | "ol" | null = null;
  let listBuffer: string[] = [];
  const flushList = () => {
    if (listBuffer.length > 0) {
      const tag = listType === "ul" ? "ul" : "ol";
      out.push(
        `<${tag}>${listBuffer.map((i) => `<li>${i}</li>`).join("")}</${tag}>`,
      );
      listBuffer = [];
      listType = null;
    }
  };
  for (const line of lines) {
    const ulMatch = line.match(/^\s*[-*]\s+(.+)$/);
    const olMatch = line.match(/^\s*\d+\.\s+(.+)$/);
    if (ulMatch) {
      if (listType !== "ul") flushList();
      listType = "ul";
      listBuffer.push(ulMatch[1]);
    } else if (olMatch) {
      if (listType !== "ol") flushList();
      listType = "ol";
      listBuffer.push(olMatch[1]);
    } else {
      flushList();
      out.push(line);
    }
  }
  flushList();
  text = out.join("\n");

  const blocks = text.split(/\n\n+/);
  const htmlBlocks = blocks.map((b) => {
    const trimmed = b.trim();
    if (!trimmed) return "";
    if (/^<(h\d|ul|ol|pre|blockquote|table|div)/.test(trimmed)) return trimmed;
    return `<p>${trimmed.replace(/\n/g, "<br>")}</p>`;
  });
  text = htmlBlocks.join("\n");

  text = text.replace(/\x00CODE(\d+)\x00/g, (_, idx) => {
    const { lang, code } = codeBlocks[parseInt(idx, 10)];
    const langLabel = lang
      ? `<span class="code-lang-label">${escHtml(lang)}</span>`
      : "";
    const dataLang = lang ? ` data-lang="${escHtml(lang)}"` : "";
    const dataRaw = ` data-raw-code="${escHtml(code).replace(/"/g, "&quot;")}"`;
    return (
      `<div class="code-block-wrapper">` +
      `<div class="code-block-header">${langLabel}<button class="code-copy-btn">Copy</button></div>` +
      `<pre class="code-block"><code class="lang-${escHtml(lang || "text")}"${dataLang}${dataRaw}>${escHtml(code)}</code></pre>` +
      `</div>`
    );
  });

  return text;
}

export function applyHighlightToBlock(codeEl: HTMLElement): void {
  const hljs = window.hljs;
  if (!hljs) return;
  if (codeEl.dataset.highlighted === "true") return;
  const lang = codeEl.dataset.lang || "";
  if (!lang || !hljs.getLanguage(lang)) return;
  const raw = codeEl.dataset.rawCode || codeEl.textContent || "";
  const result = hljs.highlight(raw, { language: lang });
  codeEl.innerHTML = result.value;
  codeEl.dataset.highlighted = "true";
}

let hljsReady = typeof window.hljs !== "undefined";
let hljsLoadStarted = false;
const hljsWaiters: Array<() => void> = [];

function ensureHljs(cb: () => void): void {
  if (hljsReady) {
    cb();
    return;
  }
  hljsWaiters.push(cb);
  if (hljsLoadStarted) return;
  hljsLoadStarted = true;
  const src = window.__CHAMP_HLJS_SRC__;
  if (!src) return;
  const s = document.createElement("script");
  s.src = src;
  s.onload = () => {
    hljsReady = true;
    for (const w of hljsWaiters.splice(0)) w();
  };
  document.head.appendChild(s);
}

export function highlightPendingBlocks(scopeEl: ParentNode): void {
  const blocks = scopeEl.querySelectorAll("code[data-lang]");
  if (blocks.length === 0) return;
  ensureHljs(() => {
    blocks.forEach((el) => applyHighlightToBlock(el as HTMLElement));
  });
}
