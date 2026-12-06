/**
 * CheckpointManager: shadow-copy snapshot and restore.
 *
 * Before any destructive agent action (file edit, create, delete,
 * terminal command), the agent layer creates a checkpoint by capturing
 * the current contents of affected files. If the user later clicks
 * "Restore" on a prior message in the chat, we walk back from the
 * current checkpoint to the requested one, restoring file state as we go.
 *
 * Shadow-copy is preferred over `git stash` because:
 *   - Works in non-git repositories.
 *   - Doesn't clutter the user's stash stack.
 *   - Captures both modifications AND creations (deleting files that
 *     were created after the checkpoint).
 *
 * Checkpoints are persisted to disk via CheckpointStore, allowing
 * restoration across extension restarts.
 */
import * as crypto from "crypto";
import * as path from "path";
import * as vscode from "vscode";
import { resolveInWorkspace } from "../utils/workspace-path";
import { CheckpointStore } from "./checkpoint-store";

function hashBytes(content: Uint8Array | null): string | null {
  if (content === null) return null;
  return crypto.createHash("sha256").update(content).digest("hex");
}

/** Only a genuine missing-file error may be recorded as "did not exist". */
function isMissingFileError(err: unknown): boolean {
  const code = (err as { code?: string }).code;
  const name = (err as { name?: string }).name;
  const message = err instanceof Error ? err.message : String(err);
  return (
    code === "ENOENT" ||
    code === "FileNotFound" ||
    name === "FileNotFound" ||
    /not found/i.test(message)
  );
}

/**
 * A single file snapshot within a checkpoint. `content === null` means
 * the file did not exist at checkpoint time, so restoring it means
 * deleting the current file (it was created by the agent afterward).
 */
export interface FileSnapshot {
  filePath: string;
  content: Uint8Array | null;
  existed: boolean;
  contentHash?: string | null;
  postHash?: string | null;
}

export interface CheckpointRestoreOptions {
  force?: boolean;
}

export interface Checkpoint {
  id: string;
  label: string;
  timestamp: number;
  snapshots: FileSnapshot[];
}

/** Outcome of a capture/restore operation — never inferred from silence. */
export type CheckpointResultStatus = "complete" | "partial" | "failed";

/** A requested path that could not be captured in full. */
export interface CheckpointSkippedPath {
  filePath: string;
  reason: string;
}

/** Extends Checkpoint so existing callers can ignore the richer result. */
export interface CheckpointCreateResult extends Checkpoint {
  status: CheckpointResultStatus;
  skippedPaths: CheckpointSkippedPath[];
  error?: string;
}

export interface CheckpointRestoreFailure {
  filePath: string;
  operation: "write" | "delete" | "discard";
  message: string;
}

export interface CheckpointRestoreResult {
  status: CheckpointResultStatus;
  checkpointId: string;
  failures: CheckpointRestoreFailure[];
}

export type CheckpointResult = CheckpointCreateResult | CheckpointRestoreResult;

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/**
 * Fail closed when a caller needs a guaranteed recovery point. Partial
 * captures and incomplete restores must never be treated as successful.
 */
export function assertComplete(result: CheckpointResult): void {
  if (result.status === "complete") return;
  if ("skippedPaths" in result) {
    const details = result.skippedPaths
      .map((skip) => `${skip.filePath}: ${skip.reason}`)
      .join("; ");
    throw new Error(
      result.status === "failed"
        ? `Checkpoint creation failed: ${result.error ?? "persistence error"}${details ? ` (${details})` : ""}`
        : `Checkpoint capture is partial: ${details}`,
    );
  }
  const details = result.failures
    .map(
      (failure) =>
        `${failure.operation} ${failure.filePath}: ${failure.message}`,
    )
    .join("; ");
  throw new Error(
    `Checkpoint restore is ${result.status}: ${details || "incomplete"}`,
  );
}

export class CheckpointManager {
  private static readonly MAX_CHECKPOINTS = 10;
  private static readonly MAX_SNAPSHOT_BYTES = 50 * 1024 * 1024; // 50MB total per checkpoint
  private static readonly MAX_FILE_BYTES = 10 * 1024 * 1024; // 10MB per file

  private checkpoints: Checkpoint[] = [];
  private store: CheckpointStore | null;
  private loadPromise: Promise<void> = Promise.resolve();

  constructor(
    private readonly workspaceRoot: string,
    storagePath?: string,
  ) {
    if (storagePath) {
      this.store = new CheckpointStore(storagePath);
      // Load checkpoints from disk on initialization
      this.loadPromise = this.loadFromDisk().catch((err) => {
        console.warn("Champ: failed to load checkpoints from disk:", err);
      });
    } else {
      this.store = null;
    }
  }

