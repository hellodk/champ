/**
 * LSP tools backed by VS Code language extensions (A1). No extra server spawn.
 */
import * as path from "path";
import * as vscode from "vscode";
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
import { toolFromLspContract } from "./register-from-contract";
import { LSP_TOOL_CONTRACTS } from "./tool-contracts";

function severityLabel(sev: vscode.DiagnosticSeverity): string {
  switch (sev) {
    case vscode.DiagnosticSeverity.Error:
      return "error";
    case vscode.DiagnosticSeverity.Warning:
      return "warning";
    case vscode.DiagnosticSeverity.Information:
      return "information";
    case vscode.DiagnosticSeverity.Hint:
      return "hint";
    default:
      return "unknown";
  }
}

function parseSeverityFilter(raw: unknown): Set<string> | null {
  if (raw === undefined || raw === null || raw === "") return null;
  const token = String(raw).trim().toLowerCase();
  return new Set([token]);
}

function toPosition(line: number, character: number): vscode.Position {
  return new vscode.Position(Math.max(0, line - 1), Math.max(0, character));
}

function uriForWorkspacePath(
  workspaceRoot: string,
  relPath: string,
): vscode.Uri | { error: string } {
  const abs = resolveInWorkspace(workspaceRoot, relPath);
  if (!abs) {
    return { error: `Path is outside the workspace: ${relPath}` };
  }
  return vscode.Uri.file(abs);
}

function flattenLocations(
  workspaceRoot: string,
  raw:
    | vscode.Location
    | vscode.Location[]
    | vscode.LocationLink
    | vscode.LocationLink[]
    | null
    | undefined,
): LspLocationHit[] {
  if (!raw) return [];
  const items = Array.isArray(raw) ? raw : [raw];
  const hits: LspLocationHit[] = [];
  for (const item of items) {
    const loc =
      item instanceof vscode.Location
        ? item
        : "targetUri" in item
          ? new vscode.Location(item.targetUri, item.targetRange.start)
          : null;
    if (!loc) continue;
    const rel = vscode.workspace.asRelativePath(loc.uri);
    const normalized =
      rel && !rel.startsWith("..")
        ? rel.replace(/\\/g, "/")
        : path.relative(workspaceRoot, loc.uri.fsPath).replace(/\\/g, "/");
    hits.push({
      path: normalized,
      line: loc.range.start.line + 1,
      character: loc.range.start.character,
    });
  }
  return hits;
}

function documentSymbolsForFile(
  filePath: string,
  symbols: vscode.DocumentSymbol[],
): LspSymbolHit[] {
  const out: LspSymbolHit[] = [];
  for (const sym of symbols) {
    out.push({
      name: sym.name,
      kind: vscode.SymbolKind[sym.kind] ?? String(sym.kind),
      path: filePath.replace(/\\/g, "/"),
      line: sym.range.start.line + 1,
      detail: sym.detail || undefined,
    });
    if (sym.children?.length) {
      for (const child of sym.children) {
        appendSymbolTree(filePath, child, out);
      }
    }
  }
  return out;
}

function appendSymbolTree(
  filePath: string,
  sym: vscode.DocumentSymbol,
  out: LspSymbolHit[],
): void {
  out.push({
    name: sym.name,
    kind: vscode.SymbolKind[sym.kind] ?? String(sym.kind),
    path: filePath.replace(/\\/g, "/"),
    line: sym.range.start.line + 1,
    detail: sym.detail || undefined,
  });
  for (const child of sym.children ?? []) {
    appendSymbolTree(filePath, child, out);
  }
}

