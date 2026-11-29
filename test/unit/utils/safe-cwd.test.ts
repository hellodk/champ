/**
 * Tests for safeCwd — issue #240.
 *
 * The CLI must survive being launched from a directory that no longer exists;
 * process.cwd() throws ENOENT in that case, so callers need a fallback.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { safeCwd } from "@/utils/safe-cwd";

afterEach(() => {
  vi.restoreAllMocks();
});

function tempDir(): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), "champ-safe-cwd-"));
}

function throwingCwd(): void {
  vi.spyOn(process, "cwd").mockImplementation(() => {
    throw Object.assign(new Error("no such file or directory"), {
      code: "ENOENT",
    });
  });
}

describe("safeCwd", () => {
  it("returns the real current directory when available", () => {
    expect(safeCwd({})).toBe(process.cwd());
  });

  it("uses PWD when process.cwd() throws ENOENT", () => {
    const dir = tempDir();
    try {
      throwingCwd();
      expect(safeCwd({ PWD: dir })).toBe(dir);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("uses the home directory when cwd and PWD are both unusable", () => {
    throwingCwd();
    expect(safeCwd({ PWD: "/no/such/champ/directory" })).toBe(os.homedir());
  });
});
