/**
 * Headless checkpoint manager for the CLI.
 *
 * Mirrors the extension's CheckpointManager contract without importing
 * `vscode`, so the standalone CLI bundle stays vscode-free. Persistence is
 * delegated to the existing CheckpointStore.
 */
import * as crypto from "crypto";
import * as fs from "fs/promises";
import * as path from "path";
import { CheckpointStore } from "../checkpoints/checkpoint-store";
import { resolveInWorkspace } from "../utils/workspace-path";

export interface FileSnapshot {
  filePath: string;
  content: Uint8Array | null;
  existed: boolean;
  contentHash?: string | null;
  postHash?: string | null;
}

export interface CliCheckpointRestoreOptions {
  force?: boolean;
}

function hashBytes(content: Uint8Array | null): string | null {
  if (content === null) return null;
  return crypto.createHash("sha256").update(content).digest("hex");
}

export interface Checkpoint {
  id: string;
  label: string;
  timestamp: number;
  snapshots: FileSnapshot[];
}

const MAX_CHECKPOINTS = 10;
const MAX_FILE_BYTES = 10 * 1024 * 1024;
const MAX_SNAPSHOT_BYTES = 50 * 1024 * 1024;

export class CliCheckpointManager {
  private readonly store: CheckpointStore;
  private checkpoints: Checkpoint[] = [];
  private loaded: Promise<void>;

  constructor(
    private readonly workspaceRoot: string,
    storageRoot: string,
  ) {
    this.store = new CheckpointStore(storageRoot);
    this.loaded = this.loadFromDisk();
  }

  private async loadFromDisk(): Promise<void> {
    const loaded = await this.store.loadAll();
    loaded.sort((a, b) => a.timestamp - b.timestamp);
    this.checkpoints = loaded.slice(-MAX_CHECKPOINTS);
  }

  async create(label: string, filePaths: string[]): Promise<Checkpoint> {
    await this.loaded;
    const snapshots: FileSnapshot[] = [];
    let totalBytes = 0;
    for (const relPath of [...new Set(filePaths)]) {
      const resolved = resolveInWorkspace(this.workspaceRoot, relPath);
      if (!resolved) continue;
      try {
        const stat = await fs.stat(resolved);
        if (stat.size > MAX_FILE_BYTES) continue;
        if (totalBytes + stat.size > MAX_SNAPSHOT_BYTES) break;
        const content = await fs.readFile(resolved);
        totalBytes += content.byteLength;
        snapshots.push({
          filePath: relPath,
          content,
          existed: true,
          contentHash: hashBytes(content),
        });
      } catch (err) {
        const code = (err as NodeJS.ErrnoException | null)?.code;
        if (code === "ENOENT" || code === "ENOTDIR") {
          snapshots.push({
            filePath: relPath,
            content: null,
            existed: false,
            contentHash: null,
          });
        } else {
          throw err;
        }
      }
    }

    const checkpoint: Checkpoint = {
      id: crypto.randomUUID(),
      label,
      timestamp: Date.now(),
      snapshots,
    };
    while (this.checkpoints.length >= MAX_CHECKPOINTS) {
      const oldest = this.checkpoints.shift();
      if (oldest) await this.store.delete(oldest.id);
    }
    this.checkpoints.push(checkpoint);
    await this.store.save(checkpoint);
    return checkpoint;
  }

  async recordPostCheckpointHashes(checkpointId: string): Promise<void> {
    await this.loaded;
    const cp = this.checkpoints.find((c) => c.id === checkpointId);
    if (!cp) throw new Error(`Checkpoint ${checkpointId} not found`);

    for (const snap of cp.snapshots) {
      const resolved = resolveInWorkspace(this.workspaceRoot, snap.filePath);
      if (!resolved) continue;
      snap.postHash = await this.readDiskHash(resolved);
    }
    await this.store.save(cp);
  }

  private async readDiskHash(resolvedPath: string): Promise<string | null> {
    try {
      const content = await fs.readFile(resolvedPath);
      return hashBytes(content);
    } catch (err) {
      const code = (err as NodeJS.ErrnoException | null)?.code;
      if (code === "ENOENT" || code === "ENOTDIR") return null;
      throw err;
    }
  }

  private async checkRestoreSafety(
    checkpointId: string,
    fromIndex: number,
  ): Promise<void> {
    const latestByFile = new Map<string, FileSnapshot>();
    for (let i = fromIndex; i < this.checkpoints.length; i++) {
      for (const snap of this.checkpoints[i].snapshots) {
        latestByFile.set(snap.filePath, snap);
      }
    }

    const modifiedFiles: string[] = [];
    for (const [filePath, snap] of latestByFile) {
      const resolved = resolveInWorkspace(this.workspaceRoot, filePath);
      if (!resolved) continue;
      if (snap.postHash === undefined) continue;
      const expectedHash = snap.postHash;
      try {
        const diskHash = await this.readDiskHash(resolved);
        if (diskHash !== expectedHash) {
          modifiedFiles.push(filePath);
        }
      } catch {
        modifiedFiles.push(filePath);
      }
    }

    if (modifiedFiles.length > 0) {
      throw new Error(
        `Refusing to restore checkpoint "${checkpointId}" (externally modified on disk: ${modifiedFiles.join(", ")}). Pass --force or { force: true } to overwrite.`,
      );
    }
  }

  async restore(
    checkpointId: string,
    options?: CliCheckpointRestoreOptions,
  ): Promise<void> {
    await this.loaded;
    const idx = this.checkpoints.findIndex((c) => c.id === checkpointId);
    if (idx === -1) throw new Error(`Checkpoint ${checkpointId} not found`);

    if (!options?.force) {
      await this.checkRestoreSafety(checkpointId, idx);
    }

    for (let i = this.checkpoints.length - 1; i >= idx; i--) {
      for (const snap of this.checkpoints[i].snapshots) {
        const resolved = resolveInWorkspace(this.workspaceRoot, snap.filePath);
        if (!resolved) continue;
        if (snap.existed && snap.content) {
          await fs.mkdir(path.dirname(resolved), { recursive: true });
          await fs.writeFile(resolved, snap.content);
        } else {
          await fs.rm(resolved, { force: true });
        }
      }
    }
    for (const cp of this.checkpoints.slice(idx)) {
      await this.store.delete(cp.id);
    }
    this.checkpoints = this.checkpoints.slice(0, idx);
  }

  list(): Checkpoint[] {
    return [...this.checkpoints];
  }
}
