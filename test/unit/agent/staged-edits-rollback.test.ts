/**
 * Tests for StagedEdits atomic multi-file flush and rollback.
 */
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import * as fs from "fs";
import * as path from "path";
import * as os from "os";
import { StagedEdits } from "@/agent/staged-edits";

describe("StagedEdits atomic rollback", () => {
  let tempDir: string;
  let stagedEdits: StagedEdits;

  beforeEach(() => {
    tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "staged-edits-test-"));
    stagedEdits = new StagedEdits();
  });

  afterEach(() => {
    fs.rmSync(tempDir, { recursive: true, force: true });
  });

  it("flushes changes successfully when all writes succeed", async () => {
    const file1 = path.join(tempDir, "file1.txt");
    const file2 = path.join(tempDir, "file2.txt");
    fs.writeFileSync(file1, "original 1", "utf-8");
    fs.writeFileSync(file2, "original 2", "utf-8");

    stagedEdits.stage(file1, "original 1", "new 1", "file1.txt");
    stagedEdits.stage(file2, "original 2", "new 2", "file2.txt");

    const changes = await stagedEdits.flush();
    expect(changes).toHaveLength(2);
    expect(fs.readFileSync(file1, "utf-8")).toBe("new 1");
    expect(fs.readFileSync(file2, "utf-8")).toBe("new 2");
    expect(stagedEdits.size()).toBe(0);
  });

  it("rolls back previous files if an error occurs mid-flush", async () => {
    const file1 = path.join(tempDir, "file1.txt");
    const blockerDir = path.join(tempDir, "blocked_dir");
    // Make blockerDir a file so writing a child file inside it throws ENOTDIR
    fs.writeFileSync(blockerDir, "not a dir", "utf-8");
    const file2 = path.join(blockerDir, "file2.txt");

    fs.writeFileSync(file1, "original 1", "utf-8");

    stagedEdits.stage(file1, "original 1", "new 1", "file1.txt");
    stagedEdits.stage(file2, "original 2", "new 2", "blocked_dir/file2.txt");

    await expect(stagedEdits.flush()).rejects.toThrow();

    // file1 must be rolled back to original content
    expect(fs.readFileSync(file1, "utf-8")).toBe("original 1");
  });
});
