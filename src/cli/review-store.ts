/**
 * Persistent CLI review store for file edits made during a turn.
 *
 * The VS Code extension reviews edits in its diff overlay. The headless CLI
 * needs the same accept/reject workflow without a webview, so each completed
 * turn with edits is recorded under `<workspace>/.champ/reviews.json` and can
 * be inspected from `champ review` or the TUI Review screen.
 */
import * as crypto from "crypto";
import * as fs from "fs/promises";
import * as nodePath from "path";
import type { EditRecord } from "../agent/edit-review-tracker";
import { splitIntoHunks } from "../utils/diff-utils";

export type ReviewStatus = "pending" | "accepted" | "rejected" | "conflicting";

export interface ReviewEntry {
  id: string;
  createdAt: string;
  status: ReviewStatus;
  edits: EditRecord[];
  /** Hash of the applied content per path; guards against stale accept/reject. */
  baseHashes?: Record<string, string>;
  /** Durable per-file decision/conflict status. */
  fileStatuses?: Record<string, ReviewStatus>;
  /** Durable per-hunk accept/reject/conflict decisions keyed by file path then hunk index. */
  hunkDecisions?: Record<string, Record<number, ReviewStatus>>;
  /** Human-readable reason when a file is in conflicting state. */
  conflictReasons?: Record<string, string>;
  /** True when a stale entry was deliberately applied with --force. */
  forced?: boolean;
}

export interface ReviewApplyOptions {
  /** Allow applying even when the target file has changed since recording. */
  force?: boolean;
}

function hash(content: string): string {
  return crypto.createHash("sha256").update(content).digest("hex");
}

interface ReviewDocument {
  version: 1;
  entries: ReviewEntry[];
}

let counter = 0;
function nextId(): string {
  counter += 1;
  return `rev_${Date.now().toString(36)}_${counter}`;
}

export class CliReviewStore {
  private readonly file: string;

  constructor(private readonly workspace: string) {
    this.file = nodePath.join(workspace, ".champ", "reviews.json");
  }

  get path(): string {
    return this.file;
  }

  private async read(): Promise<ReviewDocument> {
    try {
      const text = await fs.readFile(this.file, "utf8");
      const parsed = JSON.parse(text) as ReviewDocument;
      if (parsed?.version === 1 && Array.isArray(parsed.entries)) return parsed;
    } catch {
      // Missing or corrupt store starts empty; never crash a turn over it.
    }
    return { version: 1, entries: [] };
  }

  private async write(doc: ReviewDocument): Promise<void> {
    await fs.mkdir(nodePath.dirname(this.file), { recursive: true });
    const temp = `${this.file}.${process.pid}.tmp`;
    await fs.writeFile(temp, `${JSON.stringify(doc, null, 2)}\n`, "utf8");
    await fs.rename(temp, this.file);
  }

  async list(): Promise<ReviewEntry[]> {
    return (await this.read()).entries;
  }

  async get(id: string): Promise<ReviewEntry | null> {
    return (await this.read()).entries.find((entry) => entry.id === id) ?? null;
  }

  /** Consume the tracker's pending edits and persist them as one review. */
  async recordFromTracker(tracker: {
    flush(): EditRecord[];
    reset(): void;
  }): Promise<ReviewEntry | null> {
    const edits = tracker.flush();
    tracker.reset();
    if (edits.length === 0) return null;
    const entry: ReviewEntry = {
      id: nextId(),
      createdAt: new Date().toISOString(),
      status: "pending",
      edits: edits.map((edit) => ({ ...edit })),
      baseHashes: Object.fromEntries(
        edits.map((edit) => [edit.path, hash(edit.newContent)]),
      ),
      fileStatuses: Object.fromEntries(
        edits.map((edit) => [edit.path, "pending" as ReviewStatus]),
      ),
      hunkDecisions: {},
    };
    const doc = await this.read();
    doc.entries.push(entry);
    // Keep the store bounded; accepted/rejected history is still useful, but
    // an unbounded JSON file would slow every turn down over time.
    doc.entries = doc.entries.slice(-200);
    await this.write(doc);
    return entry;
  }

