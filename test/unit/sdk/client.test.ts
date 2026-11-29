/**
 * The public SDK must give consumers a versioned, typed client over the
 * existing subprocess JSON-RPC transport without hand-rolling wire parsing.
 */
import { describe, it, expect, vi } from "vitest";
import {
  ChampClient,
  RpcError,
  SDK_PROTOCOL_VERSION,
  isRpcNotification,
  isRpcResponse,
} from "@/sdk/index";

function connect(onNotification = vi.fn()) {
  const written: string[] = [];
  const client = new ChampClient({
    write: (line) => written.push(line),
    onNotification,
  });
  return { client, written, onNotification };
}

function reply(client: ChampClient, line: Record<string, unknown>): void {
  client.handleLine(JSON.stringify(line));
}

describe("SDK wire contract", () => {
  it("exposes the same protocol version as the RPC server", () => {
    expect(SDK_PROTOCOL_VERSION).toBe(1);
  });

  it("discriminates responses from notifications", () => {
    expect(isRpcResponse({ id: 1, ok: true, result: {} })).toBe(true);
    expect(isRpcResponse({ method: "x", params: {} })).toBe(false);
    expect(isRpcNotification({ method: "x", params: {} })).toBe(true);
    expect(isRpcNotification({ id: 1, ok: true, result: {} })).toBe(false);
    expect(isRpcResponse({ id: 1, ok: "yes", result: {} })).toBe(false);
  });
});

describe("ChampClient", () => {
  it("writes a versioned request and resolves the matching response", async () => {
    const { client, written } = connect();
    const pending = client.request("list_tools");
    expect(JSON.parse(written[0])).toEqual({
      id: 1,
      method: "list_tools",
      params: {},
    });
    reply(client, {
      id: 1,
      ok: true,
      result: { tools: [{ name: "read_file" }] },
    });
    await expect(pending).resolves.toEqual({
      tools: [{ name: "read_file" }],
    });
  });

  it("delivers notifications without resolving requests", async () => {
    const { client, onNotification } = connect();
    const pending = client.request("get_session");
    reply(client, { method: "message.delta", params: { text: "hi" } });
    expect(onNotification).toHaveBeenCalledWith({
      method: "message.delta",
      params: { text: "hi" },
    });
    reply(client, { id: 1, ok: true, result: { sessionId: "s" } });
    await expect(pending).resolves.toEqual({ sessionId: "s" });
  });

  it("rejects error responses with the server error code", async () => {
    const { client } = connect();
    const pending = client.request("set_mode", { mode: "nope" });
    reply(client, {
      id: 1,
      ok: false,
      error: { code: "invalid_params", message: "bad mode" },
    });
    await expect(pending).rejects.toMatchObject({
      code: "invalid_params",
      message: "bad mode",
    });
    await expect(pending).rejects.toBeInstanceOf(RpcError);
  });

  it("rejects a stale or mismatched protocol version from get_state", async () => {
    const { client } = connect();
    const pending = client.getState();
    reply(client, {
      id: 1,
      ok: true,
      result: { protocol: SDK_PROTOCOL_VERSION + 1, busy: false },
    });
    await expect(pending).rejects.toMatchObject({ code: "protocol_mismatch" });
  });

  it("maps convenience methods to the documented wire methods", async () => {
    const { client, written } = connect();
    void client.prompt("hello");
    void client.abort();
    void client.setModel("m", "p");
    void client.setMode("plan");
    void client.approveTool("approval-1", true);
    void client.getSession();
    expect(written.map((line) => JSON.parse(line).method)).toEqual([
      "prompt",
      "abort",
      "set_model",
      "set_mode",
      "approve_tool",
      "get_session",
    ]);
    expect(JSON.parse(written[0]).params).toEqual({ text: "hello" });
    expect(JSON.parse(written[4]).params).toEqual({
      token: "approval-1",
      approved: true,
    });
  });

  it("ignores blank lines and surfaces malformed responses", () => {
    const onMalformed = vi.fn();
    const client = new ChampClient({
      write: () => {},
      onMalformedResponse: onMalformed,
    });
    client.handleLine("");
    client.handleLine("not json");
    expect(onMalformed).toHaveBeenCalledWith("not json");
  });
});
