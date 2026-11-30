/**
 * RepoMapBuilder: compact workspace outline ranked by symbol reference frequency.
 */
import { estimateTokens, type ChunkingService } from "./chunking-service";
import { collectRankedSymbols, type RepoMapSymbol } from "./repo-map-rank";

export interface RepoMapFile {
  path: string;
  content: string;
}

export interface BuildRepoMapOptions {
  /** Legacy character budget (used when maxTokens is unset). */
  maxChars?: number;
  /** Token budget for ranked symbol output (default 2048). */
  maxTokens?: number;
}

const DEFAULT_MAX_CHARS = 8192;
const DEFAULT_MAX_TOKENS = 2048;
const HEADER =
  "# Workspace outline\n\nThe following is a compact outline of the user's workspace. Use this to ground your answers — do not invent symbols that are not listed here. If you need details about a specific symbol's body, call read_file on the file that contains it.\n\n";

export class RepoMapBuilder {
  constructor(private readonly chunker: ChunkingService) {}

  async buildFromFiles(
    files: RepoMapFile[],
    options: BuildRepoMapOptions = {},
  ): Promise<string> {
    if (files.length === 0) return "";

    const maxTokens =
      options.maxTokens ??
      (options.maxChars !== undefined
        ? Number.POSITIVE_INFINITY
        : DEFAULT_MAX_TOKENS);
    const maxChars = options.maxChars ?? DEFAULT_MAX_CHARS;

    const ranked = await collectRankedSymbols(files, (path, content) =>
      this.chunker.chunkFile(path, content),
    );

    let body = "";
    let usedTokens = estimateTokens(HEADER);
    let truncated = false;
    const includedByPath = new Map<string, RepoMapSymbol[]>();

    for (const sym of ranked) {
      const line = `  ${sym.kind} ${sym.name}\n`;
      const sectionHeader = includedByPath.has(sym.path)
        ? ""
        : `${sym.path}:\n`;
      const addition = sectionHeader + line;
      const tokens = estimateTokens(addition);

      const overToken = usedTokens + tokens > maxTokens;
      const overChar =
        Number.isFinite(maxChars) &&
        HEADER.length + body.length + addition.length + 64 > maxChars;
      if (overToken || overChar) {
        truncated = true;
        break;
      }

      if (sectionHeader) includedByPath.set(sym.path, []);
      includedByPath.get(sym.path)!.push(sym);
      body += addition;
      usedTokens += tokens;
    }

    if (!body) return "";

    let result = HEADER + body;
    if (truncated) {
      result +=
        "\n[truncated — workspace is larger than the repo map budget]\n";
    }
    return result;
  }
}