  /**
   * Wait for checkpoints to load from disk. Useful for testing and
   * scenarios where checkpoint state must be ready before proceeding.
   */
  async waitForLoad(): Promise<void> {
    await this.loadPromise;
  }

  /**
   * Load checkpoints from disk and populate the in-memory list.
   * This is called during initialization to restore session state.
   */
  private async loadFromDisk(): Promise<void> {
    if (!this.store) return;
    try {
      const loaded = await this.store.loadAll();
      // Sort by timestamp to maintain chronological order
      loaded.sort((a, b) => a.timestamp - b.timestamp);
      this.checkpoints = loaded;
    } catch (err) {
      console.warn("Champ: error loading checkpoints from disk:", err);
    }
  }

  /**
   * Create a checkpoint capturing the current state of the given files.
   * Files that don't exist yet are recorded as "not existed" so a
   * restore can delete them. Checkpoints are persisted to disk if a
   * storage path was configured.
   */
  async create(
    label: string,
    filePaths: string[],
  ): Promise<CheckpointCreateResult> {
    const snapshots: FileSnapshot[] = [];
    const skippedPaths: CheckpointSkippedPath[] = [];
    let totalBytes = 0;

    for (const relPath of filePaths) {
      const resolved = resolveInWorkspace(this.workspaceRoot, relPath);
      if (!resolved) {
        skippedPaths.push({
          filePath: relPath,
          reason: "path resolves outside the workspace",
        });
        continue;
      }

      const uri = vscode.Uri.file(resolved);
      try {
        const data = await vscode.workspace.fs.readFile(uri);
        const bytes = data.byteLength;
        if (bytes > CheckpointManager.MAX_FILE_BYTES) {
          skippedPaths.push({
            filePath: relPath,
            reason: "file exceeds the per-file size limit",
          });
          continue;
        }
        if (totalBytes + bytes > CheckpointManager.MAX_SNAPSHOT_BYTES) {
          skippedPaths.push({
            filePath: relPath,
            reason: "checkpoint size limit reached",
          });
          break;
        }
        totalBytes += bytes;
        const bytesData =
          data instanceof Uint8Array
            ? data
            : new Uint8Array(data as ArrayBufferLike);
        snapshots.push({
          filePath: relPath,
          content: bytesData,
          existed: true,
          contentHash: hashBytes(bytesData),
        });
      } catch (err) {
        // Only a missing file may be recorded as "did not exist". Permission
        // and I/O errors must abort before a restore could delete real data.
        if (!isMissingFileError(err)) throw err;
        snapshots.push({
          filePath: relPath,
          content: null,
          existed: false,
          contentHash: null,
        });
      }
    }

    const checkpoint: Checkpoint = {
      id: this.generateId(),
      label,
      timestamp: Date.now(),
      snapshots,
    };

    // Persistence is mandatory when storage is configured: never commit a
    // recovery point that could not be written.
    if (this.store) {
      try {
        await this.store.save(checkpoint);
      } catch (err) {
        return {
          ...checkpoint,
          status: "failed",
          skippedPaths,
          error: errorMessage(err),
        };
      }
    }

    // Prune oldest if we exceed the checkpoint count limit.
    while (this.checkpoints.length >= CheckpointManager.MAX_CHECKPOINTS) {
      const oldest = this.checkpoints.shift();
      if (oldest && this.store) {
        await this.store.delete(oldest.id).catch((err) => {
          console.warn(
            "Champ: failed to delete old checkpoint from disk:",
            err,
          );
        });
      }
    }

    this.checkpoints.push(checkpoint);

    return {
      ...checkpoint,
      status: skippedPaths.length > 0 ? "partial" : "complete",
      skippedPaths,
    };
  }

  /**
   * Record the post-mutation on-disk hashes for a checkpoint's snapshots.
   * Subsequent restores compare disk state against these hashes so external
   * edits made after the checkpointed operation are detected.
   */
  async recordPostCheckpointHashes(checkpointId: string): Promise<void> {
    const cp = this.checkpoints.find((c) => c.id === checkpointId);
    if (!cp) {
      throw new Error(`Checkpoint ${checkpointId} not found`);
    }
    for (const snap of cp.snapshots) {
      const resolved = resolveInWorkspace(this.workspaceRoot, snap.filePath);
      if (!resolved) continue;
      snap.postHash = await this.readDiskHash(resolved);
    }
    if (this.store) {
      await this.store.save(cp);
    }
  }

