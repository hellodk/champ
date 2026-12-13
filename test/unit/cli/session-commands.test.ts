import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCliSessionHandlers } from "@/cli/session-commands";
import { newSessionId } from "@/session/ids";
import { SessionLog } from "@/session/session-log";

describe("cli session-commands (#341)", () => {
  const dirs: string[] = [];

  afterEach(async () => {
    for (const dir of dirs) {
      await fs.promises.rm(dir, { recursive: true, force: true });
    }
    dirs.length = 0;
  });

  it("lists, renames, forks, resumes, and deletes sessions", async () => {
    const workspace = await fs.promises.mkdtemp(
      path.join(os.tmpdir(), "champ-cli-sessions-"),
    );
    dirs.push(workspace);

    const log = await SessionLog.create(workspace, {
      id: newSessionId(),
      model: "qwen2.5-coder",
      mode: "agent",
    });
    await log.appendMessages([
      { role: "user", content: "hello world" },
      { role: "assistant", content: "hi there" },
    ]);

    const setHistory = vi.fn();
    const setSessionLog = vi.fn();
    const handlers = createCliSessionHandlers({
      workspace,
      setHistory,
      setSessionLog,
    });

    const initial = await handlers.listSessions();
    expect(initial).toHaveLength(1);
    expect(initial[0].id).toBe(log.id);

    const renameMsg = await handlers.renameSession!(log.id, "Sprint Review");
    expect(renameMsg).toContain("Sprint Review");

    const forkMsg = await handlers.forkSession!(log.id, "Forked Review");
    const forkId = forkMsg.split(" ").pop()!;
    expect(forkId).not.toBe(log.id);

    const listed = await handlers.listSessions();
    expect(listed.some((s) => s.label === "Sprint Review")).toBe(true);
    expect(listed.some((s) => s.id === forkId && s.parentId === log.id)).toBe(
      true,
    );

    const resumed = await handlers.resumeSession!(forkId);
    expect(resumed.messages.length).toBeGreaterThanOrEqual(2);
    expect(setHistory).toHaveBeenCalledTimes(1);
    expect(setSessionLog).toHaveBeenCalledTimes(1);

    const delMsg = await handlers.deleteSession!(forkId);
    expect(delMsg).toContain(forkId);
  });
});
