/**
 * StagedEdits: in-memory buffer for file mutations within a single agent turn.
 *
 * create_file, edit_file and delete_file all stage into the same buffer so a
 * turn is one transaction. Writes happen only in flush(), after every staged
 * file has been checked against the disk state captured when it was staged.
 * If a human changed any of those files meanwhile, the whole batch is refused
 * and nothing is written. Cancellation discards the buffer without writing.
 *
 * read_file also checks staging first so the agent can verify its own edits
 * within the same turn without triggering a disk round-trip.
 */
import * as fs from "fs/promises";
import { atomicWriteFile } from "../utils/atomic-write";

export interface StagedFileChange {
  /** Absolute path to the file. */
  absolutePath: string;
  /** Relative path (for display). */
  relativePath: string;
  /** Content before any edits this turn. */
  oldContent: string;
  /** Content after all edits this turn. */
  newContent: string;
}

interface StagedEntry {
  /** Disk content at the start of the turn; undefined means absent. */
  original: string | undefined;
  /** staged result; undefined means the file is deleted at flush. */
  current: string | undefined;
  relativePath: string;
  existedBefore: boolean;
  deleted: boolean;
}

export class StagedEdits {
  private staged = new Map<string, StagedEntry>();

  /** Whether a file has been modified in this staging session. */
  has(absolutePath: string): boolean {
    return this.staged.has(absolutePath);
  }

  /**
   * Get the current staged content for a file.
   * Returns undefined if the file has not been staged yet; a staged deletion
   * reads as empty content so callers never receive an undefined body.
   */
  getCurrent(absolutePath: string): string | undefined {
    const entry = this.staged.get(absolutePath);
    if (!entry) return undefined;
    return entry.deleted ? "" : entry.current;
  }

  /** Disk content captured when this file was first staged. */
  getOriginal(absolutePath: string): string | undefined {
    return this.staged.get(absolutePath)?.original;
  }

  /** True when the staged mutation removes the file at flush. */
  isDeleted(absolutePath: string): boolean {
    return this.staged.get(absolutePath)?.deleted === true;
  }

  /**
   * Record a content edit. If this file was already staged this turn, the
   * original disk state is preserved so the final diff is old→new across the
   * whole turn.
   */
  stage(
    absolutePath: string,
    originalContent: string,
    newContent: string,
    relativePath: string,
  ): void {
    const existing = this.staged.get(absolutePath);
    this.staged.set(absolutePath, {
      original: existing?.original ?? originalContent,
      current: newContent,
      relativePath,
      existedBefore: existing?.existedBefore ?? true,
      deleted: false,
    });
  }

  /**
   * Stage a create (or overwrite). An overwrite records the pre-existing disk
   * content so a concurrent human edit can be detected at flush.
   */
  stageCreate(
    absolutePath: string,
    newContent: string,
    relativePath: string,
    originalContent?: string,
  ): void {
    const existing = this.staged.get(absolutePath);
    this.staged.set(absolutePath, {
      original: existing?.original ?? originalContent,
      current: newContent,
      relativePath,
      existedBefore: existing?.existedBefore ?? originalContent !== undefined,
      deleted: false,
    });
  }

  /** Stage a deletion, preserving the original disk content for verification. */
  stageDelete(
    absolutePath: string,
    originalContent: string | undefined,
    relativePath: string,
  ): void {
    const existing = this.staged.get(absolutePath);
    this.staged.set(absolutePath, {
      original: existing?.original ?? originalContent,
      current: undefined,
      relativePath,
      existedBefore: existing?.existedBefore ?? originalContent !== undefined,
      deleted: true,
    });
  }

  /** Number of files with staged changes. */
  size(): number {
    return this.staged.size;
  }

  /**
   * Verify every staged file still matches its original disk state, then
   * apply the whole batch atomically. A mismatch aborts the batch with no
   * writes. Passing an aborted signal discards the buffer without writing.
   */
  async flush(abortSignal?: AbortSignal): Promise<StagedFileChange[]> {
    if (abortSignal?.aborted) {
      this.clear();
      return [];
    }

    type PlanEntry = StagedEntry & { absolutePath: string };
    const plan: PlanEntry[] = [];

    // Verify all files first: no writes happen until every check passes.
    for (const [absolutePath, entry] of this.staged) {
      let diskContent: string | undefined;
      try {
        diskContent = await fs.readFile(absolutePath, "utf-8");
      } catch (err) {
        if ((err as NodeJS.ErrnoException).code === "ENOENT") {
          diskContent = undefined;
        } else {
          throw err;
        }
      }
      if (diskContent !== entry.original) {
        throw new Error(
          `Refused: ${entry.relativePath} changed on disk since it was staged (concurrent human edit); no staged edits were applied.`,
        );
      }
      plan.push({ absolutePath, ...entry });
    }

    const applied: PlanEntry[] = [];
    const changes: StagedFileChange[] = [];

    try {
      for (const item of plan) {
        if (item.deleted) {
          if (item.existedBefore) {
            await fs.unlink(item.absolutePath);
          }
          if (item.existedBefore) {
            changes.push({
              absolutePath: item.absolutePath,
              relativePath: item.relativePath,
              oldContent: item.original ?? "",
              newContent: "",
            });
          }
        } else {
          await atomicWriteFile(item.absolutePath, item.current ?? "");
          changes.push({
            absolutePath: item.absolutePath,
            relativePath: item.relativePath,
            oldContent: item.original ?? "",
            newContent: item.current ?? "",
          });
        }
        applied.push(item);
      }

      this.staged.clear();
      return changes;
    } catch (err) {
      console.error("StagedEdits: flush failed, rolling back changes:", err);
      // Rollback in reverse order
      for (let i = applied.length - 1; i >= 0; i--) {
        const item = applied[i];
        try {
          if (item.existedBefore) {
            await atomicWriteFile(item.absolutePath, item.original ?? "");
          } else {
            await fs.unlink(item.absolutePath);
          }
        } catch (rollbackErr) {
          console.error(
            `StagedEdits: rollback failed for ${item.absolutePath}:`,
            rollbackErr,
          );
        }
      }
      throw err;
    }
  }

  /** Discard all staged changes without writing to disk. */
  clear(): void {
    this.staged.clear();
  }
}
