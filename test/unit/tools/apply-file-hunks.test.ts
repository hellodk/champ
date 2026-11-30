import * as fsp from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { describe, it, expect, beforeEach, afterEach } from "vitest";
import { applyFileHunks } from "@/tools/apply-file-hunks";
import { StagedEdits } from "@/agent/staged-edits";
import type { ToolExecutionContext } from "@/tools/types";

describe("applyFileHunks", () => {
  let workspace: string;

  beforeEach(async () => {
    workspace = await fsp.mkdtemp(path.join(os.tmpdir(), "champ-hunks-"));
  });

  afterEach(async () => {
    await fsp.rm(workspace, { recursive: true, force: true });
  });

  function ctx(staged?: StagedEdits): ToolExecutionContext {
    return {
      workspaceRoot: workspace,
      abortSignal: new AbortController().signal,
      reportProgress: () => undefined,
      requestApproval: async () => true,
      stagedEdits: staged,
    };
  }

  it("rolls back when the second hunk does not match", async () => {
    const file = path.join(workspace, "a.txt");
    await fsp.writeFile(file, "one\ntwo\n", "utf8");
    const result = await applyFileHunks(
      [
        { path: "a.txt", old_content: "one", new_content: "ONE" },
        { path: "a.txt", old_content: "missing", new_content: "x" },
      ],
      ctx(),
      (abs) => fsp.readFile(abs, "utf-8"),
    );
    expect(result.ok).toBe(false);
    expect(await fsp.readFile(file, "utf8")).toBe("one\ntwo\n");
  });

  it("applies multiple hunks atomically to staging", async () => {
    const file = path.join(workspace, "b.txt");
    await fsp.writeFile(file, "alpha\nbeta\n", "utf8");
    const staged = new StagedEdits();
    const result = await applyFileHunks(
      [
        { path: "b.txt", old_content: "alpha", new_content: "ALPHA" },
        { path: "b.txt", old_content: "beta", new_content: "BETA" },
      ],
      ctx(staged),
      (abs) => fsp.readFile(abs, "utf-8"),
    );
    expect(result.ok).toBe(true);
    expect(staged.getCurrent(file)).toBe("ALPHA\nBETA\n");
    expect(await fsp.readFile(file, "utf8")).toBe("alpha\nbeta\n");
  });
});
