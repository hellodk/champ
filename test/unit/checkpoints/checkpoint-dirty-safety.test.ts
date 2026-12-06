/**
 * Unit tests for checkpoint dirty-buffer and external-modification safety
 * in both CheckpointManager (VS Code) and CliCheckpointManager (headless CLI).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as fs from "fs/promises";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import { CheckpointManager } from "@/checkpoints/checkpoint-manager";
import { CliCheckpointManager } from "@/cli/checkpoint-manager";

const readFile = vscode.workspace.fs.readFile as ReturnType<typeof vi.fn>;
const writeFile = vscode.workspace.fs.writeFile as ReturnType<typeof vi.fn>;
const deleteFile = vscode.workspace.fs.delete as ReturnType<typeof vi.fn>;

describe("CheckpointManager dirty-buffer and hash safety", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    readFile.mockReset();
    (vscode.workspace as { textDocuments: unknown[] }).textDocuments = [];
    writeFile.mockResolvedValue(undefined);
    deleteFile.mockResolvedValue(undefined);
  });

  it("refuses restore when a target file has an unsaved dirty editor buffer", async () => {
    const content = new TextEncoder().encode("original");
    readFile.mockResolvedValue(content);

    const manager = new CheckpointManager("/test-workspace");
    const cp = await manager.create("before edit", ["src/main.ts"]);

    (vscode.workspace as { textDocuments: unknown[] }).textDocuments = [
      {
        uri: { fsPath: "/test-workspace/src/main.ts" },
        isDirty: true,
      },
    ];

    await expect(manager.restore(cp.id)).rejects.toThrow(
      /unsaved editor buffers.*src\/main\.ts/i,
    );
    expect(writeFile).not.toHaveBeenCalled();
    expect(manager.list()).toHaveLength(1);
  });

  it("allows restore with { force: true } even when a target file is dirty", async () => {
    const content = new TextEncoder().encode("original");
    readFile.mockResolvedValue(content);

    const manager = new CheckpointManager("/test-workspace");
    const cp = await manager.create("before edit", ["src/main.ts"]);

    (vscode.workspace as { textDocuments: unknown[] }).textDocuments = [
      {
        uri: { fsPath: "/test-workspace/src/main.ts" },
        isDirty: true,
      },
    ];

    const result = await manager.restore(cp.id, { force: true });
    expect(result.status).toBe("complete");
    expect(writeFile).toHaveBeenCalledWith(expect.anything(), content);
  });

  it("refuses restore when a target file was externally modified on disk", async () => {
    const original = new TextEncoder().encode("original");
    const agentEdit = new TextEncoder().encode("agent edit");
    const external = new TextEncoder().encode("externally modified");
    readFile
      .mockResolvedValueOnce(original)
      .mockResolvedValueOnce(agentEdit)
      .mockResolvedValueOnce(external);

    const manager = new CheckpointManager("/test-workspace");
    const cp = await manager.create("before edit", ["src/main.ts"]);
    await manager.recordPostCheckpointHashes(cp.id);

    await expect(manager.restore(cp.id)).rejects.toThrow(
      /externally modified on disk.*src\/main\.ts/i,
    );
    expect(writeFile).not.toHaveBeenCalled();
    expect(manager.list()).toHaveLength(1);
  });

  it("allows restore when disk matches recorded post-checkpoint hash, and refuses if modified afterward", async () => {
    const original = new TextEncoder().encode("original");
    const agentEdit = new TextEncoder().encode("agent edit");
    const userEdit = new TextEncoder().encode("user edit");

    readFile.mockResolvedValueOnce(original);
    const manager = new CheckpointManager("/test-workspace");
    const cp = await manager.create("before agent edit", ["src/main.ts"]);

    // Agent finishes edit; record post-checkpoint hash.
    readFile.mockResolvedValueOnce(agentEdit);
    await manager.recordPostCheckpointHashes(cp.id);

    // User edits the file afterward -> restore refuses without force.
    readFile.mockResolvedValueOnce(userEdit);
    await expect(manager.restore(cp.id)).rejects.toThrow(
      /externally modified on disk/i,
    );
    expect(writeFile).not.toHaveBeenCalled();

    // If disk still matches post-checkpoint hash -> restore succeeds without force.
    readFile.mockResolvedValueOnce(agentEdit);
    const result = await manager.restore(cp.id);
    expect(result.status).toBe("complete");
    expect(writeFile).toHaveBeenCalledWith(expect.anything(), original);
  });

  it("allows restore of externally modified file when { force: true } is passed", async () => {
    const original = new TextEncoder().encode("original");
    const agentEdit = new TextEncoder().encode("agent edit");
    readFile.mockResolvedValueOnce(original).mockResolvedValueOnce(agentEdit);

    const manager = new CheckpointManager("/test-workspace");
    const cp = await manager.create("before edit", ["src/main.ts"]);
    await manager.recordPostCheckpointHashes(cp.id);

    const result = await manager.restore(cp.id, { force: true });
    expect(result.status).toBe("complete");
    expect(writeFile).toHaveBeenCalledWith(expect.anything(), original);
  });
});

describe("CliCheckpointManager post-checkpoint hash safety", () => {
  let workspaceDir: string;
  let storageDir: string;

  beforeEach(async () => {
    workspaceDir = await fs.mkdtemp(path.join(os.tmpdir(), "cli-cp-ws-"));
    storageDir = await fs.mkdtemp(path.join(os.tmpdir(), "cli-cp-store-"));
  });

  afterEach(async () => {
    await fs.rm(workspaceDir, { recursive: true, force: true });
    await fs.rm(storageDir, { recursive: true, force: true });
  });

  it("refuses restore on externally modified file unless force: true is passed", async () => {
    const target = path.join(workspaceDir, "app.ts");
    await fs.writeFile(target, "v1", "utf-8");

    const manager = new CliCheckpointManager(workspaceDir, storageDir);
    const cp = await manager.create("before edit", ["app.ts"]);
    await fs.writeFile(target, "agent-v1.5", "utf-8");
    await manager.recordPostCheckpointHashes(cp.id);

    // Simulate external modification on disk
    await fs.writeFile(target, "external-v2", "utf-8");

    await expect(manager.restore(cp.id)).rejects.toThrow(
      /externally modified on disk.*app\.ts/i,
    );
    expect(await fs.readFile(target, "utf-8")).toBe("external-v2");

    await manager.restore(cp.id, { force: true });
    expect(await fs.readFile(target, "utf-8")).toBe("v1");
  });

  it("validates against recorded post-checkpoint hashes before restoring", async () => {
    const target = path.join(workspaceDir, "app.ts");
    await fs.writeFile(target, "v1", "utf-8");

    const manager = new CliCheckpointManager(workspaceDir, storageDir);
    const cp = await manager.create("before agent edit", ["app.ts"]);

    await fs.writeFile(target, "agent-v2", "utf-8");
    await manager.recordPostCheckpointHashes(cp.id);

    // Without further external edits, restore succeeds cleanly
    await manager.restore(cp.id);
    expect(await fs.readFile(target, "utf-8")).toBe("v1");
  });
});
