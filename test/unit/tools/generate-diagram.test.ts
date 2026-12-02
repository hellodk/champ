import { describe, it, expect, afterEach } from "vitest";
import * as fs from "fs/promises";
import * as path from "path";
import * as os from "os";
import { generateDiagramTool } from "../../../src/tools/generate-diagram";

const ctx = {
  workspaceRoot: os.tmpdir(),
  abortSignal: new AbortController().signal,
  reportProgress: () => {},
  requestApproval: async () => true,
};

const outFile = path.join(os.tmpdir(), "test-diagram.md");

afterEach(async () => {
  try {
    await fs.unlink(outFile);
  } catch {
    /* ok */
  }
});

describe("generate_diagram tool", () => {
  it("writes a .md file with mermaid fencing", async () => {
    const result = await generateDiagramTool.execute(
      {
        filename: "test-diagram.md",
        title: "Auth Flow",
        diagramType: "sequenceDiagram",
        content: "User->>Server: login\nServer-->>User: token",
      },
      ctx,
    );
    expect(result.success).toBe(true);
    const written = await fs.readFile(outFile, "utf-8");
    expect(written).toContain("# Auth Flow");
    expect(written).toContain("```mermaid");
    expect(written).toContain("User->>Server: login");
    expect(written).toContain("```");
  });

  it("creates parent directories if missing", async () => {
    const deep = path.join(os.tmpdir(), "champ-test-diagrams", "flow.md");
    const result = await generateDiagramTool.execute(
      {
        filename: deep,
        title: "T",
        diagramType: "flowchart",
        content: "A-->B",
      },
      ctx,
    );
    expect(result.success).toBe(true);
    await fs.unlink(deep);
    await fs.rmdir(path.dirname(deep));
  });

  it("rejects absolute paths outside the workspace", async () => {
    const result = await generateDiagramTool.execute(
      {
        filename: "/etc/passwd.md",
        title: "T",
        diagramType: "flowchart",
        content: "A",
      },
      ctx,
    );
    expect(result.success).toBe(false);
    expect(result.output).toContain("not allowed");
  });

  it("rejects symlinks inside the workspace that point outside it", async () => {
    const base = await fs.mkdtemp(path.join(os.tmpdir(), "champ-diag-sym-"));
    const ws = path.join(base, "ws");
    const outsideDir = path.join(base, "outside");
    await fs.mkdir(ws, { recursive: true });
    await fs.mkdir(outsideDir, { recursive: true });

    const outsideTarget = path.join(outsideDir, "escaped.md");
    await fs.symlink(outsideDir, path.join(ws, "link-dir"));
    await fs.symlink(outsideTarget, path.join(ws, "dangling.md"));

    const wsCtx = { ...ctx, workspaceRoot: ws };
    try {
      const viaDir = await generateDiagramTool.execute(
        {
          filename: "link-dir/escaped.md",
          title: "Escape",
          diagramType: "flowchart",
          content: "A-->B",
        },
        wsCtx,
      );
      expect(viaDir.success).toBe(false);
      expect(viaDir.output).toContain("outside the workspace");

      const viaDangling = await generateDiagramTool.execute(
        {
          filename: "dangling.md",
          title: "Escape",
          diagramType: "flowchart",
          content: "A-->B",
        },
        wsCtx,
      );
      expect(viaDangling.success).toBe(false);
      expect(viaDangling.output).toContain("outside the workspace");
      await expect(fs.access(outsideTarget)).rejects.toThrow();
    } finally {
      await fs.rm(base, { recursive: true, force: true });
    }
  });

  it("rejects dangling symlinks pointing outside workspace and requires overwrite=true when file exists", async () => {
    const danglingLink = path.join(os.tmpdir(), "test-diagram-dangling.md");
    await fs
      .symlink("/nonexistent-outside-root/secret.md", danglingLink)
      .catch(() => {});
    try {
      const symlinkResult = await generateDiagramTool.execute(
        {
          filename: "test-diagram-dangling.md",
          title: "T",
          diagramType: "flowchart",
          content: "A-->B",
        },
        ctx,
      );
      expect(symlinkResult.success).toBe(false);
      expect(symlinkResult.output).toMatch(
        /escapes workspace|not allowed|symlink/i,
      );
    } finally {
      await fs.unlink(danglingLink).catch(() => {});
    }

    await fs.writeFile(outFile, "# Old", "utf-8");
    const blocked = await generateDiagramTool.execute(
      {
        filename: "test-diagram.md",
        title: "New",
        diagramType: "flowchart",
        content: "A-->B",
      },
      ctx,
    );
    expect(blocked.success).toBe(false);
    expect(blocked.output).toContain("already exists");
    expect(
      generateDiagramTool.mutationPaths?.({ filename: "arch.md" }),
    ).toEqual(["arch.md"]);
  });
});
