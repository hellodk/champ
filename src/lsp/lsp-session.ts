/**
 * One headless language-server session (initialize + document sync).
 */
import { spawn } from "child_process";
import * as fs from "fs";
import * as path from "path";
import { LspStdioClient } from "./jsonrpc-stdio";
import { languageIdForPath, type LspServerDefinition } from "./lsp-config";

export interface LspDiagnosticRecord {
  path: string;
  line: number;
  character: number;
  severity: string;
  message: string;
  source?: string;
}

interface OpenDocument {
  uri: string;
  version: number;
  languageId: string;
  text: string;
}

const SEVERITY_LABELS = ["error", "warning", "information", "hint"] as const;

function pathToUri(absPath: string): string {
  const normalized = absPath.replace(/\\/g, "/");
  if (normalized.startsWith("/")) {
    return `file://${normalized}`;
  }
  return `file:///${normalized}`;
}

function uriToRelative(workspaceRoot: string, uri: string): string {
  const raw = uri.startsWith("file://") ? uri.slice("file://".length) : uri;
  const decoded = decodeURIComponent(raw.replace(/^\/([A-Za-z]:)/, "$1"));
  return path.relative(workspaceRoot, decoded).replace(/\\/g, "/");
}

export class LspSession {
  readonly serverId: string;
  readonly projectRoot: string;
  private readonly workspaceRoot: string;
  private readonly serverDef: LspServerDefinition;
  private client: LspStdioClient | undefined;
  private ready: Promise<void> | undefined;
  private readonly openDocs = new Map<string, OpenDocument>();
  private readonly diagnostics = new Map<string, LspDiagnosticRecord[]>();
  lastUsedAt = Date.now();

  constructor(
    workspaceRoot: string,
    projectRoot: string,
    definition: LspServerDefinition,
  ) {
    this.workspaceRoot = workspaceRoot;
    this.projectRoot = projectRoot;
    this.serverDef = definition;
    this.serverId = definition.id;
  }

  touch(): void {
    this.lastUsedAt = Date.now();
  }

  private async ensureReady(): Promise<LspStdioClient> {
    this.touch();
    if (this.client) return this.client;
    if (!this.ready) {
      this.ready = this.start();
    }
    await this.ready;
    if (!this.client) {
      throw new Error("language server failed to start");
    }
    return this.client;
  }

  private async start(): Promise<void> {
    const child = spawn(this.serverDef.command, this.serverDef.args, {
      cwd: this.projectRoot,
      env: process.env,
      stdio: ["pipe", "pipe", "pipe"],
    });
    const client = new LspStdioClient({
      process: child,
      onNotification: (method, params) => {
        if (method === "textDocument/publishDiagnostics") {
          this.ingestDiagnostics(params);
        }
      },
    });
    this.client = client;

    const rootUri = pathToUri(this.projectRoot);
    const initResult = (await client.request("initialize", {
      processId: process.pid,
      rootUri,
      workspaceFolders: [
        {
          uri: rootUri,
          name: path.basename(this.projectRoot) || "workspace",
        },
      ],
      capabilities: {
        textDocument: {
          synchronization: { dynamicRegistration: false },
          definition: { dynamicRegistration: false },
          references: { dynamicRegistration: false },
          documentSymbol: { dynamicRegistration: false },
        },
        workspace: {
          symbol: { dynamicRegistration: false },
        },
      },
    })) as { capabilities?: unknown };

    if (!initResult) {
      throw new Error("initialize returned no result");
    }
    client.notify("initialized", {});
  }

  private ingestDiagnostics(params: unknown): void {
    if (!params || typeof params !== "object") return;
    const rec = params as {
      uri?: string;
      diagnostics?: Array<{
        range?: { start?: { line?: number; character?: number } };
        severity?: number;
        message?: string;
        source?: string;
      }>;
    };
    if (!rec.uri || !Array.isArray(rec.diagnostics)) return;
    const rel = uriToRelative(this.workspaceRoot, rec.uri);
    const hits: LspDiagnosticRecord[] = [];
    for (const d of rec.diagnostics) {
      const sev =
        typeof d.severity === "number" && d.severity >= 1 && d.severity <= 4
          ? SEVERITY_LABELS[d.severity - 1]
          : "unknown";
      hits.push({
        path: rel,
        line: (d.range?.start?.line ?? 0) + 1,
        character: d.range?.start?.character ?? 0,
        severity: sev,
        message: d.message ?? "",
        source: d.source,
      });
    }
    this.diagnostics.set(rel, hits);
  }

  async ensureDocumentOpen(absPath: string, relPath: string): Promise<string> {
    const client = await this.ensureReady();
    const uri = pathToUri(absPath);
    if (this.openDocs.has(uri)) {
      const existing = this.openDocs.get(uri)!;
      const text = fs.readFileSync(absPath, "utf8");
      if (text !== existing.text) {
        existing.version += 1;
        existing.text = text;
        client.notify("textDocument/didChange", {
          textDocument: { uri, version: existing.version },
          contentChanges: [{ text }],
        });
      }
      return uri;
    }
    const text = fs.readFileSync(absPath, "utf8");
    const languageId = languageIdForPath(relPath);
    const doc: OpenDocument = { uri, version: 1, languageId, text };
    this.openDocs.set(uri, doc);
    client.notify("textDocument/didOpen", {
      textDocument: {
        uri,
        languageId,
        version: 1,
        text,
      },
    });
    return uri;
  }

  getDiagnosticsForPath(relPath?: string): LspDiagnosticRecord[] {
    this.touch();
    if (!relPath) {
      return [...this.diagnostics.values()].flat();
    }
    const normalized = relPath.replace(/\\/g, "/");
    return this.diagnostics.get(normalized) ?? [];
  }

  async gotoDefinition(
    absPath: string,
    relPath: string,
    line: number,
    character: number,
  ): Promise<unknown> {
    const client = await this.ensureReady();
    const uri = await this.ensureDocumentOpen(absPath, relPath);
    return client.request("textDocument/definition", {
      textDocument: { uri },
      position: { line: Math.max(0, line - 1), character },
    });
  }

  async references(
    absPath: string,
    relPath: string,
    line: number,
    character: number,
    includeDeclaration: boolean,
  ): Promise<unknown> {
    const client = await this.ensureReady();
    const uri = await this.ensureDocumentOpen(absPath, relPath);
    return client.request("textDocument/references", {
      textDocument: { uri },
      position: { line: Math.max(0, line - 1), character },
      context: { includeDeclaration },
    });
  }

  async documentSymbols(absPath: string, relPath: string): Promise<unknown> {
    const client = await this.ensureReady();
    const uri = await this.ensureDocumentOpen(absPath, relPath);
    return client.request("textDocument/documentSymbol", {
      textDocument: { uri },
    });
  }

  async workspaceSymbols(query: string): Promise<unknown> {
    const client = await this.ensureReady();
    return client.request("workspace/symbol", { query });
  }

  shutdown(): void {
    void this.client
      ?.request("shutdown")
      .then(() => this.client?.notify("exit"))
      .catch(() => undefined);
    this.client?.dispose();
    this.client = undefined;
    this.ready = undefined;
  }
}
