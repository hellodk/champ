/**
 * TDD: atomic file writes must never expose a partially written file.
 */
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { atomicWriteFile } from "@/utils/atomic-write";

describe("atomicWriteFile", () => {
  let dir: string;

  beforeEach(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-atomic-"));
  });

  afterEach(() => {
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("replaces the target in one rename", async () => {
    const target = path.join(dir, "target.txt");
    fs.writeFileSync(target, "old", "utf-8");

    await atomicWriteFile(target, "new");

    expect(fs.readFileSync(target, "utf-8")).toBe("new");
    expect(fs.readdirSync(dir)).toEqual(["target.txt"]);
  });

  it("leaves the original intact when the rename fails", async () => {
    const target = path.join(dir, "target.txt");
    fs.writeFileSync(target, "original", "utf-8");

    await expect(
      atomicWriteFile(target, "replacement", {
        rename: async () => {
          throw new Error("rename failed");
        },
      }),
    ).rejects.toThrow("rename failed");

    expect(fs.readFileSync(target, "utf-8")).toBe("original");
    expect(fs.readdirSync(dir)).toEqual(["target.txt"]);
  });
});
