/**
 * Headless LSP tool executors (A2) — JSON-RPC pool over stdio.
 */
import * as fs from "fs";
import * as path from "path";
import type { Tool, ToolExecutionContext, ToolResult } from "../tools/types";
import { resolveInWorkspace } from "../utils/workspace-path";
import {
  formatDiagnostics,
  formatLocationHits,
  formatSymbols,
  type LspDiagnosticHit,
  type LspLocationHit,
  type LspSymbolHit,
} from "./format";
import { getLspSessionPool } from "./lsp-pool";
import { toolFromLspContract } from "./register-from-contract";
import { LSP_TOOL_CONTRACTS } from "./tool-contracts";

const SYMBOL_KINDS: Record<number, string> = {
  1: "File",
  2: "Module",
  3: "Namespace",
  4: "Package",
  5: "Class",
  6: "Method",
  7: "Property",
  8: "Field",
  9: "Constructor",
  10: "Enum",
  11: "Interface",
  12: "Function",
  13: "Variable",
  14: "Constant",
  15: "String",
  16: "Number",
  17: "Boolean",
  18: "Array",
  19: "Object",
  20: "Key",
  21: "Null",
  22: "EnumMember",
  23: "Struct",
  24: "Event",
  25: "Operator",
  26: "TypeParameter",
};

function parseSeverityFilter(raw: unknown): Set<string> | null {
  if (raw === undefined || raw === null || raw === "") return null;
  return new Set([String(raw).trim().toLowerCase()]);
}

function absPathForRel(
  workspaceRoot: string,
  relPath: string,
): string | { error: string } {
  const abs = resolveInWorkspace(workspaceRoot, relPath);
  if (!abs) {
    return { error: `Path is outside the workspace: ${relPath}` };
  }
  if (!fs.existsSync(abs)) {
    return { error: `File not found: ${relPath}` };
  }
  return abs;
}

function safeDecodeUriComponent(raw: string): string {
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw.replace(/(?:%[0-9A-Fa-f]{2})+/g, (seq) => {
      try {
        return decodeURIComponent(seq);
      } catch {
        return seq;
      }
    });
  }
}

function uriToFilePath(uri: string): string {
  if (!uri.startsWith("file://")) return uri;
  let raw = uri.slice("file://".length);
  if (raw.startsWith("localhost/")) {
    raw = raw.slice("localhost".length);
  }
  const decoded = safeDecodeUriComponent(raw);
  return decoded.replace(/^\/([A-Za-z]:)/, "$1");
}

function uriToWorkspaceRelative(
  workspaceRoot: string,
  uriOrPath: string,
): string {
  const filePath = uriToFilePath(uriOrPath);
  if (!path.isAbsolute(filePath) && !/^[A-Za-z]:[/\\]/.test(filePath)) {
    return filePath.replace(/\\/g, "/");
  }
  const rel = path.relative(workspaceRoot, filePath).replace(/\\/g, "/");
  return rel || ".";
}

export function flattenLocations(
  workspaceRoot: string,
  raw: unknown,
): LspLocationHit[] {
  if (!raw) return [];
  const items = Array.isArray(raw) ? raw : [raw];
  const hits: LspLocationHit[] = [];
  for (const item of items) {
    if (!item || typeof item !== "object") continue;
    const rec = item as {
      uri?: string;
      range?: { start?: { line?: number; character?: number } };
      targetUri?: string;
      targetRange?: { start?: { line?: number; character?: number } };
    };
    const uri = rec.uri ?? rec.targetUri;
    const range = rec.range ?? rec.targetRange;
    if (!uri || !range?.start) continue;
    const rel = uriToWorkspaceRelative(workspaceRoot, uri);
    hits.push({
      path: rel,
      line: (range.start.line ?? 0) + 1,
      character: range.start.character ?? 0,
    });
  }
  return hits;
}

export function flattenDocumentSymbols(
  workspaceRoot: string,
  relPath: string,
  raw: unknown,
): LspSymbolHit[] {
  if (!Array.isArray(raw)) return [];
  const out: LspSymbolHit[] = [];
  const walk = (nodes: unknown[]) => {
    for (const node of nodes) {
      if (!node || typeof node !== "object") continue;
      const sym = node as {
        name?: string;
        kind?: number;
        detail?: string;
        range?: { start?: { line?: number } };
        children?: unknown[];
        location?: {
          uri?: string;
          range?: { start?: { line?: number } };
        };
      };
      const name = sym.name ?? "";
      const kind =
        typeof sym.kind === "number"
          ? (SYMBOL_KINDS[sym.kind] ?? String(sym.kind))
          : "Unknown";
      let filePath = relPath.replace(/\\/g, "/");
      let line = (sym.range?.start?.line ?? 0) + 1;
      if (sym.location?.uri) {
        filePath = uriToWorkspaceRelative(workspaceRoot, sym.location.uri);
        line = (sym.location.range?.start?.line ?? 0) + 1;
      }
      out.push({
        name,
        kind,
        path: filePath,
        line,
        detail: sym.detail,
      });
      if (Array.isArray(sym.children) && sym.children.length) {
        walk(sym.children);
      }
    }
  };
  walk(raw);
  return out;
}

