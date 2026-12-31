/**
 * Rank workspace symbols by cross-file reference frequency for repo-map budgeting.
 */
import type { CodeChunk } from "./chunking-service";
import type { RepoMapFile } from "./repo-map-builder";

export interface RepoMapSymbol {
  path: string;
  name: string;
  kind: "function" | "class";
  score: number;
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function normalizeIdentifier(raw: string): string {
  return raw
    .trim()
    .replace(/^(?:export\s+|default\s+|async\s+|function\s+|class\s+)/, "")
    .replace(/\s*\(.*$/, "")
    .trim();
}

function isTestOrDocFile(filePath: string): boolean {
  const norm = filePath.replace(/\\/g, "/").toLowerCase();
  if (/\.(md|mdx|txt|rst|adoc)$/.test(norm)) return true;
  if (/(^|\/)(docs|doc|__tests__|tests|test|spec|fixtures)\//.test(norm)) {
    return true;
  }
  return /\.(test|spec)\.[^/]+$/.test(norm);
}

/** Strip line and block comments so commented mentions do not inflate rankings. */
function stripComments(filePath: string, content: string): string {
  const lower = filePath.toLowerCase();
  let stripped = content
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/(^|[^:])\/\/[^\n]*/g, "$1 ");
  if (/\.(py|sh|bash|ya?ml|tf|hcl|rb)$/.test(lower)) {
    stripped = stripped.replace(/(^|\s)#[^\n]*/g, "$1 ");
  }
  return stripped;
}

/** Count word-boundary mentions in non-test, non-doc code with comments stripped; subtract one on the defining file for the definition line. */
export function scoreSymbolReferences(
  name: string,
  definingPath: string,
  files: RepoMapFile[],
): number {
  const normalized = normalizeIdentifier(name);
  if (!normalized) return 0;
  const pattern = new RegExp(`\\b${escapeRegExp(normalized)}\\b`, "g");
  let score = 0;
  for (const file of files) {
    if (file.path !== definingPath && isTestOrDocFile(file.path)) {
      continue;
    }
    const code = stripComments(file.path, file.content);
    const matches = code.match(pattern);
    if (!matches) continue;
    const count = matches.length;
    if (file.path === definingPath) {
      score += Math.max(0, count - 1);
    } else {
      score += count;
    }
  }
  return score;
}

export function collectRankedSymbols(
  files: RepoMapFile[],
  chunksForFile: (path: string, content: string) => Promise<CodeChunk[]>,
): Promise<RepoMapSymbol[]> {
  return (async () => {
    const symbols: RepoMapSymbol[] = [];
    for (const file of files) {
      const chunks = await chunksForFile(file.path, file.content);
      for (const chunk of chunks) {
        if (
          !chunk.symbolName ||
          (chunk.chunkType !== "function" && chunk.chunkType !== "class")
        ) {
          continue;
        }
        const score = scoreSymbolReferences(chunk.symbolName, file.path, files);
        symbols.push({
          path: file.path,
          name: chunk.symbolName,
          kind: chunk.chunkType === "class" ? "class" : "function",
          score,
        });
      }
    }
    return symbols.sort((a, b) => {
      if (b.score !== a.score) return b.score - a.score;
      const pathCmp = a.path.localeCompare(b.path);
      if (pathCmp !== 0) return pathCmp;
      return a.name.localeCompare(b.name);
    });
  })();
}
