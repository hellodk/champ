import { describe, it, expect, afterEach } from "vitest";
import * as fs from "fs/promises";
import * as path from "path";
import * as os from "os";
import { generateDocTool } from "../../../src/tools/generate-doc";

const ctx = {
  workspaceRoot: os.tmpdir(),
  abortSignal: new AbortController().signal,
  reportProgress: () => {},
  requestApproval: async () => true,
};

const outFile = path.join(os.tmpdir(), "test-arch.md");

afterEach(async () => {
  try {
    await fs.unlink(outFile);
  } catch {
    /* ok */
  }
});

describe("generate_doc tool", () => {
  it("writes a markdown file with type annotation header", async () => {
    const result = await generateDocTool.execute(
      {
        filename: "test-arch.md",
        docType: "architecture",
        content: "# My System\n\nThis is the architecture.",
      },
      ctx,
    );
    expect(result.success).toBe(true);
    const written = await fs.readFile(outFile, "utf-8");
    expect(written).toContain("type: architecture");
    expect(written).toContain("# My System");
  });

  it("creates parent directories", async () => {
    const deep = path.join(os.tmpdir(), "champ-docs", "spec.md");
    const result = await generateDocTool.execute(
      { filename: deep, docType: "technical", content: "# Spec" },
      ctx,
    );
    expect(result.success).toBe(true);
    await fs.unlink(deep);
    await fs.rmdir(path.dirname(deep));
  });

  it("rejects paths outside workspace", async () => {
    const result = await generateDocTool.execute(
      { filename: "/etc/shadow.md", docType: "architecture", content: "x" },
      ctx,
    );
    expect(result.success).toBe(false);
    expect(result.output).toContain("not allowed");
  });

  it("refuses to overwrite an existing file unless overwrite=true", async () => {
    const existing = path.join(os.tmpdir(), "test-doc-existing.md");
    await fs.writeFile(existing, "original content", "utf-8");
    try {
      const rejected = await generateDocTool.execute(
        {
          filename: "test-doc-existing.md",
          docType: "architecture",
          content: "replacement",
        },
        ctx,
      );
      expect(rejected.success).toBe(false);
      expect(rejected.output).toContain("already exists");
      expect(await fs.readFile(existing, "utf-8")).toBe("original content");

      const allowed = await generateDocTool.execute(
        {
          filename: "test-doc-existing.md",
          docType: "architecture",
          content: "replacement",
          overwrite: true,
        },
        ctx,
      );
      expect(allowed.success).toBe(true);
      expect(await fs.readFile(existing, "utf-8")).toContain("replacement");
    } finally {
      await fs.unlink(existing).catch(() => {});
    }
  });

  it("rejects symlinks pointing outside workspace and routes staged edits when available", async () => {
    const linkPath = path.join(os.tmpdir(), "test-doc-symlink.md");
    await fs.symlink("/etc/passwd", linkPath).catch(() => {});
    try {
      const res = await generateDocTool.execute(
        {
          filename: "test-doc-symlink.md",
          docType: "architecture",
          content: "x",
        },
        ctx,
      );
      expect(res.success).toBe(false);
      expect(res.output).toMatch(/escapes workspace|not allowed|symlink/i);
    } finally {
      await fs.unlink(linkPath).catch(() => {});
    }

    let stagedPath = "";
    const stagedResult = await generateDocTool.execute(
      {
        filename: "test-doc-staged.md",
        docType: "architecture",
        content: "staged body",
      },
      {
        ...ctx,
        stagedEdits: {
          stageCreate: async (p: string) => {
            stagedPath = p;
          },
          stageEdit: async () => {},
          stageDelete: async () => {},
        } as any,
      },
    );
    expect(stagedResult.success).toBe(true);
    expect(stagedPath).toContain("test-doc-staged.md");
    expect(generateDocTool.mutationPaths?.({ filename: "a.md" })).toEqual([
      "a.md",
    ]);
    expect(
      generateDocTool.getPreview?.({ filename: "a.md", overwrite: false })
        ?.label,
    ).toContain("a.md");
  });
});