export function flattenWorkspaceSymbols(
  workspaceRoot: string,
  raw: unknown,
  limit: number,
): LspSymbolHit[] {
  if (!Array.isArray(raw)) return [];
  return raw.slice(0, limit).map((item) => {
    const sym = item as {
      name?: string;
      kind?: number;
      containerName?: string;
      location?: {
        uri?: string;
        range?: { start?: { line?: number } };
      };
    };
    const uri = sym.location?.uri ?? "";
    const rel = uri ? uriToWorkspaceRelative(workspaceRoot, uri) : "";
    return {
      name: sym.name ?? "",
      kind:
        typeof sym.kind === "number"
          ? (SYMBOL_KINDS[sym.kind] ?? String(sym.kind))
          : "Unknown",
      path: rel,
      line: (sym.location?.range?.start?.line ?? 0) + 1,
      detail: sym.containerName,
    };
  });
}

function serverStartHint(definitionId: string, err: unknown): string {
  const msg = err instanceof Error ? err.message : String(err);
  if (/ENOENT|not found|failed to start/i.test(msg)) {
    return (
      `Could not start language server "${definitionId}" (${msg}). ` +
      "Install the server binary or override `.champ/lsp.yaml`."
    );
  }
  return msg;
}

async function runDiagnostics(
  args: Record<string, unknown>,
  context: ToolExecutionContext,
): Promise<ToolResult> {
  const filter = parseSeverityFilter(args.severity);
  const relPath = typeof args.path === "string" ? args.path.trim() : "";
  try {
    const pool = getLspSessionPool();
    let records;
    if (relPath) {
      const resolved = absPathForRel(context.workspaceRoot, relPath);
      if (typeof resolved === "object") {
        return { success: false, output: resolved.error };
      }
      const { session } = await pool.getSessionForPath(
        context.workspaceRoot,
        relPath,
      );
      await session.ensureDocumentOpen(resolved, relPath);
      await new Promise((r) => setTimeout(r, 300));
      records = session.getDiagnosticsForPath(relPath);
    } else {
      const session = await pool.getDefaultSession(context.workspaceRoot);
      if (!session) {
        return {
          success: false,
          output: "No language servers configured in .champ/lsp.yaml",
        };
      }
      records = session.getDiagnosticsForPath();
    }
    const hits: LspDiagnosticHit[] = [];
    for (const d of records) {
      if (filter && !filter.has(d.severity)) continue;
      hits.push(d);
    }
    return { success: true, output: formatDiagnostics(hits) };
  } catch (err) {
    return { success: false, output: serverStartHint("lsp", err) };
  }
}

async function runDefinition(
  args: Record<string, unknown>,
  context: ToolExecutionContext,
): Promise<ToolResult> {
  const relPath = String(args.path ?? "").trim();
  const line = Number(args.line);
  const character = Number(args.character);
  if (!relPath || !Number.isFinite(line) || !Number.isFinite(character)) {
    return {
      success: false,
      output: "path, line, and character are required",
    };
  }
  const resolved = absPathForRel(context.workspaceRoot, relPath);
  if (typeof resolved === "object") {
    return { success: false, output: resolved.error };
  }
  try {
    const { session } = await getLspSessionPool().getSessionForPath(
      context.workspaceRoot,
      relPath,
    );
    const raw = await session.gotoDefinition(
      resolved,
      relPath,
      line,
      character,
    );
    const hits = flattenLocations(context.workspaceRoot, raw);
    return {
      success: true,
      output: formatLocationHits("Definitions", hits),
    };
  } catch (err) {
    return { success: false, output: serverStartHint("definition", err) };
  }
}

