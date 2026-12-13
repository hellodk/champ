/** Plain-text LSP result formatting for tool output (no vscode imports). */

export interface LspLocationHit {
  path: string;
  line: number;
  character: number;
  detail?: string;
}

export interface LspDiagnosticHit {
  path: string;
  line: number;
  character: number;
  severity: string;
  message: string;
  source?: string;
}

export interface LspSymbolHit {
  name: string;
  kind: string;
  path: string;
  line: number;
  detail?: string;
}

export function formatLocationHits(
  label: string,
  hits: LspLocationHit[],
): string {
  if (hits.length === 0) return `${label}: (no results)`;
  const lines = hits.map(
    (h) =>
      `- ${h.path}:${h.line}:${h.character}${h.detail ? ` — ${h.detail}` : ""}`,
  );
  return `${label} (${hits.length}):\n${lines.join("\n")}`;
}

export function formatDiagnostics(hits: LspDiagnosticHit[]): string {
  if (hits.length === 0) return "No diagnostics.";
  const lines = hits.map((d) => {
    const src = d.source ? ` [${d.source}]` : "";
    return `- ${d.severity} ${d.path}:${d.line}:${d.character}${src}: ${d.message}`;
  });
  return `Diagnostics (${hits.length}):\n${lines.join("\n")}`;
}

export function formatSymbols(hits: LspSymbolHit[]): string {
  if (hits.length === 0) return "No symbols.";
  const lines = hits.map(
    (s) =>
      `- ${s.kind} ${s.name} @ ${s.path}:${s.line}${s.detail ? ` — ${s.detail}` : ""}`,
  );
  return `Symbols (${hits.length}):\n${lines.join("\n")}`;
}
