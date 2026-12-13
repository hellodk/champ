/** Durable, checksummed persistence for multi-agent team snapshots. */
import * as fs from "fs/promises";
import * as path from "path";
import { createHash, randomUUID } from "crypto";
import { assertSafeTeamId } from "./team-loader";
import { withSerialLock } from "./team-runtime-safety";
import type { SharedMemory } from "./shared-memory";

export interface CheckpointEnvelope {
  sequence: number;
  agentId: string;
  checksum: string;
  savedAt: string;
  snapshot: Record<string, unknown>;
}

interface CheckpointManifest {
  version: 1;
  nextSequence: number;
  entries: Array<{
    sequence: number;
    agentId: string;
    checksum: string;
    savedAt: string;
    file: string;
  }>;
}

/** Serialize manifest updates so parallel agents get distinct sequences. */
const checkpointLocks = new Map<string, Promise<unknown>>();

function withCheckpointLock<T>(key: string, fn: () => Promise<T>): Promise<T> {
  return withSerialLock(checkpointLocks, key, fn);
}

function snapshotChecksum(snapshot: Record<string, unknown>): string {
  const canonical: Record<string, unknown> = {};
  for (const key of Object.keys(snapshot).sort()) {
    canonical[key] = snapshot[key];
  }
  return createHash("sha256").update(JSON.stringify(canonical)).digest("hex");
}

/** Write via a temp file in the same directory, then rename into place. */
async function atomicWriteJson(
  filePath: string,
  value: unknown,
): Promise<void> {
  const tmpPath = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
  try {
    await fs.writeFile(tmpPath, JSON.stringify(value, null, 2), "utf-8");
    await fs.rename(tmpPath, filePath);
  } catch (err) {
    await fs.unlink(tmpPath).catch(() => {});
    throw err;
  }
}

async function readCheckpointManifest(
  dir: string,
): Promise<CheckpointManifest> {
  try {
    const parsed = JSON.parse(
      await fs.readFile(path.join(dir, "manifest.json"), "utf-8"),
    ) as Partial<CheckpointManifest>;
    if (
      parsed &&
      typeof parsed.nextSequence === "number" &&
      Array.isArray(parsed.entries)
    ) {
      return {
        version: 1,
        nextSequence: parsed.nextSequence,
        entries: parsed.entries,
      };
    }
  } catch {
    // No usable manifest yet — infer from any existing checkpoint files.
  }
  let highest = 0;
  try {
    for (const file of await fs.readdir(dir)) {
      if (!file.startsWith("checkpoint-") || !file.endsWith(".json")) continue;
      try {
        const parsed = JSON.parse(
          await fs.readFile(path.join(dir, file), "utf-8"),
        ) as Partial<CheckpointEnvelope>;
        if (typeof parsed?.sequence === "number") {
          highest = Math.max(highest, parsed.sequence);
        }
      } catch {
        // Ignore unreadable files here; resumeFromCheckpoint validates them.
      }
    }
  } catch {
    // Directory may not exist yet.
  }
  return { version: 1, nextSequence: highest + 1, entries: [] };
}

async function writeCheckpoint(
  workspaceRoot: string,
  runId: string,
  agentId: string,
  memory: SharedMemory,
): Promise<void> {
  assertSafeTeamId(runId, "run ID");
  assertSafeTeamId(agentId, "agent ID");
  const dir = path.join(workspaceRoot, ".champ", "team-runs", runId);
  const checkpointPath = path.join(dir, `checkpoint-${agentId}.json`);
  const resolvedDir = path.resolve(dir);
  const resolvedCheckpoint = path.resolve(checkpointPath);
  if (
    resolvedCheckpoint !==
    path.join(resolvedDir, path.basename(resolvedCheckpoint))
  ) {
    throw new Error(`Unsafe checkpoint path for agent "${agentId}"`);
  }
  const snapshot: Record<string, unknown> = {};
  for (const key of memory.keys()) {
    snapshot[key] = memory.get(key);
  }

  try {
    await withCheckpointLock(dir, async () => {
      await fs.mkdir(dir, { recursive: true });
      const manifest = await readCheckpointManifest(dir);
      const sequence = manifest.nextSequence;
      const savedAt = new Date().toISOString();
      const envelope: CheckpointEnvelope = {
        sequence,
        agentId,
        checksum: snapshotChecksum(snapshot),
        savedAt,
        snapshot,
      };
      const checkpointFile = path.basename(checkpointPath);
      await atomicWriteJson(checkpointPath, envelope);

      // The manifest is the per-run journal: newest entry per agent wins.
      manifest.entries = [
        ...manifest.entries.filter((entry) => entry.agentId !== agentId),
        {
          sequence,
          agentId,
          checksum: envelope.checksum,
          savedAt,
          file: checkpointFile,
        },
      ];
      manifest.nextSequence = sequence + 1;
      await atomicWriteJson(path.join(dir, "manifest.json"), manifest);
    });
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    throw new Error(
      `Failed to persist checkpoint for agent "${agentId}": ${message}`,
    );
  }
}

export { snapshotChecksum };
export async function writeTeamCheckpoint(
  workspaceRoot: string,
  runId: string,
  agentId: string,
  memory: SharedMemory,
): Promise<void> {
  await writeCheckpoint(workspaceRoot, runId, agentId, memory);
}