async function runDiagnostics(
  args: Record<string, unknown>,
  context: ToolExecutionContext,
): Promise<ToolResult> {
  const filter = parseSeverityFilter(args.severity);
  const relPath = typeof args.path === "string" ? args.path.trim() : "";
  const hits: LspDiagnosticHit[] = [];

  const pushUri = (uri: vscode.Uri, diags: readonly vscode.Diagnostic[]) => {
    const rel = vscode.workspace.asRelativePath(uri);
    const normalized =
      rel && !rel.startsWith("..")
        ? rel.replace(/\\/g, "/")
        : path.relative(context.workspaceRoot, uri.fsPath).replace(/\\/g, "/");
    for (const d of diags) {
      const label = severityLabel(d.severity);
      if (filter && !filter.has(label)) continue;
      hits.push({
        path: normalized,
        line: d.range.start.line + 1,
        character: d.range.start.character,
        severity: label,
        message: d.message,
        source: d.source,
      });
    }
  };

  if (relPath) {
    const uri = uriForWorkspacePath(context.workspaceRoot, relPath);
    if ("error" in uri) {
      return { success: false, output: uri.error };
    }
    try {
      await vscode.workspace.openTextDocument(uri);
    } catch (err) {
      return {
        success: false,
        output: err instanceof Error ? err.message : String(err),
      };
    }
    pushUri(uri, vscode.languages.getDiagnostics(uri));
  } else {
    const all = vscode.languages.getDiagnostics();
    for (const [uri, diags] of all) {
      pushUri(uri, diags);
    }
  }

  return { success: true, output: formatDiagnostics(hits) };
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
  const uri = uriForWorkspacePath(context.workspaceRoot, relPath);
  if ("error" in uri) {
    return { success: false, output: uri.error };
  }
  const raw = await vscode.commands.executeCommand<
    | vscode.Location
    | vscode.Location[]
    | vscode.LocationLink
    | vscode.LocationLink[]
  >("vscode.executeDefinitionProvider", uri, toPosition(line, character));
  const hits = flattenLocations(context.workspaceRoot, raw);
  return {
    success: true,
    output: formatLocationHits("Definitions", hits),
  };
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
  const uri = uriForWorkspacePath(context.workspaceRoot, relPath);
  if ("error" in uri) {
    return { success: false, output: uri.error };
  }
  const includeDeclaration =
    args.includeDeclaration === undefined || args.includeDeclaration !== false;
  const raw = await vscode.commands.executeCommand<vscode.Location[]>(
    "vscode.executeReferenceProvider",
    uri,
    toPosition(line, character),
    { includeDeclaration },
  );
  const hits = flattenLocations(context.workspaceRoot, raw);
  return {
    success: true,
    output: formatLocationHits("References", hits),
  };
}

async function runDocumentSymbols(
  args: Record<string, unknown>,
  context: ToolExecutionContext,
): Promise<ToolResult> {
  const relPath = String(args.path ?? "").trim();
  if (!relPath) {
    return { success: false, output: "path is required" };
  }
  const uri = uriForWorkspacePath(context.workspaceRoot, relPath);
  if ("error" in uri) {
    return { success: false, output: uri.error };
  }
  const raw = await vscode.commands.executeCommand<vscode.DocumentSymbol[]>(
    "vscode.executeDocumentSymbolProvider",
    uri,
  );
  const symbols = documentSymbolsForFile(relPath, raw ?? []);
  return { success: true, output: formatSymbols(symbols) };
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
  const uri = uriForWorkspacePath(context.workspaceRoot, relPath);
  if ("error" in uri) {
    return { success: false, output: uri.error };
  }
  try {
    await vscode.workspace.openTextDocument(uri);
  } catch (err) {
    return {
      success: false,
      output: err instanceof Error ? err.message : String(err),
    };
  }
  const deadline = Date.now() + timeoutMs;
  let lastKey = "";
  let stableSince = Date.now();
  while (Date.now() < deadline) {
    const diags = vscode.languages.getDiagnostics(uri);
    const key = diags
      .map(
        (d) =>
          `${d.severity}:${d.range.start.line}:${d.range.start.character}:${d.message}`,
      )
      .join("|");
    if (key !== lastKey) {
      lastKey = key;
      stableSince = Date.now();
    } else if (Date.now() - stableSince >= stableMs) {
      break;
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  return runDiagnostics({ path: relPath }, context);
}

async function runWorkspaceSymbols(
  args: Record<string, unknown>,
  _context: ToolExecutionContext,
): Promise<ToolResult> {
  const query = String(args.query ?? "").trim();
  if (!query) {
    return { success: false, output: "query is required" };
  }
  const limit =
    typeof args.limit === "number" && args.limit > 0
      ? Math.min(args.limit, 200)
      : 50;
  const raw = await vscode.commands.executeCommand<vscode.SymbolInformation[]>(
    "vscode.executeWorkspaceSymbolProvider",
    query,
  );
  const symbols: LspSymbolHit[] = (raw ?? []).slice(0, limit).map((s) => ({
    name: s.name,
    kind: vscode.SymbolKind[s.kind] ?? String(s.kind),
    path: vscode.workspace.asRelativePath(s.location.uri).replace(/\\/g, "/"),
    line: s.location.range.start.line + 1,
    detail: s.containerName || undefined,
  }));
  return { success: true, output: formatSymbols(symbols) };
}

const EXECUTORS: Record<string, Tool["execute"]> = {
  lsp_diagnostics: runDiagnostics,
  wait_for_diagnostics: runWaitForDiagnostics,
  lsp_definition: runDefinition,
  lsp_references: runReferences,
  lsp_document_symbols: runDocumentSymbols,
  lsp_workspace_symbols: runWorkspaceSymbols,
};

/** Register in the VS Code extension host only. */
export function createVscodeLspTools(): Tool[] {
  return LSP_TOOL_CONTRACTS.map((contract) => {
    const execute = EXECUTORS[contract.name];
    if (!execute) {
      throw new Error(`Missing LSP executor for ${contract.name}`);
    }
    return toolFromLspContract(contract, execute);
  });
}
