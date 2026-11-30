/**
 * TDD for P1-4: create_file, edit_file and delete_file must form one staged
 * mutation transaction, with original-state verification at flush time.
 */
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import { StagedEdits } from "@/agent/staged-edits";
import { createFileTool } from "@/tools/create-file";
import { editFileTool } from "@/tools/edit-file";
import { deleteFileTool } from "@/tools/delete-file";
import type { ToolExecutionContext } from "@/tools/types";

describe("P1-4 staged mutation transaction", () => {
  let tempDir: string;
  let staged: StagedEdits;
  let context: ToolExecutionContext;

  beforeEach(() => {
    tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-txn-"));
    staged = new StagedEdits();
    context = {
      workspaceRoot: tempDir,
      abortSignal: new AbortController().signal,
      reportProgress: vi.fn(),
      requestApproval: vi.fn().mockResolvedValue(true),
      stagedEdits: staged,
    };
    // Force edit_file's disk fallback so tests operate on the real temp files.
    (
      vscode.workspace.openTextDocument as ReturnType<typeof vi.fn>
    ).mockRejectedValue(new Error("no document model in unit tests"));
    (
      vscode.workspace.fs.writeFile as ReturnType<typeof vi.fn>
    ).mockResolvedValue(undefined);
    (vscode.workspace.fs.delete as ReturnType<typeof vi.fn>).mockResolvedValue(
      undefined,
    );
  });

  afterEach(() => {
    fs.rmSync(tempDir, { recursive: true, force: true });
    vi.clearAllMocks();
  });

  it("edit then delete of the same file stages one delete and applies it at flush", async () => {
    const abs = path.join(tempDir, "a.txt");
    fs.writeFileSync(abs, "original\n", "utf-8");

    const edited = await editFileTool.execute(
      { path: "a.txt", old_content: "original", new_content: "staged" },
      context,
    );
    expect(edited.success).toBe(true);
    expect(fs.readFileSync(abs, "utf-8")).toBe("original\n");

    const deleted = await deleteFileTool.execute({ path: "a.txt" }, context);
    expect(deleted.success).toBe(true);
    expect(fs.existsSync(abs)).toBe(true);
    expect(vscode.workspace.fs.delete).not.toHaveBeenCalled();

    const changes = await staged.flush();
    expect(fs.existsSync(abs)).toBe(false);
    expect(changes).toHaveLength(1);
    expect(changes[0].oldContent).toBe("original\n");
    expect(changes[0].newContent).toBe("");
    expect(staged.size()).toBe(0);
  });

  it("create_file stages creation and delete_file stages deletion instead of touching disk", async () => {
    const created = await createFileTool.execute(
      { path: "nested/new.txt", content: "new\n" },
      context,
    );
    expect(created.success).toBe(true);
    const abs = path.join(tempDir, "nested", "new.txt");
    expect(fs.existsSync(abs)).toBe(false);
    expect(vscode.workspace.fs.writeFile).not.toHaveBeenCalled();
    expect(staged.getCurrent(abs)).toBe("new\n");

    const changes = await staged.flush();
    expect(fs.readFileSync(abs, "utf-8")).toBe("new\n");
    expect(changes).toHaveLength(1);

    const deleted = await deleteFileTool.execute(
      { path: "nested/new.txt" },
      context,
    );
    expect(deleted.success).toBe(true);
    expect(fs.existsSync(abs)).toBe(true);
    expect(vscode.workspace.fs.delete).not.toHaveBeenCalled();
    await staged.flush();
    expect(fs.existsSync(abs)).toBe(false);
  });

  it("create then delete in the same turn is a net-zero transaction", async () => {
    expect(
      (
        await createFileTool.execute(
          { path: "temp.txt", content: "ephemeral" },
          context,
        )
      ).success,
    ).toBe(true);
    expect(
      (await deleteFileTool.execute({ path: "temp.txt" }, context)).success,
    ).toBe(true);

    const changes = await staged.flush();
    expect(changes).toEqual([]);
    expect(fs.existsSync(path.join(tempDir, "temp.txt"))).toBe(false);
    expect(vscode.workspace.fs.writeFile).not.toHaveBeenCalled();
    expect(vscode.workspace.fs.delete).not.toHaveBeenCalled();
  });

  it("a concurrent human edit blocks the whole batch and applies nothing", async () => {
    const a = path.join(tempDir, "a.txt");
    const b = path.join(tempDir, "b.txt");
    fs.writeFileSync(a, "original a", "utf-8");
    fs.writeFileSync(b, "original b", "utf-8");

    expect(
      (
        await editFileTool.execute(
          { path: "a.txt", old_content: "original a", new_content: "agent a" },
          context,
        )
      ).success,
    ).toBe(true);
    expect(
      (
        await editFileTool.execute(
          { path: "b.txt", old_content: "original b", new_content: "agent b" },
          context,
        )
      ).success,
    ).toBe(true);

    fs.writeFileSync(b, "human edit", "utf-8");

    await expect(staged.flush()).rejects.toThrow(/changed on disk|concurrent/i);
    expect(fs.readFileSync(a, "utf-8")).toBe("original a");
    expect(fs.readFileSync(b, "utf-8")).toBe("human edit");
    expect(staged.size()).toBe(2);
  });

  it("cancellation discards staged edits without writing anything", async () => {
    const a = path.join(tempDir, "a.txt");
    fs.writeFileSync(a, "original", "utf-8");
    await editFileTool.execute(
      { path: "a.txt", old_content: "original", new_content: "agent" },
      context,
    );
    await createFileTool.execute({ path: "new.txt", content: "new" }, context);

    const controller = new AbortController();
    controller.abort();
    const changes = await staged.flush(controller.signal);

    expect(changes).toEqual([]);
    expect(staged.size()).toBe(0);
    expect(fs.readFileSync(a, "utf-8")).toBe("original");
    expect(fs.existsSync(path.join(tempDir, "new.txt"))).toBe(false);
    expect(vscode.workspace.fs.writeFile).not.toHaveBeenCalled();
    expect(vscode.workspace.fs.delete).not.toHaveBeenCalled();
  });
});
