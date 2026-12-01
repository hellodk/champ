/**
 * TDD: Tests for ToolRegistry.
 * Validates tool registration, retrieval, execution, and approval flow.
 */
import { describe, it, expect, beforeEach } from "vitest";
import { ToolRegistry } from "@/tools/registry";
import type { Tool, ToolResult, ToolExecutionContext } from "@/tools/types";

function createMockTool(name: string, requiresApproval = false): Tool {
  return {
    name,
    description: `Mock tool: ${name}`,
    parameters: {
      type: "object" as const,
      properties: { input: { type: "string", description: "Input" } },
      required: ["input"],
    },
    requiresApproval,
    execute: vi.fn().mockResolvedValue({
      success: true,
      output: `Executed ${name}`,
    }),
  };
}

function createMockContext(approvalResponse = true): ToolExecutionContext {
  return {
    workspaceRoot: "/test-workspace",
    abortSignal: new AbortController().signal,
    reportProgress: vi.fn(),
    requestApproval: vi.fn().mockResolvedValue(approvalResponse),
  };
}

describe("ToolRegistry", () => {
  let registry: ToolRegistry;

  beforeEach(() => {
    registry = new ToolRegistry();
  });

  it("should register a tool", () => {
    const tool = createMockTool("read_file");
    registry.register(tool);
    expect(registry.get("read_file")).toBe(tool);
  });

  it("should return undefined for unregistered tool", () => {
    expect(registry.get("nonexistent")).toBeUndefined();
  });

  it("should list all registered tools", () => {
    registry.register(createMockTool("read_file"));
    registry.register(createMockTool("edit_file"));
    registry.register(createMockTool("grep_search"));

    const tools = registry.getAll();
    expect(tools).toHaveLength(3);
  });

  it("should return tool definitions for LLM", () => {
    registry.register(createMockTool("read_file"));
    const defs = registry.getDefinitions();
    expect(defs).toHaveLength(1);
    expect(defs[0].name).toBe("read_file");
    expect(defs[0].parameters).toBeDefined();
  });

  it("should execute a tool by name", async () => {
    const tool = createMockTool("read_file");
    registry.register(tool);
    const ctx = createMockContext();

    const result = await registry.execute("read_file", { input: "test" }, ctx);
    expect(result.success).toBe(true);
    expect(tool.execute).toHaveBeenCalledWith({ input: "test" }, ctx);
  });

  it("should return failure for unknown tool", async () => {
    const ctx = createMockContext();
    const result = await registry.execute("unknown", {}, ctx);
    expect(result.success).toBe(false);
    expect(result.output).toContain("Unknown tool");
  });

  it("should request approval for tools that require it", async () => {
    const tool = createMockTool("run_terminal_cmd", true);
    registry.register(tool);
    const ctx = createMockContext(true);

    await registry.execute("run_terminal_cmd", { input: "ls" }, ctx);
    expect(ctx.requestApproval).toHaveBeenCalled();
    expect(tool.execute).toHaveBeenCalled();
  });

  it("should not execute tool when approval is denied", async () => {
    const tool = createMockTool("delete_file", true);
    registry.register(tool);
    const ctx = createMockContext(false); // denied

    const result = await registry.execute(
      "delete_file",
      { input: "test.ts" },
      ctx,
    );
    expect(result.success).toBe(false);
    expect(result.output).toContain("denied");
    expect(tool.execute).not.toHaveBeenCalled();
  });

  it("should skip approval for tools that do not require it", async () => {
    const tool = createMockTool("read_file", false);
    registry.register(tool);
    const ctx = createMockContext();

    await registry.execute("read_file", { input: "test" }, ctx);
    expect(ctx.requestApproval).not.toHaveBeenCalled();
    expect(tool.execute).toHaveBeenCalled();
  });

  it("should unregister a tool", () => {
    registry.register(createMockTool("read_file"));
    registry.unregister("read_file");
    expect(registry.get("read_file")).toBeUndefined();
  });

  describe("middleware pipeline", () => {
    it("scoped registries keep middleware pipeline", async () => {
      const tool = createMockTool("read_file", false);
      const blocked = createMockTool("edit_file", false);
      registry.register(tool);
      registry.register(blocked);
      const ctx = createMockContext();
      const seen: string[] = [];
      registry.use(async (midCtx, next) => {
        seen.push(midCtx.toolName);
        return next();
      });

      const scoped = registry.scoped(["read_file"]);
      expect(scoped.get("read_file")).toBeDefined();
      expect(scoped.get("edit_file")).toBeUndefined();
      expect(scoped.getMiddlewares()).toHaveLength(1);

      const res = await scoped.execute("read_file", { input: "hello" }, ctx);
      expect(res.success).toBe(true);
      expect(seen).toEqual(["read_file"]);
      expect(tool.execute).toHaveBeenCalled();
    });

    it("executes registered middlewares in onion order", async () => {
      const order: string[] = [];
      const tool = createMockTool("read_file", false);
      registry.register(tool);
      const ctx = createMockContext();

      registry
        .use(async (midCtx, next) => {
          order.push("mid1-enter");
          const res = await next();
          order.push("mid1-exit");
          return res;
        })
        .use(async (midCtx, next) => {
          order.push("mid2-enter");
          const res = await next();
          order.push("mid2-exit");
          return res;
        });

      const res = await registry.execute("read_file", { input: "hello" }, ctx);
      expect(res.success).toBe(true);
      expect(order).toEqual([
        "mid1-enter",
        "mid2-enter",
        "mid2-exit",
        "mid1-exit",
      ]);
    });

    it("allows middleware to short-circuit execution without calling next()", async () => {
      const tool = createMockTool("read_file", false);
      registry.register(tool);
      const ctx = createMockContext();

      registry.use(async (midCtx) => {
        return {
          success: false,
          output: `Blocked by middleware for ${midCtx.toolName}`,
        };
      });

      const res = await registry.execute("read_file", { input: "test" }, ctx);
      expect(res.success).toBe(false);
      expect(res.output).toBe("Blocked by middleware for read_file");
      expect(tool.execute).not.toHaveBeenCalled();
    });

    it("throws when next() is called multiple times in middleware", async () => {
      const tool = createMockTool("read_file", false);
      registry.register(tool);
      const ctx = createMockContext();

      registry.use(async (_midCtx, next) => {
        await next();
        return next();
      });

      await expect(
        registry.execute("read_file", { input: "test" }, ctx),
      ).rejects.toThrow("next() called multiple times");
    });
  });

  describe("recursive schema validation & callback guards", () => {
    it("rejects invalid enum values, nested objects missing required fields, and invalid array items", async () => {
      const tool: Tool = {
        name: "complex_tool",
        description: "Complex validation tool",
        requiresApproval: false,
        parameters: {
          type: "object",
          required: ["mode", "config", "items"],
          properties: {
            mode: { type: "string", enum: ["fast", "safe"] },
            config: {
              type: "object",
              required: ["retries"],
              properties: {
                retries: { type: "number" },
              },
            },
            items: {
              type: "array",
              items: {
                type: "object",
                required: ["id"],
                properties: {
                  id: { type: "string" },
                },
              },
            },
          },
        },
        execute: vi.fn().mockResolvedValue({ success: true, output: "ok" }),
      };
      registry.register(tool);
      const ctx = createMockContext();

      const badEnum = await registry.execute(
        "complex_tool",
        { mode: "invalid", config: { retries: 1 }, items: [] },
        ctx,
      );
      expect(badEnum.success).toBe(false);
      expect(badEnum.output).toContain("mode");

      const badNested = await registry.execute(
        "complex_tool",
        { mode: "fast", config: {}, items: [] },
        ctx,
      );
      expect(badNested.success).toBe(false);
      expect(badNested.output).toContain("retries");

      const badArrayItem = await registry.execute(
        "complex_tool",
        { mode: "fast", config: { retries: 1 }, items: [{}] },
        ctx,
      );
      expect(badArrayItem.success).toBe(false);
      expect(badArrayItem.output).toContain("items[0].id");
      expect(tool.execute).not.toHaveBeenCalled();
    });

    it("returns a clean failure instead of throwing when getPreview() or mutationPaths() throws", async () => {
      const previewThrowTool: Tool = {
        name: "throwing_preview",
        description: "Throwing preview callback",
        requiresApproval: true,
        parameters: {
          type: "object",
          required: ["input"],
          properties: { input: { type: "string" } },
        },
        getPreview: () => {
          throw new Error("preview boom");
        },
        execute: vi.fn().mockResolvedValue({ success: true, output: "ok" }),
      };
      const pathsThrowTool: Tool = {
        name: "throwing_paths",
        description: "Throwing mutationPaths callback",
        requiresApproval: true,
        parameters: {
          type: "object",
          required: ["input"],
          properties: { input: { type: "string" } },
        },
        mutationPaths: () => {
          throw new Error("mutationPaths boom");
        },
        execute: vi.fn().mockResolvedValue({ success: true, output: "ok" }),
      };
      registry.register(previewThrowTool);
      registry.register(pathsThrowTool);
      const ctx = {
        ...createMockContext(true),
        onBeforeMutation: vi.fn().mockResolvedValue(undefined),
      };

      const previewRes = await registry.execute(
        "throwing_preview",
        { input: "ok" },
        ctx,
      );
      expect(previewRes.success).toBe(false);
      expect(previewRes.output).toContain("preview boom");
      expect(previewThrowTool.execute).not.toHaveBeenCalled();

      const pathsRes = await registry.execute(
        "throwing_paths",
        { input: "ok" },
        ctx,
      );
      expect(pathsRes.success).toBe(false);
      expect(pathsRes.output).toContain("mutationPaths boom");
      expect(pathsThrowTool.execute).not.toHaveBeenCalled();
    });
  });
});
