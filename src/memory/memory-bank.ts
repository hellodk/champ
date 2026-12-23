/**
 * MemoryBank: persists cross-session conversation facts and injects
 * them into the system prompt of new sessions.
 *
 * Facts are stored as JSON in <workspaceRoot>/.champ/memory.json and
 * loaded on startup. The bank caps at MAX_MEMORIES items, evicting the
 * oldest non-pinned entry when the limit is exceeded.
 */
import * as path from "path";
import * as fs from "fs/promises";
import { constants as fsConstants } from "fs";

const O_NOFOLLOW = fsConstants.O_NOFOLLOW ?? 0;

export interface MemoryItem {
  id: string;
  timestamp: number;
  userQuery: string;
  assistantSummary: string;
  sessionId: string;
  /** When true, always injected into system prompt regardless of recency. */
  pinned?: boolean;
}

const MAX_MEMORIES = 50;

function isValidMemoryItem(item: unknown): item is MemoryItem {
  return (
    typeof item === "object" &&
    item !== null &&
    typeof (item as Record<string, unknown>).id === "string" &&
    (item as Record<string, unknown>).id !== "" &&
    typeof (item as Record<string, unknown>).timestamp === "number" &&
    typeof (item as Record<string, unknown>).assistantSummary === "string" &&
    typeof (item as Record<string, unknown>).sessionId === "string"
  );
}

export class MemoryBank {
  private items: MemoryItem[] = [];
  private readonly workspaceRoot: string;
  private readonly filePath: string;
  private _loaded = false;

  constructor(workspaceRoot: string) {
    this.workspaceRoot = workspaceRoot;
    this.filePath = path.join(workspaceRoot, ".champ", "memory.json");
  }

  /**
   * Reject symlinks along `<workspaceRoot>/.champ/memory.json` and ensure the
   * canonical target stays strictly inside the workspace root (preventing
   * symlink tricks that expose `~/.champ/memory.json` or other external files).
   */
  private async assertSafeMemoryPath(): Promise<void> {
    const canonicalRoot = await fs.realpath(this.workspaceRoot);
    const champDir = path.dirname(this.filePath);
    let canonicalChampDir: string | null = null;
    try {
      const dirStat = await fs.lstat(champDir);
      if (dirStat.isSymbolicLink() || !dirStat.isDirectory()) {
        throw new Error(
          `Refusing to follow symlink or non-directory memory dir: ${champDir}`,
        );
      }
      canonicalChampDir = await fs.realpath(champDir);
      const dirRel = path.relative(canonicalRoot, canonicalChampDir);
      if (dirRel.startsWith("..") || path.isAbsolute(dirRel)) {
        throw new Error(
          `Refusing memory directory outside workspace root: ${champDir}`,
        );
      }
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
    }

    try {
      const fileStat = await fs.lstat(this.filePath);
      if (fileStat.isSymbolicLink() || !fileStat.isFile()) {
        throw new Error(
          `Refusing to follow symlink or non-regular memory file: ${this.filePath}`,
        );
      }
      if (canonicalChampDir) {
        const canonicalFile = await fs.realpath(this.filePath);
        const fileRel = path.relative(canonicalChampDir, canonicalFile);
        if (fileRel.startsWith("..") || path.isAbsolute(fileRel)) {
          throw new Error(
            `Refusing memory file outside workspace root: ${this.filePath}`,
          );
        }
      }
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
    }
  }

  /**
   * Reads filePath, parses JSON array, stores in this.items.
   * Silently ignores ENOENT. Warns on other errors (including symlink rejection).
   * Sets this.loaded = true.
   */
  async load(): Promise<void> {
    try {
      await this.assertSafeMemoryPath();
      const handle = await fs.open(
        this.filePath,
        fsConstants.O_RDONLY | O_NOFOLLOW,
      );
      let raw: string;
      try {
        const stat = await handle.stat();
        if (!stat.isFile()) {
          throw new Error(`Refusing non-regular memory file: ${this.filePath}`);
        }
        raw = await handle.readFile({ encoding: "utf-8" });
      } finally {
        await handle.close();
      }
      const parsed = JSON.parse(raw) as unknown[];
      if (Array.isArray(parsed)) {
        this.items = parsed.filter(isValidMemoryItem);
        const dropped = parsed.length - this.items.length;
        if (dropped > 0) {
          console.warn(
            `Champ MemoryBank: dropped ${dropped} invalid item(s) from memory.json`,
          );
        }
      }
    } catch (err: unknown) {
      if ((err as NodeJS.ErrnoException).code !== "ENOENT") {
        console.warn("Champ MemoryBank: failed to load memory.json:", err);
      }
    }
    this._loaded = true;
  }

