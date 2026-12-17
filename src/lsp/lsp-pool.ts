/**
 * Per-workspace pool of headless language-server sessions (A2).
 */
import * as fs from "fs";
import * as path from "path";
import {
  findProjectRoot,
  loadLspConfig,
  pickServerForPath,
  type LspServerDefinition,
} from "./lsp-config";
import { LspSession } from "./lsp-session";

const IDLE_SHUTDOWN_MS = 10 * 60_000;

function sessionKey(
  workspaceRoot: string,
  projectRoot: string,
  serverId: string,
): string {
  return `${workspaceRoot}\0${projectRoot}\0${serverId}`;
}

export class LspSessionPool {
  private readonly sessions = new Map<string, LspSession>();
  private sweeper: ReturnType<typeof setInterval> | undefined;

  constructor() {
    this.sweeper = setInterval(() => this.evictIdle(), 60_000);
    this.sweeper.unref?.();
  }

  private evictIdle(): void {
    const cutoff = Date.now() - IDLE_SHUTDOWN_MS;
    for (const [key, session] of this.sessions) {
      if (session.lastUsedAt < cutoff) {
        session.shutdown();
        this.sessions.delete(key);
      }
    }
  }

  listServers(workspaceRoot: string): LspServerDefinition[] {
    return loadLspConfig(workspaceRoot);
  }

  async getSessionForPath(
    workspaceRoot: string,
    relPath: string,
  ): Promise<{ session: LspSession; definition: LspServerDefinition }> {
    const servers = loadLspConfig(workspaceRoot);
    const definition = pickServerForPath(servers, relPath);
    if (!definition) {
      throw new Error(
        `No headless language server configured for "${relPath}". Add a server in .champ/lsp.yaml.`,
      );
    }
    const absFile = path.join(workspaceRoot, relPath);
    const fromDir = fs.existsSync(absFile)
      ? path.dirname(absFile)
      : workspaceRoot;
    const projectRoot = findProjectRoot(
      workspaceRoot,
      fromDir,
      definition.rootPatterns,
    );
    const key = sessionKey(workspaceRoot, projectRoot, definition.id);
    let session = this.sessions.get(key);
    if (!session) {
      session = new LspSession(workspaceRoot, projectRoot, definition);
      this.sessions.set(key, session);
    }
    session.touch();
    return { session, definition };
  }

  async getDefaultSession(
    workspaceRoot: string,
  ): Promise<LspSession | undefined> {
    const servers = loadLspConfig(workspaceRoot);
    if (servers.length === 0) return undefined;
    const definition = servers[0];
    const projectRoot = findProjectRoot(
      workspaceRoot,
      workspaceRoot,
      definition.rootPatterns,
    );
    const key = sessionKey(workspaceRoot, projectRoot, definition.id);
    let session = this.sessions.get(key);
    if (!session) {
      session = new LspSession(workspaceRoot, projectRoot, definition);
      this.sessions.set(key, session);
    }
    session.touch();
    return session;
  }

  dispose(): void {
    if (this.sweeper) clearInterval(this.sweeper);
    for (const session of this.sessions.values()) {
      session.shutdown();
    }
    this.sessions.clear();
  }
}

let defaultPool: LspSessionPool | undefined;

export function getLspSessionPool(): LspSessionPool {
  if (!defaultPool) defaultPool = new LspSessionPool();
  return defaultPool;
}

/** Test hook — replace or clear the process-wide pool. */
export function resetLspSessionPool(): void {
  defaultPool?.dispose();
  defaultPool = undefined;
}
