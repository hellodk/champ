/**
 * MR-2: sidebar chat turns via bundled/native `champ --rpc` (Rust agent loop).
 */
import type {
  ContentBlock,
  LLMMessage,
  StreamDelta,
  ToolCall,
} from "../providers/types";
import type {
  AgentMode,
  AgentStatusListener,
  ProcessMessageOptions,
  ProcessMessageResult,
} from "./agent-controller";
import type { ChatAgentHost } from "./chat-agent-host";
import type { ChampRpcProcess } from "../extension/champ-rpc-process";

export class RpcAgentAdapter implements ChatAgentHost {
  private mode: AgentMode = "agent";
  private history: LLMMessage[] = [];
  private streamListeners = new Set<(delta: StreamDelta) => void>();
  private statusListeners = new Set<AgentStatusListener>();
  private busy = false;

  private sessionId: string | null = null;

  constructor(private readonly rpc: ChampRpcProcess) {}

  /** Hydrate adapter metadata from RPC after `ChampRpcProcess.connect()`. */
  async syncFromRpc(): Promise<void> {
    const state = await this.rpc.getClient().getState();
    if (typeof state.sessionId === "string" && state.sessionId.length > 0) {
      this.sessionId = state.sessionId;
    }
    const mode = typeof state.mode === "string" ? state.mode : null;
    if (mode === "ask" || mode === "agent") {
      this.mode = mode === "ask" ? "ask" : "agent";
    }
    const session = await this.rpc
      .getClient()
      .getSession()
      .catch(() => undefined);
    if (session) {
      this.applySessionTranscript(session.transcript);
    }
  }

  private applySessionTranscript(raw: unknown): void {
    if (!Array.isArray(raw)) return;
    const rows: LLMMessage[] = [];
    for (const row of raw) {
      if (typeof row !== "object" || row === null) continue;
      const role = (row as { role?: string }).role;
      const content = (row as { content?: string }).content;
      if (
        (role === "user" || role === "assistant") &&
        typeof content === "string" &&
        content.trim().length > 0
      ) {
        rows.push({ role, content });
      }
    }
    if (rows.length > 0) {
      this.history = rows;
    }
  }

  getSessionId(): string | null {
    return this.sessionId;
  }

  /**
   * Route the long-lived RPC child to an extension `AgentManager` session id.
   * Loads `.champ/sessions/<id>.jsonl` when present; otherwise hydrates from
   * the extension's in-memory / JSON session history.
   */
  async activateExtensionSession(
    extensionSessionId: string,
    fallbackHistory: LLMMessage[],
  ): Promise<LLMMessage[]> {
    const client = this.rpc.getClient();
    await client.loadSession(extensionSessionId);
    await this.syncFromRpc();
    let history = this.getHistory();
    if (history.length === 0 && fallbackHistory.length > 0) {
      const transcript = fallbackHistory
        .filter(
          (m) =>
            (m.role === "user" || m.role === "assistant") &&
            typeof m.content === "string" &&
            m.content.trim().length > 0,
        )
        .map((m) => ({
          role: m.role,
          content:
            typeof m.content === "string"
              ? m.content
              : JSON.stringify(m.content),
        }));
      if (transcript.length > 0) {
        await client.hydrateTranscript(extensionSessionId, transcript);
        await this.syncFromRpc();
        history = this.getHistory();
      }
    }
    this.sessionId = extensionSessionId;
    return history;
  }

  getMode(): AgentMode {
    return this.mode;
  }

  async setMode(mode: AgentMode): Promise<void> {
    this.mode = mode;
    const rpcMode = mode === "ask" || mode === "plan" ? "ask" : "agent";
    await this.rpc.getClient().setMode(rpcMode);
  }

  getHistory(): LLMMessage[] {
    return [...this.history];
  }

  truncateHistory(from: number): void {
    this.history.splice(from);
  }

  reset(): void {
    this.history = [];
    void this.rpc
      .getClient()
      .abort()
      .catch(() => undefined);
  }

  onStreamDelta(listener: (delta: StreamDelta) => void): () => void {
    this.streamListeners.add(listener);
    return () => this.streamListeners.delete(listener);
  }

  onStatusEvent(listener: AgentStatusListener): () => void {
    this.statusListeners.add(listener);
    return () => this.statusListeners.delete(listener);
  }

  setEditReviewTracker(): void {
    // Rust path handles file edits in native loop; extension diff overlay deferred.
  }

  async abortTurn(): Promise<void> {
    await this.rpc.getClient().abort();
  }

  private emit(delta: StreamDelta): void {
    for (const listener of this.streamListeners) listener(delta);
  }

  private handleNotification(
    n: import("../sdk/contract").RpcNotification,
    options?: ProcessMessageOptions,
  ): void {
    const params = n.params as Record<string, unknown>;
    switch (n.method) {
      case "message.delta":
        if (typeof params.text === "string") {
          this.emit({ type: "text", text: params.text });
        }
        break;
      case "tool.started": {
        const toolCall: ToolCall = {
          id: String(params.id ?? ""),
          name: String(params.name ?? ""),
          arguments:
            (params.arguments as Record<string, unknown> | undefined) ?? {},
        };
        this.emit({ type: "tool_call_start", toolCall });
        break;
      }
      case "tool.completed":
      case "tool.failed":
        this.emit({
          type: "tool_call_end",
          toolCallId: String(params.id ?? ""),
          toolName: String(params.name ?? ""),
          toolResult: String(params.output ?? ""),
          toolSuccess: n.method === "tool.completed",
        });
        break;
      case "usage":
        this.emit({
          type: "done",
          usage: {
            inputTokens: Number(params.inputTokens ?? 0),
            outputTokens: Number(params.outputTokens ?? 0),
          },
        });
        break;
      case "error":
        if (typeof params.message === "string") {
          this.emit({ type: "error", error: params.message });
        }
        break;
      case "approval.required": {
        const token = String(params.token ?? "");
        const description = String(
          params.description ?? params.tool ?? "approval required",
        );
        void (async () => {
          const approved =
            (await options?.requestApproval?.(description)) ?? false;
          await this.rpc.getClient().approveTool(token, approved);
        })();
        break;
      }
      default:
        break;
    }
  }

  async processMessage(
    userText: string | ContentBlock[],
    options?: ProcessMessageOptions,
  ): Promise<ProcessMessageResult> {
    if (this.busy) {
      throw new Error("RPC agent is busy");
    }
    const text =
      typeof userText === "string"
        ? userText
        : userText
            .filter((b) => b.type === "text")
            .map((b) => (b as { text: string }).text)
            .join("\n");
    if (!text.trim()) {
      return { text: "", toolCalls: [], status: "success" };
    }

    this.busy = true;
    const offNotify = this.rpc.onNotification((n) =>
      this.handleNotification(n, options),
    );

    const abortListener = () => {
      void this.abortTurn();
    };
    options?.abortSignal?.addEventListener("abort", abortListener, {
      once: true,
    });

    try {
      this.history.push({ role: "user", content: text });
      const result = await this.rpc.getClient().prompt(text);
      if (options?.abortSignal?.aborted) {
        return { text: "", toolCalls: [], status: "cancelled" };
      }
      this.emit({
        type: "done",
        usage: { inputTokens: 0, outputTokens: 0 },
      });
      if (result.text) {
        this.history.push({ role: "assistant", content: result.text });
      }
      return {
        text: result.text ?? "",
        toolCalls: [],
        status: result.status ?? "success",
      };
    } finally {
      offNotify();
      options?.abortSignal?.removeEventListener("abort", abortListener);
      this.busy = false;
    }
  }
}
