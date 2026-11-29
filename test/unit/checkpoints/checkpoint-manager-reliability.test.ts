/**
 * Focused reliability tests for CheckpointManager partial capture/reporting.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as fs from "fs/promises";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import {
  assertComplete,
  CheckpointManager,
} from "@/checkpoints/checkpoint-manager";
import { CheckpointStore } from "@/checkpoints/checkpoint-store";

const readFile = vscode.workspace.fs.readFile as ReturnType<typeof vi.fn>;
const writeFile = vscode.workspace.fs.writeFile as ReturnType<typeof vi.fn>;
const deleteFile = vscode.workspace.fs.delete as ReturnType<typeof vi.fn>;

describe("CheckpointManager — reliability results", () => {
  let tempDir: string;

  beforeEach(async () => {
    vi.clearAllMocks();
    readFile.mockResolvedValue(new TextEncoder().encode("content"));
    writeFile.mockResolvedValue(undefined);
    deleteFile.mockResolvedValue(undefined);
    tempDir = await fs.mkdtemp(
      path.join(os.tmpdir(), "checkpoint-reliability-"),
    );
  });

  afterEach(async () => {
    vi.restoreAllMocks();
    await fs.rm(tempDir, { recursive: true, force: true });
  });

  it("reports partial capture when a requested path cannot be resolved", async () => {
    const manager = new CheckpointManager("/test-workspace");
    const result = await manager.create("before edit", [
      "safe.ts",
      "../outside.ts",
    ]);

    expect(result.status).toBe("partial");
    expect(result.label).toBe("before edit");
    expect(result.snapshots).toHaveLength(1);
    expect(result.snapshots[0].filePath).toBe("safe.ts");
    expect(result.skippedPaths).toEqual([
      {
        filePath: "../outside.ts",
        reason: expect.stringMatching(/workspace/i),
      },
    ]);
  });

  it("reports partial capture when a file exceeds MAX_FILE_BYTES", async () => {
    const manager = new CheckpointManager("/test-workspace");
    readFile.mockResolvedValue({
      byteLength: 10 * 1024 * 1024 + 1,
    } as unknown as Uint8Array);

    const result = await manager.create("before edit", ["huge.bin"]);

    expect(result.status).toBe("partial");
    expect(result.snapshots).toHaveLength(0);
    expect(result.skippedPaths[0].reason).toMatch(/large|limit/i);
  });

  it("returns failed and does not commit the checkpoint when persistence fails", async () => {
    const manager = new CheckpointManager("/test-workspace", tempDir);
    await manager.waitForLoad();
    vi.spyOn(CheckpointStore.prototype, "save").mockRejectedValue(
      new Error("disk full"),
    );

    const result = await manager.create("before edit", ["safe.ts"]);

    expect(result.status).toBe("failed");
    expect(manager.list()).toHaveLength(0);
  });

  it("reports a failed restore write and keeps later checkpoints recoverable", async () => {
    const manager = new CheckpointManager("/test-workspace", tempDir);
    await manager.waitForLoad();
    const cp1 = await manager.create("first", ["a.ts"]);
    await manager.create("second", ["b.ts"]);
    writeFile.mockRejectedValueOnce(new Error("read-only file"));
    const deleteSpy = vi.spyOn(CheckpointStore.prototype, "delete");

    const result = await manager.restore(cp1.id);

    expect(result.status).toBe("partial");
    expect(result.failures).toHaveLength(1);
    expect(result.failures[0]).toMatchObject({
      filePath: "b.ts",
      operation: "write",
    });
    expect(manager.list().map((c) => c.id)).toHaveLength(2);
    expect(deleteSpy).not.toHaveBeenCalled();
  });

  it("assertComplete fails closed for partial, failed and unrestorable results", async () => {
    const manager = new CheckpointManager("/test-workspace");
    const complete = await manager.create("ok", ["safe.ts"]);
    expect(() => assertComplete(complete)).not.toThrow();

    readFile.mockResolvedValue({
      byteLength: 10 * 1024 * 1024 + 1,
    } as unknown as Uint8Array);
    const partial = await manager.create("partial", ["huge.bin"]);
    expect(() => assertComplete(partial)).toThrow(/partial|checkpoint/i);

    const failedManager = new CheckpointManager("/test-workspace", tempDir);
    await failedManager.waitForLoad();
    vi.spyOn(CheckpointStore.prototype, "save").mockRejectedValue(
      new Error("disk full"),
    );
    const failed = await failedManager.create("failed", ["safe.ts"]);
    expect(() => assertComplete(failed)).toThrow(/failed|checkpoint/i);

    readFile.mockResolvedValue(new TextEncoder().encode("content"));
    writeFile.mockResolvedValue(undefined);
    const cp = await manager.create("restore", ["safe.ts"]);
    writeFile.mockImplementation(async () => {
      throw new Error("denied");
    });
    const restoreResult = await manager.restore(cp.id);
    expect(() => assertComplete(restoreResult)).toThrow(/checkpoint/i);
  });
});
