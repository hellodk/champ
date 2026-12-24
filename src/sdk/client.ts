/**
 * Typed client for the versioned subprocess JSON-RPC transport.
 *
 * The wire format is unchanged: one request per written line, one response or
 * notification per read line. This class owns id correlation, error mapping
 * and protocol validation so consumers never parse the protocol themselves.
 */
import {
  assertProtocolVersion,
  isRpcNotification,
  isRpcResponse,
  RPC_ERROR_CODES,
  type ApproveToolResult,
  type MethodResultMap,
  type RpcMethod,
  type RpcNotification,
  type SetModeResult,
  type StateResult,
} from "./contract";

export class RpcError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = "RpcError";
    this.code = code;
  }
}

export interface ChampClientOptions {
  write: (line: string) => void;
  onNotification?: (notification: RpcNotification) => void;
  onMalformedResponse?: (line: string) => void;
}

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
}

export class ChampClient {
  private nextId = 1;
  private readonly pending = new Map<string | number, PendingRequest>();

  constructor(private readonly options: ChampClientOptions) {}

  /** Feed one line of server output into the correlation engine. */
  handleLine(line: string): void {
    const trimmed = line.trim();
    if (!trimmed) return;

    let parsed: unknown;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      this.options.onMalformedResponse?.(trimmed);
      return;
    }

    if (isRpcResponse(parsed)) {
      const id = parsed.id;
      if (id === undefined) {
        this.options.onMalformedResponse?.(trimmed);
        return;
      }
      const entry = this.pending.get(id);
      if (!entry) return; // late or duplicate response; never reject a caller twice
      this.pending.delete(id);
      if (parsed.ok && parsed.result) {
        entry.resolve(parsed.result);
      } else {
        entry.reject(
          new RpcError(
            parsed.error?.code ?? RPC_ERROR_CODES.internalError,
            parsed.error?.message ?? "RPC request failed",
          ),
        );
      }
      return;
    }

    if (isRpcNotification(parsed)) {
      this.options.onNotification?.(parsed);
      return;
    }

    this.options.onMalformedResponse?.(trimmed);
  }

  /** Send a raw, typed request and resolve its matching response. */
  request<M extends RpcMethod>(
    method: M,
    params: Record<string, unknown> = {},
  ): Promise<MethodResultMap[M]> {
    const id = this.nextId++;
    const promise = new Promise<MethodResultMap[M]>((resolve, reject) => {
      this.pending.set(id, {
        resolve: resolve as (value: unknown) => void,
        reject,
      });
    });
    this.options.write(`${JSON.stringify({ id, method, params })}\n`);
    return promise;
  }

  prompt(text: string): Promise<MethodResultMap["prompt"]> {
    return this.request("prompt", { text });
  }

  abort(): Promise<MethodResultMap["abort"]> {
    return this.request("abort");
  }

  async getState(): Promise<StateResult> {
    const result = await this.request("get_state");
    assertProtocolVersion(result);
    return result;
  }

  getSession(): Promise<MethodResultMap["get_session"]> {
    return this.request("get_session");
  }

  setModel(
    model: string,
    provider?: string,
  ): Promise<MethodResultMap["set_model"]> {
    return this.request(
      "set_model",
      provider === undefined ? { model } : { model, provider },
    );
  }

  setMode(mode: string): Promise<SetModeResult> {
    return this.request("set_mode", { mode });
  }

  approveTool(token: string, approved: boolean): Promise<ApproveToolResult> {
    return this.request("approve_tool", { token, approved });
  }

  listTools(): Promise<MethodResultMap["list_tools"]> {
    return this.request("list_tools");
  }

  /** Rust-owned MCP hub status (see `list_mcp` in rpc-contract-v1). */
  listMcp(): Promise<{ servers: unknown[] }> {
    return this.request("list_mcp" as RpcMethod, {}) as Promise<{
      servers: unknown[];
    }>;
  }

  /** Rust-owned LSP pool status (see `list_lsp` in rpc-contract-v1). */
  listLsp(): Promise<{ servers: unknown[] }> {
    return this.request("list_lsp" as RpcMethod, {}) as Promise<{
      servers: unknown[];
    }>;
  }

  /** MR-2 extension RPC — switch native agent context to a workspace session id. */
  loadSession(sessionId: string): Promise<{
    sessionId: string;
    messageCount: number;
    fromDisk: boolean;
  }> {
    return this.request("load_session" as RpcMethod, {
      sessionId,
    }) as Promise<{
      sessionId: string;
      messageCount: number;
      fromDisk: boolean;
    }>;
  }

  /** MR-2 extension RPC — seed native context from extension JSON session history. */
  hydrateTranscript(
    sessionId: string,
    transcript: Array<{ role: string; content: string }>,
  ): Promise<{ sessionId: string; messageCount: number }> {
    return this.request("hydrate_transcript" as RpcMethod, {
      sessionId,
      transcript,
    }) as Promise<{ sessionId: string; messageCount: number }>;
  }
}
