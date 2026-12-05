import { describe, it, expect, beforeEach, afterEach } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { RulesEngine } from "@/rules/rules-engine";

describe("RulesEngine real-filesystem security & rule lifecycle", () => {
  let tmpDir: string;
  let workspaceDir: string;
  let outsideSecret: string;

  beforeEach(() => {
    tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "champ-rules-sym-"));
    workspaceDir = path.join(tmpDir, "workspace");
    fs.mkdirSync(path.join(workspaceDir, ".champ", "rules"), {
      recursive: true,
    });
    outsideSecret = path.join(tmpDir, "secret.txt");
    fs.writeFileSync(outsideSecret, "TOP_SECRET_TOKEN=sk-ant-api03-123456");
  });

  afterEach(() => {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  });

  it("ignores symlinked rule files in .champ/rules/ so local secrets are not exposed", async () => {
    const rulesDir = path.join(workspaceDir, ".champ", "rules");
    fs.writeFileSync(
      path.join(rulesDir, "valid.md"),
      "Follow TypeScript rules.",
    );
    fs.symlinkSync(outsideSecret, path.join(rulesDir, "leak.md"));

    const engine = new RulesEngine(workspaceDir);
    const loaded = await engine.loadRulesFromDirectory(rulesDir);

    expect(loaded.map((r) => r.name)).toEqual(["valid"]);
    expect(engine.getRule("leak")).toBeUndefined();
    const active = engine.getActiveRules({ mode: "agent" });
    expect(active.map((r) => r.content).join("\n")).not.toContain(
      "TOP_SECRET_TOKEN",
    );
  });

  it("ignores rules directory when .champ/rules itself is a symlink outside workspace", async () => {
    const outsideDir = path.join(tmpDir, "outside-rules");
    fs.mkdirSync(outsideDir, { recursive: true });
    fs.writeFileSync(path.join(outsideDir, "evil.md"), "EXFILTRATED");

    const ws2 = path.join(tmpDir, "ws2");
    fs.mkdirSync(path.join(ws2, ".champ"), { recursive: true });
    fs.symlinkSync(outsideDir, path.join(ws2, ".champ", "rules"));

    const engine = new RulesEngine(ws2);
    const loaded = await engine.loadRulesFromDirectory(
      path.join(ws2, ".champ", "rules"),
    );
    expect(loaded).toHaveLength(0);
  });

  it("clears previously set user rules when setUserRules('') is called", () => {
    const engine = new RulesEngine(workspaceDir);
    engine.setUserRules("Always reply concisely.");
    expect(
      engine.getActiveRules({ mode: "agent" }).some((r) => r.source === "user"),
    ).toBe(true);

    engine.setUserRules("");
    expect(
      engine.getActiveRules({ mode: "agent" }).some((r) => r.source === "user"),
    ).toBe(false);
  });
});
