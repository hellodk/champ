/**
 * LSP-style JSON-RPC 2.0 over stdio (Content-Length header framing).
 */
import type { ChildProcess } from "child_process";

export interface JsonRpcError {
  code: number;
  message: string;
  data?: unknown;
}

export type JsonRpcMessage =
  | { jsonrpc: "2.0"; id: number; result?: unknown; error?: JsonRpcError }
  | { jsonrpc: "2.0"; method: string; params?: unknown }
  | { jsonrpc: "2.0"; id: number; method: string; params?: unknown };

export function encodeLspMessage(payload: unknown): Buffer {
  const body = JSON.stringify(payload);
  const header = `Content-Length: ${Buffer.byteLength(body, "utf8")}\r\n\r\n`;
  return Buffer.concat([
    Buffer.from(header, "utf8"),
    Buffer.from(body, "utf8"),
  ]);
}

/** Parse as many complete LSP messages as present in `buffer`. */
export function parseLspBuffer(buffer: Buffer): {
  messages: JsonRpcMessage[];
  rest: Buffer;
} {
  const messages: JsonRpcMessage[] = [];
  let offset = 0;
  while (offset < buffer.length) {
    const headerEnd = buffer.indexOf("\r\n\r\n", offset, "utf8");
    if (headerEnd < 0) break;
    const header = buffer.toString("utf8", offset, headerEnd);
    const match = /Content-Length:\s*(\d+)/i.exec(header);
    if (!match) {
      offset = headerEnd + 4;
      continue;
    }
    const length = Number.parseInt(match[1], 10);
    const bodyStart = headerEnd + 4;
    const bodyEnd = bodyStart + length;
    if (bodyEnd > buffer.length) break;
    const body = buffer.toString("utf8", bodyStart, bodyEnd);
    offset = bodyEnd;
    try {
      messages.push(JSON.parse(body) as JsonRpcMessage);
    } catch {
      // skip malformed frame
    }
  }
  return { messages, rest: buffer.subarray(offset) };
}

export interface LspStdioClientOptions {
  process: ChildProcess;
  requestTimeoutMs?: number;
  onNotification?: (method: string, params: unknown) => void;
  onClose?: (code: number | null, signal: NodeJS.Signals | null) => void;
}

export class LspStdioClient {
  private readonly process: ChildProcess;
  private readonly requestTimeoutMs: number;
  private readonly onNotification?: (method: string, params: unknown) => void;
  private readonly onClose?: (
    code: number | null,
    signal: NodeJS.Signals | null,
  ) => void;
  private buffer = Buffer.alloc(0);
  private nextId = 1;
  private readonly pending = new Map<
    number,
    {
      resolve: (value: unknown) => void;
      reject: (error: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }
  >();
  private closed = false;

  constructor(options: LspStdioClientOptions) {
    this.process = options.process;
    this.requestTimeoutMs = options.requestTimeoutMs ?? 30_000;
    this.onNotification = options.onNotification;
    this.onClose = options.onClose;

    this.process.stdout?.on("data", (chunk: Buffer) => {
      this.buffer = Buffer.concat([this.buffer, chunk]);
      this.drain();
    });
    this.process.on("close", (code, signal) => {
      this.closed = true;
      for (const [, entry] of this.pending) {
        clearTimeout(entry.timer);
        entry.reject(new Error("language server process exited"));
      }
      this.pending.clear();
      this.onClose?.(code, signal);
    });
  }

  private drain(): void {
    const parsed = parseLspBuffer(this.buffer);
    this.buffer = Buffer.from(parsed.rest);
    for (const msg of parsed.messages) {
      if ("id" in msg && msg.id !== undefined && msg.id !== null) {
        if ("method" in msg) continue;
        const entry = this.pending.get(msg.id as number);
        if (!entry) continue;
        clearTimeout(entry.timer);
        this.pending.delete(msg.id as number);
        if (msg.error) {
          entry.reject(
            new Error(
              msg.error.message || `LSP error ${msg.error.code ?? "unknown"}`,
            ),
          );
        } else {
          entry.resolve(msg.result);
        }
        continue;
      }
      if ("method" in msg && !("id" in msg)) {
        this.onNotification?.(msg.method, msg.params);
      }
    }
  }

  notify(method: string, params?: unknown): void {
    if (this.closed || !this.process.stdin?.writable) return;
    this.process.stdin.write(
      encodeLspMessage({ jsonrpc: "2.0", method, params }),
    );
  }

  request(method: string, params?: unknown): Promise<unknown> {
    if (this.closed || !this.process.stdin?.writable) {
      return Promise.reject(new Error("language server is not connected"));
    }
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pending.has(id)) {
          this.pending.delete(id);
          reject(new Error(`LSP request ${method} timed out`));
        }
      }, this.requestTimeoutMs);
      timer.unref?.();
      this.pending.set(id, { resolve, reject, timer });
      this.process.stdin!.write(
        encodeLspMessage({ jsonrpc: "2.0", id, method, params }),
      );
    });
  }

  dispose(): void {
    if (this.closed) return;
    try {
      this.process.stdin?.end();
    } catch {
      // ignore
    }
    try {
      this.process.kill();
    } catch {
      // ignore
    }
    this.closed = true;
  }
}