async function runReferences(
  args: Record<string, unknown>,
  context: ToolExecutionContext,
): Promise<ToolResult> {
  const relPath = String(args.path ?? "").trim();
  const line = Number(args.line);
  const character = Number(args.character);
  if (!relPath || !Number.isFinite(line) || !Number.isFinite(character)) {
    return {
      success: false,
      output: "path, line, and character are required",
    };
  }
  const resolved = absPathForRel(context.workspaceRoot, relPath);
  if (typeof resolved === "object") {
    return { success: false, output: resolved.error };
  }
  const includeDeclaration =
    args.includeDeclaration === undefined || args.includeDeclaration !== false;
  try {
    const { session } = await getLspSessionPool().getSessionForPath(
      context.workspaceRoot,
      relPath,
    );
    const raw = await session.references(
      resolved,
      relPath,
      line,
      character,
      includeDeclaration,
    );
    const hits = flattenLocations(context.workspaceRoot, raw);
    return {
      success: true,
      output: formatLocationHits("References", hits),
    };
  } catch (err) {
    return { success: false, output: serverStartHint("references", err) };
  }
}

async function runDocumentSymbols(
  args: Record<string, unknown>,
  context: ToolExecutionContext,
): Promise<ToolResult> {
  const relPath = String(args.path ?? "").trim();
  if (!relPath) {
    return { success: false, output: "path is required" };
  }
  const resolved = absPathForRel(context.workspaceRoot, relPath);
  if (typeof resolved === "object") {
    return { success: false, output: resolved.error };
  }
  try {
    const { session } = await getLspSessionPool().getSessionForPath(
      context.workspaceRoot,
      relPath,
    );
    const raw = await session.documentSymbols(resolved, relPath);
    const symbols = flattenDocumentSymbols(context.workspaceRoot, relPath, raw);
    return { success: true, output: formatSymbols(symbols) };
  } catch (err) {
    return { success: false, output: serverStartHint("documentSymbol", err) };
  }
}

async function runWaitForDiagnostics(
  args: Record<string, unknown>,
  context: ToolExecutionContext,
): Promise<ToolResult> {
  const relPath = String(args.path ?? "").trim();
  if (!relPath) {
    return { success: false, output: "path is required" };
  }
  const timeoutMs =
    typeof args.timeoutMs === "number" && args.timeoutMs > 0
      ? args.timeoutMs
      : 5_000;
  const stableMs =
    typeof args.stableMs === "number" && args.stableMs > 0
      ? args.stableMs
      : 400;
  const resolved = absPathForRel(context.workspaceRoot, relPath);
  if (typeof resolved === "object") {
    return { success: false, output: resolved.error };
  }
  try {
    const { session } = await getLspSessionPool().getSessionForPath(
      context.workspaceRoot,
      relPath,
    );
    await session.ensureDocumentOpen(resolved, relPath);
    const deadline = Date.now() + timeoutMs;
    let lastKey = "";
    let stableSince = Date.now();
    while (Date.now() < deadline) {
      const records = session.getDiagnosticsForPath(relPath);
      const key = records
        .map((d) => `${d.severity}:${d.line}:${d.character}:${d.message}`)
        .join("|");
      if (key !== lastKey) {
        lastKey = key;
        stableSince = Date.now();
      } else if (Date.now() - stableSince >= stableMs) {
        break;
      }
      await new Promise((r) => setTimeout(r, 150));
    }
    return runDiagnostics({ path: relPath }, context);
  } catch (err) {
    return { success: false, output: serverStartHint("diagnostics", err) };
  }
}

async function runWorkspaceSymbols(
  args: Record<string, unknown>,
  context: ToolExecutionContext,
): Promise<ToolResult> {
  const query = String(args.query ?? "").trim();
  if (!query) {
    return { success: false, output: "query is required" };
  }
  const limit =
    typeof args.limit === "number" && args.limit > 0
      ? Math.min(args.limit, 200)
      : 50;
  try {
    const session = await getLspSessionPool().getDefaultSession(
      context.workspaceRoot,
    );
    if (!session) {
      return {
        success: false,
        output: "No language servers configured in .champ/lsp.yaml",
      };
    }
    const raw = await session.workspaceSymbols(query);
    const symbols = flattenWorkspaceSymbols(context.workspaceRoot, raw, limit);
    return { success: true, output: formatSymbols(symbols) };
  } catch (err) {
    return { success: false, output: serverStartHint("workspaceSymbol", err) };
  }
}

const EXECUTORS: Record<string, Tool["execute"]> = {
  lsp_diagnostics: runDiagnostics,
  wait_for_diagnostics: runWaitForDiagnostics,
  lsp_definition: runDefinition,
  lsp_references: runReferences,
  lsp_document_symbols: runDocumentSymbols,
  lsp_workspace_symbols: runWorkspaceSymbols,
};

/** Headless CLI/TUI LSP tools backed by the stdio pool. */
export function createHeadlessLspTools(): Tool[] {
  return LSP_TOOL_CONTRACTS.map((contract) => {
    const execute = EXECUTORS[contract.name];
    if (!execute) {
      throw new Error(`Missing LSP executor for ${contract.name}`);
    }
    return toolFromLspContract(contract, execute);
  });
}
