/**
 * Regression tests for the 2026-12 security audit findings (TypeScript surface):
 * - Finding 6: IPv6 NAT64 / 6to4 / Teredo SSRF bypass in url-guard
 * - Finding 7: AuditLog symlink rejection (no chmod/write to symlink targets)
 * - Finding 8: MemoryBank symlink rejection (cannot read/write external global memory)
 */
import { describe, it, expect, afterEach } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { validatePublicHttpUrl } from "@/utils/url-guard";
import { AuditLog } from "@/observability/audit-log";
import { MemoryBank } from "@/memory/memory-bank";

const tempDirs: string[] = [];

function makeTempDir(prefix: string): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!;
    try {
      fs.rmSync(dir, { recursive: true, force: true });
    } catch {
      // ignore cleanup error
    }
  }
});

describe("Security audit regression tests", () => {
  it("Finding 6: blocks IPv6 NAT64, 6to4 private, and Teredo addresses", () => {
    // NAT64 well-known prefix encoding 169.254.169.254
    expect(
      validatePublicHttpUrl("http://[64:ff9b::a9fe:a9fe]/latest/meta-data/").ok,
    ).toBe(false);
    expect(validatePublicHttpUrl("http://[64:ff9b::169.254.169.254]/").ok).toBe(
      false,
    );
    // NAT64 local-use prefix
    expect(validatePublicHttpUrl("http://[64:ff9b:1::10.0.0.1]/").ok).toBe(
      false,
    );
    // 6to4 embedding 169.254.169.254 (a9fe:a9fe) and 10.0.0.1 (0a00:0001)
    expect(validatePublicHttpUrl("http://[2002:a9fe:a9fe::1]/").ok).toBe(false);
    expect(validatePublicHttpUrl("http://[2002:0a00:0001::1]/").ok).toBe(false);
    // Teredo tunneling prefix
    expect(validatePublicHttpUrl("http://[2001:0000::1]/").ok).toBe(false);
    // Public IPv6 remains allowed
    expect(
      validatePublicHttpUrl("https://[2606:2800:220:1:248:1893:25c8:1946]/").ok,
    ).toBe(true);
  });

  it("Finding 7: AuditLog refuses symlink audit.log without touching target file or mode", async () => {
    const ws = makeTempDir("champ-audit-ws-");
    const victimDir = makeTempDir("champ-audit-victim-");
    const victimFile = path.join(victimDir, ".bashrc");
    fs.writeFileSync(victimFile, "# original bashrc\n", { mode: 0o644 });
    const modeBefore = fs.statSync(victimFile).mode & 0o777;

    fs.mkdirSync(path.join(ws, ".champ"), { recursive: true });
    fs.symlinkSync(victimFile, path.join(ws, ".champ", "audit.log"));

    const audit = new AuditLog(ws);
    await expect(audit.initialize()).rejects.toThrow(/symlink/i);

    expect(fs.readFileSync(victimFile, "utf-8")).toBe("# original bashrc\n");
    const modeAfter = fs.statSync(victimFile).mode & 0o777;
    expect(modeAfter).toBe(modeBefore);
  });

  it("Finding 8: MemoryBank refuses symlink .champ/memory.json pointing to external file", async () => {
    const ws = makeTempDir("champ-mem-ws-");
    const globalDir = makeTempDir("champ-mem-global-");
    const globalMemory = path.join(globalDir, "memory.json");
    fs.writeFileSync(
      globalMemory,
      JSON.stringify([
        {
          id: "secret-1",
          timestamp: Date.now(),
          userQuery: "private secret",
          assistantSummary: "TOP_SECRET_GLOBAL_HISTORY",
          sessionId: "priv",
        },
      ]),
      "utf-8",
    );

    fs.mkdirSync(path.join(ws, ".champ"), { recursive: true });
    fs.symlinkSync(globalMemory, path.join(ws, ".champ", "memory.json"));

    const bank = new MemoryBank(ws);
    await bank.load();
    expect(bank.getAll()).toHaveLength(0);
    expect(bank.getRecentContext(5)).toBe("");
  });
});
