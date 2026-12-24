/**
 * MR-3: when `champ.experimental.rustAgent` owns the RPC child, LSP processes
 * are started only in Rust — the extension queries `list_lsp` for status.
 */
import type { LspServerStatus } from "../ui/messages";

export function mapRpcLspStatuses(servers: unknown): LspServerStatus[] {
  if (!Array.isArray(servers)) return [];
  const result: LspServerStatus[] = [];
  for (const row of servers) {
    if (typeof row !== "object" || row === null) continue;
    const r = row as Record<string, unknown>;
    if (typeof r.id !== "string") continue;
    const command = typeof r.command === "string" ? r.command : "";
    const diagnosticsFiles =
      typeof r.diagnostics_files === "number"
        ? r.diagnostics_files
        : typeof r.diagnosticsFiles === "number"
          ? r.diagnosticsFiles
          : 0;
    const root =
      typeof r.root === "string" && r.root.length > 0 ? r.root : undefined;
    const error =
      typeof r.error === "string" && r.error.length > 0 ? r.error : undefined;
    result.push({
      id: r.id,
      command,
      running: Boolean(r.running),
      diagnosticsFiles,
      ...(root === undefined ? {} : { root }),
      ...(error === undefined ? {} : { error }),
    });
  }
  return result;
}
