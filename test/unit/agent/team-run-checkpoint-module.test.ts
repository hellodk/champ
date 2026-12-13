import { describe, expect, it } from "vitest";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { SharedMemory } from "../../../src/agent/shared-memory";
import { snapshotChecksum, writeTeamCheckpoint } from "../../../src/agent/team-run-checkpoints";

describe("team-run checkpoint extraction (#341)", () => {
  it("writes a checksummed snapshot and advances the per-run manifest", async () => {
    const workspace = await mkdtemp(path.join(os.tmpdir(), "champ-checkpoint-"));
    try {
      const memory = new SharedMemory();
      memory.set("answer", 42);
      memory.set("nested", { stable: true });
      await writeTeamCheckpoint(workspace, "run-1", "agent-a", memory);

      const runDir = path.join(workspace, ".champ", "team-runs", "run-1");
      const envelope = JSON.parse(await readFile(path.join(runDir, "checkpoint-agent-a.json"), "utf8")) as {
        sequence: number; agentId: string; checksum: string; snapshot: Record<string, unknown>;
      };
      const manifest = JSON.parse(await readFile(path.join(runDir, "manifest.json"), "utf8")) as {
        nextSequence: number; entries: Array<{ sequence: number; agentId: string; checksum: string; file: string }>;
      };

      expect(envelope).toMatchObject({ sequence: 1, agentId: "agent-a", snapshot: { answer: 42, nested: { stable: true } } });
      expect(envelope.checksum).toBe(snapshotChecksum(envelope.snapshot));
      expect(manifest).toMatchObject({ nextSequence: 2, entries: [{ sequence: 1, agentId: "agent-a", checksum: envelope.checksum, file: "checkpoint-agent-a.json" }] });
    } finally {
      await rm(workspace, { recursive: true, force: true });
    }
  });

  it("rejects unsafe run and agent identifiers before writing", async () => {
    const workspace = await mkdtemp(path.join(os.tmpdir(), "champ-checkpoint-"));
    try {
      await expect(writeTeamCheckpoint(workspace, "../escape", "agent-a", new SharedMemory())).rejects.toThrow(/run ID/i);
      await expect(writeTeamCheckpoint(workspace, "run-1", "../escape", new SharedMemory())).rejects.toThrow(/agent ID/i);
    } finally {
      await rm(workspace, { recursive: true, force: true });
    }
  });
});
