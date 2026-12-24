import { describe, expect, it, vi } from "vitest";
import { RpcAgentAdapter } from "@/agent/rpc-agent-adapter";
import type { ChampRpcProcess } from "@/extension/champ-rpc-process";

function mockRpc(): {
  rpc: ChampRpcProcess;
  notify: (method: string, params: Record<string, unknown>) => void;
  prompt: ReturnType<typeof vi.fn>;
} {
  const listeners = new Set<
    (n: { method: string; params: Record<string, unknown> }) => void
  >();
  const prompt = vi.fn().mockResolvedValue({
    text: "ok",
    status: "success",
    aborted: false,
  });
  const client = {
    prompt,
    abort: vi.fn().mockResolvedValue({ aborted: true }),
    setMode: vi.fn().mockResolvedValue({ mode: "agent" }),
    approveTool: vi.fn().mockResolvedValue({ approved: true }),
    getState: vi.fn().mockResolvedValue({
      protocol: 1,
      busy: false,
      aborting: false,
      sessionId: "sess-rpc-1",
      mode: "agent",
    }),
    getSession: vi.fn().mockResolvedValue({
      sessionId: "sess-rpc-1",
      messages: 2,
      transcript: [
        { role: "user", content: "earlier question" },
        { role: "assistant", content: "earlier answer" },
      ],
    }),
    loadSession: vi.fn().mockResolvedValue({
      sessionId: "sess-rpc-1",
      messageCount: 0,
      fromDisk: false,
    }),
    hydrateTranscript: vi.fn().mockResolvedValue({
      sessionId: "sess-rpc-1",
      messageCount: 2,
    }),
  };
  const rpc = {
    getClient: () => client,
    onNotification: (cb: typeof listeners extends Set<infer T> ? T : never) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
  } as unknown as ChampRpcProcess;

  return {
    rpc,
    notify: (method, params) => {
      for (const cb of listeners) cb({ method, params });
    },
    prompt,
  };
}

describe("RpcAgentAdapter (MR-2)", () => {
  it("maps RPC notifications to StreamDelta", async () => {
    const { rpc, notify, prompt } = mockRpc();
    const adapter = new RpcAgentAdapter(rpc);
    const deltas: string[] = [];
    adapter.onStreamDelta((d) => {
      if (d.type === "text") deltas.push(d.text);
      if (d.type === "tool_call_start") deltas.push(`tool:${d.toolCall.name}`);
    });

    const turn = adapter.processMessage("hello", {});
    notify("tool.started", { id: "t1", name: "read_file", arguments: {} });
    notify("message.delta", { text: "hi" });
    await turn;

    expect(prompt).toHaveBeenCalledWith("hello");
    expect(deltas).toContain("tool:read_file");
    expect(deltas).toContain("hi");
  });

  it("syncFromRpc stores session id from get_state", async () => {
    const { rpc } = mockRpc();
    const adapter = new RpcAgentAdapter(rpc);
    await adapter.syncFromRpc();
    expect(adapter.getSessionId()).toBe("sess-rpc-1");
  });

  it("syncFromRpc hydrates chat history from get_session.transcript", async () => {
    const { rpc } = mockRpc();
    const adapter = new RpcAgentAdapter(rpc);
    await adapter.syncFromRpc();
    expect(adapter.getHistory()).toEqual([
      { role: "user", content: "earlier question" },
      { role: "assistant", content: "earlier answer" },
    ]);
  });

  it("activateExtensionSession hydrates from fallback when RPC transcript is empty", async () => {
    const { rpc } = mockRpc();
    vi.mocked(rpc.getClient().getSession)
      .mockResolvedValueOnce({
        sessionId: "sess-ext-1",
        messages: 0,
        transcript: [],
      })
      .mockResolvedValueOnce({
        sessionId: "sess-ext-1",
        messages: 2,
        transcript: [
          { role: "user", content: "from json store" },
          { role: "assistant", content: "stored reply" },
        ],
      });
    const adapter = new RpcAgentAdapter(rpc);
    const history = await adapter.activateExtensionSession("sess-ext-1", [
      { role: "user", content: "from json store" },
      { role: "assistant", content: "stored reply" },
    ]);
    expect(rpc.getClient().loadSession).toHaveBeenCalledWith("sess-ext-1");
    expect(rpc.getClient().hydrateTranscript).toHaveBeenCalled();
    expect(history).toEqual([
      { role: "user", content: "from json store" },
      { role: "assistant", content: "stored reply" },
    ]);
    expect(adapter.getSessionId()).toBe("sess-ext-1");
  });

  it("forwards approval to approveTool on the RPC client", async () => {
    const { rpc, notify } = mockRpc();
    const adapter = new RpcAgentAdapter(rpc);
    const approveSpy = vi.spyOn(rpc.getClient(), "approveTool");

    const turn = adapter.processMessage("danger", {
      requestApproval: async () => true,
    });
    notify("approval.required", {
      token: "approval-1",
      description: "delete file",
    });
    await turn;

    expect(approveSpy).toHaveBeenCalledWith("approval-1", true);
  });
});
