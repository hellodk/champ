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

/** Count word-boundary mentions; subtract one on the defining file for the definition line. */
export function scoreSymbolReferences(
  name: string,
  definingPath: string,
  files: RepoMapFile[],
): number {
  const pattern = new RegExp(`\\b${escapeRegExp(name)}\\b`, "g");
  let score = 0;
  for (const file of files) {
    const matches = file.content.match(pattern);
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