  private async apply(
    id: string,
    status: "accepted" | "rejected",
    options: ReviewApplyOptions = {},
  ): Promise<ReviewEntry | null> {
    const doc = await this.read();
    const entry = doc.entries.find((item) => item.id === id);
    if (!entry) return null;

    entry.baseHashes ??= {};
    for (const edit of entry.edits) {
      const target = nodePath.resolve(this.workspace, edit.path);
      const relative = nodePath.relative(this.workspace, target);
      if (relative.startsWith("..") || nodePath.isAbsolute(relative)) continue;

      const expected = entry.baseHashes[edit.path] ?? hash(edit.newContent);
      let current: string | null = null;
      try {
        current = await fs.readFile(target, "utf8");
      } catch {
        current = null;
      }
      if (current === null || hash(current) !== expected) {
        if (!options.force) {
          const reason =
            current === null
              ? `file ${edit.path} no longer exists`
              : `the file changed after it was recorded`;
          entry.status = "conflicting";
          entry.fileStatuses ??= {};
          entry.fileStatuses[edit.path] = "conflicting";
          entry.conflictReasons ??= {};
          entry.conflictReasons[edit.path] = reason;
          await this.write(doc);
          throw new Error(
            `review "${id}" is stale for ${edit.path}: ${reason} (use --force to overwrite or dismiss to keep current file)`,
          );
        }
      }

      const content = status === "accepted" ? edit.newContent : edit.oldContent;
      await fs.mkdir(nodePath.dirname(target), { recursive: true });
      await fs.writeFile(target, content, "utf8");
      // Make a repeat of the same action idempotent.
      entry.baseHashes[edit.path] = hash(content);
      entry.fileStatuses ??= {};
      entry.fileStatuses[edit.path] = status;
      if (entry.conflictReasons) delete entry.conflictReasons[edit.path];
    }
    entry.status = status;
    entry.forced = options.force === true;
    await this.write(doc);
    return entry;
  }

  /** Inspect pending entries against disk without mutating files. */
  async detectConflicts(id: string): Promise<ReviewEntry | null> {
    const doc = await this.read();
    const entry = doc.entries.find((item) => item.id === id);
    if (!entry) return null;
    if (entry.status !== "pending" && entry.status !== "conflicting") {
      return entry;
    }

    entry.baseHashes ??= {};
    entry.fileStatuses ??= {};
    entry.conflictReasons ??= {};
    let anyConflict = false;

    for (const edit of entry.edits) {
      const target = nodePath.resolve(this.workspace, edit.path);
      const relative = nodePath.relative(this.workspace, target);
      if (relative.startsWith("..") || nodePath.isAbsolute(relative)) continue;

      const expected = entry.baseHashes[edit.path] ?? hash(edit.newContent);
      let current: string | null = null;
      try {
        current = await fs.readFile(target, "utf8");
      } catch {
        current = null;
      }
      if (current === null || hash(current) !== expected) {
        anyConflict = true;
        entry.fileStatuses[edit.path] = "conflicting";
        entry.conflictReasons[edit.path] =
          current === null
            ? "Underlying file was deleted after the agent produced this diff"
            : "Underlying file changed after the agent produced this diff";
      } else if (entry.fileStatuses[edit.path] === "conflicting") {
        entry.fileStatuses[edit.path] = "pending";
        delete entry.conflictReasons[edit.path];
      }
    }

    const nextStatus: ReviewStatus = anyConflict ? "conflicting" : "pending";
    if (entry.status !== nextStatus) {
      entry.status = nextStatus;
      await this.write(doc);
    }
    return entry;
  }

  /** Record a durable per-hunk decision for a file in a review entry. */
  async decideHunk(
    id: string,
    filePath: string,
    hunkIndex: number,
    decision: "accepted" | "rejected",
  ): Promise<ReviewEntry | null> {
    const doc = await this.read();
    const entry = doc.entries.find((item) => item.id === id);
    if (!entry) return null;
    const edit = entry.edits.find((e) => e.path === filePath);
    if (!edit) return null;

    entry.hunkDecisions ??= {};
    entry.hunkDecisions[filePath] ??= {};
    entry.hunkDecisions[filePath][hunkIndex] = decision;

    const totalHunks = splitIntoHunks(edit.oldContent, edit.newContent).length;
    const fileMap = entry.hunkDecisions[filePath];
    const allDecided =
      totalHunks > 0 &&
      Array.from({ length: totalHunks }, (_, idx) => fileMap[idx]).every(
        (d) => d === "accepted" || d === "rejected",
      );
    if (allDecided) {
      entry.fileStatuses ??= {};
      const allAccepted = Object.values(fileMap).every((d) => d === "accepted");
      entry.fileStatuses[filePath] = allAccepted ? "accepted" : "rejected";
    }
    await this.write(doc);
    return entry;
  }

  /** Explicit recovery: mark a conflicting review resolved without overwriting disk. */
  async dismiss(id: string): Promise<ReviewEntry | null> {
    const doc = await this.read();
    const entry = doc.entries.find((item) => item.id === id);
    if (!entry) return null;
    entry.status = "rejected";
    entry.fileStatuses ??= {};
    for (const edit of entry.edits) {
      entry.fileStatuses[edit.path] = "rejected";
    }
    entry.conflictReasons = {};
    await this.write(doc);
    return entry;
  }

  async accept(
    id: string,
    options?: ReviewApplyOptions,
  ): Promise<ReviewEntry | null> {
    return this.apply(id, "accepted", options);
  }

  async reject(
    id: string,
    options?: ReviewApplyOptions,
  ): Promise<ReviewEntry | null> {
    return this.apply(id, "rejected", options);
  }
}
