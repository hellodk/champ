/**
 * MR-3: when `champ.experimental.rustAgent` owns the RPC child, MCP stdio/HTTP
 * processes are started only in Rust — the extension queries `list_mcp` for UI.
 */
import type { McpServerStatus } from "../ui/messages";

export function mapRpcMcpStatuses(servers: unknown): McpServerStatus[] {
  if (!Array.isArray(servers)) return [];
  const result: McpServerStatus[] = [];
  for (const row of servers) {
    if (typeof row !== "object" || row === null) continue;
    const r = row as Record<string, unknown>;
    if (typeof r.name !== "string") continue;
    const toolCount =
      typeof r.tool_count === "number"
        ? r.tool_count
        : typeof r.toolCount === "number"
          ? r.toolCount
          : 0;
    const resourceCount =
      typeof r.resource_count === "number"
        ? r.resource_count
        : typeof r.resourceCount === "number"
          ? r.resourceCount
          : 0;
    const promptCount =
      typeof r.prompt_count === "number"
        ? r.prompt_count
        : typeof r.promptCount === "number"
          ? r.promptCount
          : 0;
    const error =
      typeof r.error === "string" && r.error.length > 0 ? r.error : undefined;
    result.push({
      name: r.name,
      connected: Boolean(r.connected),
      toolCount,
      resourceCount,
      promptCount,
      ...(error === undefined ? {} : { error }),
    });
  }
  return result;
}
