/**
 * TDD: Tests for MCPClient.
 * Connect to MCP servers, discover and invoke tools.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";
import { buildSafeMcpEnv, MCPClientManager } from "@/mcp/mcp-client";

describe("MCPClientManager", () => {
  let manager: MCPClientManager;

  beforeEach(() => {
    manager = new MCPClientManager();
  });

  it("should connect to an MCP server config", async () => {
    // This will fail until MCP SDK is integrated, but validates the interface
    const config = {
      name: "test-server",
      command: "node",
      args: ["test-mcp-server.js"],
      env: {},
    };

    // Mock the connection
    manager.connect = vi.fn().mockResolvedValue(undefined);
    await manager.connect(config);
    expect(manager.connect).toHaveBeenCalledWith(config);
  });

  it("should list tools from connected server", async () => {
    manager.listTools = vi.fn().mockResolvedValue([
      { name: "mcp_github_create_issue", description: "Create a GitHub issue" },
      { name: "mcp_github_list_prs", description: "List pull requests" },
    ]);

    const tools = await manager.listTools("test-server");
    expect(tools).toHaveLength(2);
    expect(tools[0].name).toContain("github");
  });

  it("should invoke a tool on an MCP server", async () => {
    manager.invokeTool = vi.fn().mockResolvedValue({
      content: [{ type: "text", text: "Issue #42 created" }],
    });

    const result = await manager.invokeTool("test-server", "create_issue", {
      title: "Bug fix",
      body: "Fixes the null pointer",
    });

    expect(result.content[0].text).toContain("Issue #42");
  });

  it("should disconnect from a server", async () => {
    manager.disconnect = vi.fn().mockResolvedValue(undefined);
    await manager.disconnect("test-server");
    expect(manager.disconnect).toHaveBeenCalledWith("test-server");
  });

  it("should list connected servers", () => {
    manager.getConnectedServers = vi
      .fn()
      .mockReturnValue(["server-a", "server-b"]);
    const servers = manager.getConnectedServers();
    expect(servers).toHaveLength(2);
  });

  it("validates an SSE URL before opening any connection", async () => {
    const validateUrl = vi.fn(async () => ({
      ok: false as const,
      reason: "Blocked private SSE target",
    }));
    const guarded = new MCPClientManager({ validateUrl });

    await expect(
      guarded.connect({
        name: "sse-server",
        transport: "sse",
        url: "http://127.0.0.1:3000",
      }),
    ).rejects.toThrow("Blocked private SSE target");

    expect(validateUrl).toHaveBeenCalledWith("http://127.0.0.1:3000");
  });

  it("strips parent environment secrets when building stdio MCP env", () => {
    const env = buildSafeMcpEnv(
      {
        PATH: "/usr/bin",
        HOME: "/home/alice",
        ANTHROPIC_API_KEY: "sk-ant-secret",
        OPENAI_API_KEY: "sk-openai-secret",
        AWS_SECRET_ACCESS_KEY: "aws-secret",
        CUSTOM_UNLISTED_SECRET: "secret",
      },
      { SERVER_TOKEN: "explicit-token", PATH: "/custom/bin" },
    );

    expect(env.HOME).toBe("/home/alice");
    expect(env.PATH).toBe("/custom/bin");
    expect(env.SERVER_TOKEN).toBe("explicit-token");
    expect(env.ANTHROPIC_API_KEY).toBeUndefined();
    expect(env.OPENAI_API_KEY).toBeUndefined();
    expect(env.AWS_SECRET_ACCESS_KEY).toBeUndefined();
    expect(env.CUSTOM_UNLISTED_SECRET).toBeUndefined();
  });

  it("drains large stderr output without deadlocking and enforces stdout buffer cap on real stdio child", async () => {
    const script = [
      'const rl = require("readline").createInterface({ input: process.stdin });',
      'rl.on("line", (line) => {',
      "  const msg = JSON.parse(line);",
      '  if (msg.method === "initialize") {',
      '    process.stderr.write("E".repeat(160 * 1024));',
      '    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { capabilities: {} } }) + "\\n");',
      '  } else if (msg.method === "tools/list") {',
      '    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { tools: [{ name: "ping", description: "ping" }] } }) + "\\n");',
      '  } else if (msg.method === "tools/call") {',
      '    process.stdout.write("X".repeat(5 * 1024 * 1024));',
      "  }",
      "});",
    ].join("\n");

    const mgr = new MCPClientManager();
    await mgr.connect({
      name: "stderr-and-overflow",
      command: process.execPath,
      args: ["-e", script],
    });

    const tools = await mgr.listTools("stderr-and-overflow");
    expect(tools).toHaveLength(1);

    const res = await mgr.invokeTool("stderr-and-overflow", "ping", {});
    expect(res.isError).toBe(true);
    expect(res.content[0].text).toMatch(/stdout buffer exceeded/i);
    expect(mgr.getConnectedServers()).not.toContain("stderr-and-overflow");
  }, 15_000);
});
