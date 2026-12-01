/**
 * TeamRunStore: persists team run state to disk.
 *
 * Mirrors WorkflowStore: stores runs as JSON files in
 * .champ/team-runs/<runId>.json, auto-prunes to MAX_RUNS.
 */
import * as fs from "fs/promises";
import * as path from "path";
import type { TeamDefinition, TeamRunState } from "../agent/team-definition";

const MAX_RUNS = 50;

export interface TeamRunRecord {
  state: TeamRunState;
  savedAt: number;
}

/** Run ids are used as file names, so they must never contain path separators. */
const SAFE_RUN_ID = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;

export class TeamRunStore {
  private readonly dir: string;
  /** Serialise writes per run: TeamRunner emits many states without awaiting. */
  private readonly pendingWrites = new Map<string, Promise<unknown>>();

  constructor(workspaceRoot: string) {
    this.dir = path.join(workspaceRoot, ".champ", "team-runs");
  }

  private serialize<T>(key: string, work: () => Promise<T>): Promise<T> {
    const previous = this.pendingWrites.get(key) ?? Promise.resolve();
    const next = previous.then(work, work);
    const tail = next.then(
      () => undefined,
      () => undefined,
    );
    this.pendingWrites.set(key, tail);
    return next;
  }

  async save(state: TeamRunState): Promise<boolean> {
    if (!SAFE_RUN_ID.test(state.runId)) return false;
    return this.serialize(state.runId, async () => {
      try {
        await fs.mkdir(this.dir, { recursive: true });
        const record: TeamRunRecord = { state, savedAt: Date.now() };
        const file = path.join(this.dir, `${state.runId}.json`);
        // Write to a temporary file first: a reader must never observe a
        // half-written JSON state from a concurrent emit.
        const temp = `${file}.${process.pid}.tmp`;
        await fs.writeFile(temp, JSON.stringify(record, null, 2), "utf-8");
        await fs.rename(temp, file);
        await this.pruneIfNeeded();
        return true;
      } catch (error) {
        console.warn(
          `Champ TeamRunStore: failed to save run ${state.runId}:`,
          error,
        );
        return false;
      }
    });
  }

  async loadAll(): Promise<TeamRunRecord[]> {
    await Promise.all([...this.pendingWrites.values()]);
    let entries: string[];
    try {
      entries = await fs.readdir(this.dir);
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw err;
    }
    const records: TeamRunRecord[] = [];
    for (const file of entries) {
      if (!file.endsWith(".json")) continue;
      const filePath = path.join(this.dir, file);
      if (!path.resolve(filePath).startsWith(path.resolve(this.dir) + path.sep))
        continue;
      try {
        const content = await fs.readFile(filePath, "utf-8");
        records.push(JSON.parse(content) as TeamRunRecord);
      } catch {
        console.warn(`Champ TeamRunStore: skipping corrupt file ${file}`);
      }
    }
    return records.sort((a, b) => b.savedAt - a.savedAt);
  }

  async load(runId: string): Promise<TeamRunRecord | null> {
    if (!SAFE_RUN_ID.test(runId)) return null;
    await this.pendingWrites.get(runId);
    try {
      const filePath = path.join(this.dir, `${runId}.json`);
      if (!path.resolve(filePath).startsWith(path.resolve(this.dir) + path.sep))
        return null;
      const content = await fs.readFile(filePath, "utf-8");
      return JSON.parse(content) as TeamRunRecord;
    } catch {
      return null;
    }
  }

  private async pruneIfNeeded(): Promise<void> {
    try {
      const files = (await fs.readdir(this.dir)).filter((f) =>
        f.endsWith(".json"),
      );
      if (files.length <= MAX_RUNS) return;
      const records: Array<{ savedAt: number; file: string }> = [];
      for (const file of files) {
        try {
          const content = await fs.readFile(path.join(this.dir, file), "utf-8");
          const rec = JSON.parse(content) as TeamRunRecord;
          records.push({ savedAt: rec.savedAt, file });
        } catch {
          await fs.unlink(path.join(this.dir, file)).catch(() => {});
        }
      }
      records.sort((a, b) => a.savedAt - b.savedAt);
      for (let i = 0; i < records.length - MAX_RUNS; i++) {
        const runId = records[i].file.slice(0, -5); // strip .json
        await fs.unlink(path.join(this.dir, records[i].file)).catch(() => {});
        // Also delete checkpoint subdirectory if it exists
        await fs
          .rm(path.join(this.dir, runId), { recursive: true, force: true })
          .catch(() => {});
      }
    } catch {
      // Pruning failure is non-fatal
    }
  }
}

/**
 * Persist a failed TeamRunState when a background `runner.run()` promise rejects
 * after an async API trigger (e.g. POST /run-team) already returned 202.
 */
export async function persistRejectedTeamRun(
  store: TeamRunStore | undefined,
  params: {
    runId: string;
    team: TeamDefinition;
    userRequest: string;
    startTime: number;
    error: unknown;
  },
): Promise<TeamRunState> {
  const message =
    params.error instanceof Error ? params.error.message : String(params.error);
  const existing = await store?.load(params.runId).catch(() => null);
  const failedState: TeamRunState = existing?.state
    ? {
        ...existing.state,
        status: "failed",
        endTime: Date.now(),
        error: message,
      }
    : {
        runId: params.runId,
        teamName: params.team.name,
        userRequest: params.userRequest,
        status: "failed",
        agents: [],
        sharedMemorySnapshot: {},
        startTime: params.startTime,
        endTime: Date.now(),
        totalTokens: 0,
        filesChanged: [],
        mode: params.team.execution.mode,
        error: message,
      };
  await store?.save(failedState);
  return failedState;
}
