/**
 * Terminal-cell measurement and ANSI-safe truncation for TUI chrome.
 * This is intentionally dependency-free so layout rules stay hermetic.
 */
const ANSI_TOKEN =
  /\u001b(?:\[[0-?]*[ -/]*[@-~]|\][^\u0007]*(?:\u0007|\u001b\\))/y;
const MARK = /\p{Mark}/u;
const EMOJI = /\p{Extended_Pictographic}/u;

export function stripAnsi(text: string): string {
  return text.replace(
    /\u001b(?:\[[0-?]*[ -/]*[@-~]|\][^\u0007]*(?:\u0007|\u001b\\))/g,
    "",
  );
}

function isWideCodePoint(cp: number): boolean {
  return (
    cp >= 0x1100 &&
    (cp <= 0x115f ||
      cp === 0x2329 ||
      cp === 0x232a ||
      (cp >= 0x2e80 && cp <= 0xa4cf && cp !== 0x303f) ||
      (cp >= 0xac00 && cp <= 0xd7a3) ||
      (cp >= 0xf900 && cp <= 0xfaff) ||
      (cp >= 0xfe10 && cp <= 0xfe19) ||
      (cp >= 0xfe30 && cp <= 0xfe6f) ||
      (cp >= 0xff00 && cp <= 0xff60) ||
      (cp >= 0xffe0 && cp <= 0xffe6) ||
      (cp >= 0x20000 && cp <= 0x3fffd))
  );
}

function graphemes(text: string): string[] {
  const Segmenter = (
    Intl as unknown as {
      Segmenter?: new (
        locale?: string,
        options?: { granularity: "grapheme" },
      ) => {
        segment: (value: string) => Iterable<{ segment: string }>;
      };
    }
  ).Segmenter;
  if (Segmenter) {
    return Array.from(
      new Segmenter(undefined, { granularity: "grapheme" }).segment(text),
      (x) => x.segment,
    );
  }
  // Conservative fallback: never split a surrogate pair or combining mark.
  const out: string[] = [];
  for (const cp of Array.from(text)) {
    const previous = out[out.length - 1] ?? "";
    const isRegional = /[\u{1f1e6}-\u{1f1ff}]/u.test(cp);
    const previousIsSingleRegional = /^[\u{1f1e6}-\u{1f1ff}]$/u.test(previous);
    if (
      out.length &&
      (MARK.test(cp) ||
        cp === "\u200d" ||
        cp === "\ufe0f" ||
        previous.endsWith("\u200d") ||
        (isRegional && previousIsSingleRegional))
    ) {
      out[out.length - 1] += cp;
    } else {
      out.push(cp);
    }
  }
  return out;
}

export function graphemeCellWidth(cluster: string): number {
  if (!cluster) return 0;
  if (/^[\u0000-\u001f\u007f-\u009f]+$/u.test(cluster)) return 0;
  if (
    cluster.includes("\u200d") ||
    EMOJI.test(cluster) ||
    /[\u{1f1e6}-\u{1f1ff}]/u.test(cluster)
  )
    return 2;
  let width = 0;
  for (const char of Array.from(cluster)) {
    const cp = char.codePointAt(0)!;
    if (
      MARK.test(char) ||
      cp === 0x200b ||
      cp === 0x200c ||
      cp === 0x200d ||
      cp === 0xfe0e ||
      cp === 0xfe0f
    )
      continue;
    width = Math.max(width, isWideCodePoint(cp) ? 2 : 1);
  }
  return width;
}

export function stringCellWidth(text: string): number {
  return graphemes(stripAnsi(text)).reduce(
    (sum, part) => sum + graphemeCellWidth(part),
    0,
  );
}

/** Truncate by terminal cells, preserving ANSI styling and grapheme clusters. */
export function truncateCells(
  text: string,
  maxCells: number,
  ellipsis = "…",
): string {
  const limit = Math.max(0, Math.floor(maxCells));
  if (limit === 0) return "";
  if (stringCellWidth(text) <= limit) return text;
  const ellipsisWidth = stringCellWidth(ellipsis);
  if (ellipsisWidth > limit) return "";
  const target = limit - ellipsisWidth;
  let out = "";
  let cells = 0;
  let activeSgr = false;
  let i = 0;
  while (i < text.length) {
    ANSI_TOKEN.lastIndex = i;
    const match = ANSI_TOKEN.exec(text);
    if (match) {
      const token = match[0];
      out += token;
      if (/^\u001b\[[0-9;]*m$/.test(token)) {
        if (
          token === "\u001b[m" ||
          token === "\u001b[0m" ||
          /(?:^|;)0(?:;|$)/.test(token.slice(2, -1))
        )
          activeSgr = false;
        else activeSgr = true;
      }
      i = ANSI_TOKEN.lastIndex;
      continue;
    }
    const nextEscape = text.indexOf("\u001b", i);
    if (nextEscape === i) {
      i += 1;
      continue;
    } // ignore malformed bare ESC control
    const end = nextEscape < 0 ? text.length : nextEscape;
    const clusterList = graphemes(text.slice(i, end));
    for (const cluster of clusterList) {
      const width = graphemeCellWidth(cluster);
      if (cells + width > target) {
        out += ellipsis;
        if (activeSgr) out += "\u001b[0m";
        return out;
      }
      out += cluster;
      cells += width;
    }
    i = end;
  }
  out += ellipsis;
  if (activeSgr) out += "\u001b[0m";
  return out;
}

/** Alias used by typed activity cards and context rail helpers. */
export const displayWidth = stringCellWidth;

/** Alias used by typed activity cards and context rail helpers. */
export function truncateToDisplayWidth(
  text: string,
  maxCells: number,
  ellipsis = "…",
): string {
  return truncateCells(text, maxCells, ellipsis);
}