  /**
   * Stores a new memory entry. Generates a unique id, pushes to
   * this.items, evicts oldest non-pinned entry when > MAX_MEMORIES, then persists.
   */
  async store(entry: Omit<MemoryItem, "id" | "timestamp">): Promise<void> {
    const cappedEntry = {
      ...entry,
      assistantSummary: entry.assistantSummary.slice(0, 1000), // 1KB cap per entry
    };
    const id = `mem-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
    const item: MemoryItem = {
      id,
      timestamp: Date.now(),
      ...cappedEntry,
    };
    this.items.push(item);
    // Evict oldest non-pinned entries beyond the cap; fall back to oldest if all pinned.
    while (this.items.length > MAX_MEMORIES) {
      const evictIdx = this.items.findIndex((m) => !m.pinned);
      this.items.splice(evictIdx === -1 ? 0 : evictIdx, 1);
    }
    await this.persist();
  }

  /** Add a manually entered fact (not tied to a specific session interaction). */
  async addManual(text: string): Promise<void> {
    const capped = text.slice(0, 1000); // cap individual memory entries at 1KB
    await this.store({
      userQuery: "manual",
      assistantSummary: capped,
      sessionId: "manual",
    });
  }

  /** Pin a memory so it is always injected into the system prompt. */
  async pin(id: string): Promise<void> {
    const item = this.items.find((m) => m.id === id);
    if (item) {
      item.pinned = true;
      await this.persist();
    }
  }

  /** Unpin a memory (reverts to recency-based injection). */
  async unpin(id: string): Promise<void> {
    const item = this.items.find((m) => m.id === id);
    if (item) {
      item.pinned = false;
      await this.persist();
    }
  }

  /** Permanently remove a memory entry. No-op for unknown ids. */
  async delete(id: string): Promise<void> {
    const before = this.items.length;
    this.items = this.items.filter((m) => m.id !== id);
    if (this.items.length !== before) {
      await this.persist();
    }
  }

  /** Returns all stored memories (pinned first, then by insertion order / timestamp asc). */
  getAll(): MemoryItem[] {
    return [...this.items].sort((a, b) => {
      if (a.pinned && !b.pinned) return -1;
      if (!a.pinned && b.pinned) return 1;
      return a.timestamp - b.timestamp;
    });
  }

  /**
   * Returns whether the memory bank has been loaded.
   */
  isLoaded(): boolean {
    return this._loaded;
  }

  /**
   * Returns the last n non-pinned items formatted as a markdown block for
   * injection into the system prompt. Returns "" when there are no items.
   * Pinned items are handled separately by getPinnedContext().
   */
  getRecentContext(n = 5): string {
    if (this.items.length === 0) return "";
    const recent = this.items.filter((m) => !m.pinned).slice(-n);
    if (recent.length === 0) return "";
    const lines = recent.map(
      (item) =>
        `- User asked: "${item.userQuery}" → "${item.assistantSummary}"`,
    );
    return `## Recent conversation history\n${lines.join("\n")}`;
  }

  /** Returns all pinned memories as a markdown block (always injected). */
  getPinnedContext(): string {
    const pinned = this.items.filter((m) => m.pinned);
    if (pinned.length === 0) return "";
    const lines = pinned.map((item) => `- ${item.assistantSummary}`);
    return `## Pinned project context\n${lines.join("\n")}`;
  }

  /**
   * Write the current items array to disk atomically (write to .tmp, then
   * rename). Chains persist calls to prevent concurrent writes corrupting
   * the .tmp file. Creates the directory if needed.
   */
  private _persistQueue: Promise<void> = Promise.resolve();

  private persist(): Promise<void> {
    this._persistQueue = this._persistQueue.then(() => this._doPersist());
    return this._persistQueue;
  }

  private async _doPersist(): Promise<void> {
    try {
      await this.assertSafeMemoryPath();
      await fs.mkdir(path.dirname(this.filePath), { recursive: true });
      const tmpPath = `${this.filePath}.tmp`;
      try {
        const tmpStat = await fs.lstat(tmpPath);
        if (tmpStat.isSymbolicLink()) {
          throw new Error(`Refusing to follow symlink temp file: ${tmpPath}`);
        }
      } catch (err) {
        if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
      }
      const handle = await fs.open(
        tmpPath,
        fsConstants.O_WRONLY |
          fsConstants.O_CREAT |
          fsConstants.O_TRUNC |
          O_NOFOLLOW,
        0o600,
      );
      try {
        await handle.writeFile(JSON.stringify(this.items, null, 2), "utf-8");
      } finally {
        await handle.close();
      }
      await fs.rename(tmpPath, this.filePath); // atomic on POSIX, near-atomic on Windows
    } catch (err) {
      console.warn("Champ MemoryBank: failed to persist memory.json:", err);
    }
  }
}
