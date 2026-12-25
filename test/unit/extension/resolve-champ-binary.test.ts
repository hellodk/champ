import { describe, expect, it } from "vitest";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
  hostTargetTriple,
  resolveChampBinary,
} from "@/extension/resolve-champ-binary";

describe("resolveChampBinary (E.1 / MR-2)", () => {
  it("prefers CHAMP_BIN when the file exists", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-bin-"));
    const bin = path.join(dir, "champ");
    fs.writeFileSync(bin, "#!/bin/sh\necho ok\n", "utf8");
    fs.chmodSync(bin, 0o755);
    const prev = process.env.CHAMP_BIN;
    process.env.CHAMP_BIN = bin;
    try {
      expect(resolveChampBinary("/unused/root")).toBe(bin);
    } finally {
      if (prev === undefined) delete process.env.CHAMP_BIN;
      else process.env.CHAMP_BIN = prev;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("prefers VSIX staged bin/champ-<triple> when present", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "champ-vsix-bin-"));
    const triple = hostTargetTriple();
    if (!triple) return;
    const windows = triple.endsWith("-msvc");
    const staged = path.join(
      root,
      "bin",
      windows ? `champ-${triple}.exe` : `champ-${triple}`,
    );
    fs.mkdirSync(path.dirname(staged), { recursive: true });
    fs.writeFileSync(staged, "#!/bin/sh\necho ok\n", "utf8");
    fs.chmodSync(staged, 0o755);
    const prev = process.env.CHAMP_BIN;
    delete process.env.CHAMP_BIN;
    try {
      expect(resolveChampBinary(root)).toBe(staged);
    } finally {
      if (prev === undefined) delete process.env.CHAMP_BIN;
      else process.env.CHAMP_BIN = prev;
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it("falls back to extension bin/ and cli-rs target paths", () => {
    const prev = process.env.CHAMP_BIN;
    delete process.env.CHAMP_BIN;
    const root = process.cwd();
    const release = path.join(root, "cli-rs", "target", "release", "champ");
    if (fs.existsSync(release)) {
      expect(resolveChampBinary(root)).toBe(release);
    } else {
      expect(resolveChampBinary(root)).toBeUndefined();
    }
    if (prev !== undefined) process.env.CHAMP_BIN = prev;
  });
});
