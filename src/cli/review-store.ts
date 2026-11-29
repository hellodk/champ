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

export type ReviewStatus = "pending" | "accepted" | "rejected";

export interface ReviewEntry {
  id: string;
  createdAt: string;
  status: ReviewStatus;
  edits: EditRecord[];
  /** Hash of the applied content per path; guards against stale accept/reject. */
  baseHashes?: Record<string, string>;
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
          throw new Error(
            `review "${id}" is stale for ${edit.path}: the file changed after it was recorded`,
          );
        }
      }

      const content = status === "accepted" ? edit.newContent : edit.oldContent;
      await fs.mkdir(nodePath.dirname(target), { recursive: true });
      await fs.writeFile(target, content, "utf8");
      // Make a repeat of the same action idempotent.
      entry.baseHashes[edit.path] = hash(content);
    }
    entry.status = status;
    entry.forced = options.force === true;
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