  private async readDiskHash(resolvedPath: string): Promise<string | null> {
    const uri = vscode.Uri.file(resolvedPath);
    try {
      const data = await vscode.workspace.fs.readFile(uri);
      const bytes =
        data instanceof Uint8Array
          ? data
          : new Uint8Array(data as ArrayBufferLike);
      return hashBytes(bytes);
    } catch (err) {
      if (isMissingFileError(err)) return null;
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

    const openDocs = vscode.workspace.textDocuments ?? [];
    const dirtyFiles: string[] = [];
    const modifiedFiles: string[] = [];

    for (const [filePath, snap] of latestByFile) {
      const resolved = resolveInWorkspace(this.workspaceRoot, filePath);
      if (!resolved) continue;
      const normalizedResolved = path.resolve(resolved);

      const isDirty = openDocs.some(
        (doc) =>
          doc.isDirty && path.resolve(doc.uri.fsPath) === normalizedResolved,
      );
      if (isDirty) {
        dirtyFiles.push(filePath);
      }

      if (snap.postHash !== undefined) {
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
    }

    if (dirtyFiles.length > 0 || modifiedFiles.length > 0) {
      const parts: string[] = [];
      if (dirtyFiles.length > 0) {
        parts.push(`unsaved editor buffers: ${dirtyFiles.join(", ")}`);
      }
      if (modifiedFiles.length > 0) {
        parts.push(`externally modified on disk: ${modifiedFiles.join(", ")}`);
      }
      throw new Error(
        `Refusing to restore checkpoint "${checkpointId}" (${parts.join("; ")}). Pass { force: true } to overwrite.`,
      );
    }
  }

  /**
   * Restore to the given checkpoint. All later checkpoints are
   * discarded; the requested checkpoint becomes the most recent one
   * (inclusive on index, but we drop it and everything after so the
   * restore "becomes" the new latest state).
   *
   * Refuses if any target file has unsaved dirty editor buffers or has been
   * externally modified on disk since the checkpoint, unless `force: true`.
   *
   * Deleted checkpoints are also removed from disk if storage is configured.
   */
  async restore(
    checkpointId: string,
    options?: CheckpointRestoreOptions,
  ): Promise<CheckpointRestoreResult> {
    const idx = this.checkpoints.findIndex((c) => c.id === checkpointId);
    if (idx === -1) {
      throw new Error(`Checkpoint ${checkpointId} not found`);
    }

    if (!options?.force) {
      await this.checkRestoreSafety(checkpointId, idx);
    }

    const failures: CheckpointRestoreFailure[] = [];

    // Walk from newest checkpoint back to (and including) the target,
    // restoring file state from each snapshot. Failures do not abort the
    // remaining files, but they are reported instead of swallowed.
    for (let i = this.checkpoints.length - 1; i >= idx; i--) {
      const cp = this.checkpoints[i];
      for (const snap of cp.snapshots) {
        const resolved = resolveInWorkspace(this.workspaceRoot, snap.filePath);
        const operation = snap.existed && snap.content ? "write" : "delete";
        if (!resolved) {
          failures.push({
            filePath: snap.filePath,
            operation,
            message: "path resolves outside the workspace",
          });
          continue;
        }
        const uri = vscode.Uri.file(resolved);

        try {
          if (operation === "write") {
            await vscode.workspace.fs.writeFile(uri, snap.content!);
          } else {
            await vscode.workspace.fs.delete(uri);
          }
        } catch (err) {
          failures.push({
            filePath: snap.filePath,
            operation,
            message: errorMessage(err),
          });
        }
      }
    }

    if (failures.length > 0) {
      // Keep every checkpoint so a later restore can be retried.
      return { status: "partial", checkpointId, failures };
    }

    // Delete discarded checkpoints from disk.
    const discarded = this.checkpoints.slice(idx + 1);
    for (const cp of discarded) {
      if (this.store) {
        try {
          await this.store.delete(cp.id);
        } catch (err) {
          failures.push({
            filePath: cp.id,
            operation: "discard",
            message: errorMessage(err),
          });
        }
      }
    }
    if (failures.length > 0) {
      return { status: "partial", checkpointId, failures };
    }

    // Drop the restored checkpoint and everything after it.
    this.checkpoints = this.checkpoints.slice(0, idx);
    return { status: "complete", checkpointId, failures };
  }

  /** List all checkpoints in chronological order (oldest first). */
  list(): Checkpoint[] {
    return [...this.checkpoints];
  }

  /** Discard all checkpoints without restoring anything. Clears disk asynchronously in background. */
  clear(): void {
    const toDelete = [...this.checkpoints];
    this.checkpoints = [];

    // Delete checkpoints from disk asynchronously in the background
    if (this.store && toDelete.length > 0) {
      Promise.all(
        toDelete.map((cp) =>
          this.store!.delete(cp.id).catch((err) => {
            console.warn(
              "Champ: failed to delete checkpoint from disk during clear:",
              err,
            );
          }),
        ),
      ).catch((err) => {
        console.warn("Champ: error during checkpoint cleanup:", err);
      });
    }
  }

  private generateId(): string {
    return `cp_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 9)}`;
  }
}
