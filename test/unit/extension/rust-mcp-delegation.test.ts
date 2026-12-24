import { describe, expect, it } from "vitest";
import { mapRpcMcpStatuses } from "@/extension/rust-mcp-delegation";

describe("mapRpcMcpStatuses", () => {
  it("maps snake_case fields from native list_mcp", () => {
    const servers = mapRpcMcpStatuses([
      {
        name: "github",
        transport: "stdio",
        connected: true,
        tool_count: 3,
        resource_count: 1,
        prompt_count: 0,
        error: null,
      },
      {
        name: "broken",
        connected: false,
        tool_count: 0,
        resource_count: 0,
        prompt_count: 0,
        error: "spawn failed",
      },
    ]);
    expect(servers).toEqual([
      {
        name: "github",
        connected: true,
        toolCount: 3,
        resourceCount: 1,
        promptCount: 0,
      },
      {
        name: "broken",
        connected: false,
        toolCount: 0,
        resourceCount: 0,
        promptCount: 0,
        error: "spawn failed",
      },
    ]);
  });

  it("returns empty array for non-array input", () => {
    expect(mapRpcMcpStatuses(null)).toEqual([]);
    expect(mapRpcMcpStatuses({ servers: [] })).toEqual([]);
  });
});
