/**
 * MCPClientManager: connects to external MCP (Model Context Protocol) servers.
 *
 * MCP is Anthropic's open protocol for letting LLMs call tools and
 * access resources on external services (GitHub, Slack, databases,
 * internal APIs). Each MCP server is a separate process that speaks
 * JSON-RPC 2.0 over stdio.
 *
 * This implementation uses raw child_process.spawn + JSON-RPC so it
 * doesn't depend on @modelcontextprotocol/sdk. The protocol flow is:
 *   1. spawn(command, args, { stdio: ['pipe','pipe','pipe'] })
 *   2. send `initialize` JSON-RPC → receive capabilities
 *   3. send `tools/list` → receive tool catalog
 *   4. send `tools/call` with tool name + args → receive result
 *
 * Each message is a JSON-RPC 2.0 object terminated by a newline.
 */
import { spawn, type ChildProcess } from "child_process";
import type { McpAnalytics } from "./mcp-analytics";
import {
  validatePublicHttpUrlAsync,
  type UrlGuardResult,
} from "../utils/url-guard";
import { appendCappedText } from "../utils/http-body-limits";

const MAX_SSE_PARTIAL_LINE_BYTES = 64 * 1024;
const MAX_SSE_EVENT_BYTES = 1024 * 1024;
const MAX_STDIO_BUFFER_BYTES = 4 * 1024 * 1024;
const MAX_STDIO_STDERR_BYTES = 16 * 1024;

/**
 * Minimal baseline environment keys forwarded to stdio MCP subprocesses.
 * Prevents leaking parent secrets (e.g., API keys, cloud credentials) while
 * allowing standard CLI/runtime resolution; server-specific credentials must
 * be explicitly configured via `config.env`.
 */
const SAFE_MCP_ENV_KEYS = [
  "PATH",
  "HOME",
  "USER",
  "LOGNAME",
  "SHELL",
  "LANG",
  "LC_ALL",
  "LC_CTYPE",
  "TERM",
  "COLORTERM",
  "TMPDIR",
  "TEMP",
  "TMP",
  "XDG_CONFIG_HOME",
  "XDG_CACHE_HOME",
  "XDG_DATA_HOME",
  "XDG_RUNTIME_DIR",
  "NODE_EXTRA_CA_CERTS",
  "SSL_CERT_FILE",
  "SSL_CERT_DIR",
  "SYSTEMROOT",
  "COMSPEC",
  "PATHEXT",
  "USERPROFILE",
  "APPDATA",
  "LOCALAPPDATA",
] as const;

export function buildSafeMcpEnv(
  baseEnv: NodeJS.ProcessEnv = process.env,
  serverEnv?: Record<string, string>,
): Record<string, string> {
  const env: Record<string, string> = {};
  for (const key of SAFE_MCP_ENV_KEYS) {
    const val = baseEnv[key];
    if (typeof val === "string") {
      env[key] = val;
    }
  }
  if (serverEnv) {
    for (const [key, val] of Object.entries(serverEnv)) {
      if (typeof val === "string") {
        env[key] = val;
      }
    }
  }
  return env;
}

export type MCPServerAuth =
  | { type: "bearer"; token: string }
  | { type: "header"; name: string; value: string };

export interface MCPServerConfig {
  name: string;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  baseUrl?: string;
  transport?: "stdio" | "sse" | "http";
  url?: string;
  /** Optional authentication for SSE transport. */
  auth?: MCPServerAuth;
}

export interface MCPTool {
  name: string;
  description: string;
  inputSchema?: Record<string, unknown>;
}

export interface MCPContentBlock {
  type: "text" | "image" | "resource";
  text?: string;
  data?: string;
  mimeType?: string;
  uri?: string;
}

export interface MCPToolResult {
  content: MCPContentBlock[];
  isError?: boolean;
}

export interface McpResource {
  uri: string;
  name: string;
  description?: string;
  mimeType?: string;
}

export interface McpPromptTemplate {
  name: string;
  description?: string;
  arguments?: Array<{
    name: string;
    description?: string;
    required?: boolean;
  }>;
}

export interface MCPServerCapabilities {
  tools?: Record<string, unknown>;
  resources?: Record<string, unknown>;
  prompts?: Record<string, unknown>;
  experimental?: Record<string, unknown>;
}

interface MCPConnection {
  config: MCPServerConfig;
  tools: MCPTool[];
  process: ChildProcess | null;
  nextId: number;
  pendingRequests: Map<
    number,
    {
      resolve: (value: unknown) => void;
      reject: (err: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }
  >;
  buffer: string;
  /** Set when transport is SSE. Null for stdio connections. */
  sseConnection?: MCPSSEConnection;
  /** Capabilities declared by the server in its initialize response. */
  capabilities: MCPServerCapabilities;
}

/**
 * MCPSSEConnection: connects to an MCP server via HTTP POST + Server-Sent Events.
 * The server receives requests as HTTP POST to /message, and sends responses as SSE on /sse.
 */
export class MCPSSEConnection {
  private pendingRequests = new Map<
    string,
    {
      resolve: (v: unknown) => void;
      reject: (e: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }
  >();
  private sseAbort: AbortController | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private disposed = false;
  private reconnectAttempts = 0;
  private static readonly MAX_RECONNECTS = 10;
  readonly tools: MCPTool[] = [];
  connected = false;
  error: string | undefined;
  capabilities: MCPServerCapabilities = {};

  private readonly messageUrl: string;
  private readonly sseUrl: string;
  private readonly extraHeaders: Record<string, string>;

  constructor(
    private readonly baseUrl: string,
    auth?: MCPServerAuth,
  ) {
    const base = baseUrl.replace(/\/$/, "");
    this.messageUrl = `${base}/message`;
    this.sseUrl = `${base}/sse`;
    if (auth?.type === "bearer") {
      this.extraHeaders = { Authorization: `Bearer ${auth.token}` };
    } else if (auth?.type === "header") {
      this.extraHeaders = { [auth.name]: auth.value };
    } else {
      this.extraHeaders = {};
    }
  }

  async connect(): Promise<void> {
    this.disposed = false;
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.sseAbort = new AbortController();
    // Start background SSE listener before initialize (server may push init response via SSE)
    void this.listenSSE();
    // Small delay to let SSE connection establish
    await new Promise<void>((r) => setTimeout(r, 100));

    const result = (await this.sendRequestInternal("initialize", {
      protocolVersion: "2024-11-05",
      capabilities: {},
      clientInfo: { name: "champ", version: "1" },
    })) as { capabilities?: MCPServerCapabilities };
    if (!result)
      throw new Error(`MCP SSE initialize failed at ${this.baseUrl}`);
    this.capabilities = result.capabilities ?? {};
    await this.sendNotificationInternal("notifications/initialized", {});
    const toolsResult = (await this.sendRequestInternal("tools/list", {})) as {
      tools?: MCPTool[];
    };
    (this.tools as MCPTool[]).push(...(toolsResult?.tools ?? []));
    this.connected = true;
  }

  private async listenSSE(): Promise<void> {
    while (this.reconnectAttempts <= MCPSSEConnection.MAX_RECONNECTS) {
      if (this.sseAbort?.signal.aborted) return;
      try {
        const res = await fetch(this.sseUrl, {
          signal: this.sseAbort!.signal,
          headers: { Accept: "text/event-stream", ...this.extraHeaders },
        });
        if (!res.ok) throw new Error(`SSE ${res.status} ${res.statusText}`);
        if (!res.body) throw new Error("SSE response has no body");
        const reader = res.body.getReader();
        const decoder = new TextDecoder();
        let buf = "";
        this.reconnectAttempts = 0;
        try {
          while (true) {
            const { done, value } = await reader.read();
            if (done) break;
            buf = appendCappedText(
              buf,
              decoder.decode(value, { stream: true }),
              MAX_SSE_PARTIAL_LINE_BYTES,
            );
            const lines = buf.split("\n");
            buf = lines.pop() ?? "";
            for (const line of lines) {
              if (line.startsWith("data:")) {
                const data = line.slice(5).trim();
                if (Buffer.byteLength(data, "utf-8") > MAX_SSE_EVENT_BYTES) {
                  this.error = "SSE event exceeds the 1MB body limit";
                  continue;
                }
                if (data) this.handleSSEMessage(data);
              }
            }
          }
        } catch (err) {
          await reader.cancel().catch(() => {});
          throw err;
        } finally {
          reader.releaseLock();
        }
      } catch (err) {
        if ((err as Error).name === "AbortError") return;
        this.reconnectAttempts++;
        if (this.reconnectAttempts > MCPSSEConnection.MAX_RECONNECTS) {
          this.connected = false;
          this.error = `SSE connection lost after ${MCPSSEConnection.MAX_RECONNECTS} retries`;
          // After all retries are exhausted, schedule one final passive retry after 60s
          // to recover from transient network blips without spamming reconnects.
          if (!this.disposed && !this.sseAbort?.signal.aborted) {
            this.reconnectTimer = setTimeout(() => {
              this.reconnectTimer = null;
              if (
                !this.disposed &&
                !this.connected &&
                !this.sseAbort?.signal.aborted
              ) {
                this.reconnectAttempts = 0;
                this.error = undefined;
                void this.listenSSE();
              }
            }, 60_000);
          }
          return;
        }
        // Linear backoff capped at 30s: 1s, 2s, … 30s, 30s, …
        await new Promise<void>((r) =>
          setTimeout(r, Math.min(30_000, 1_000 * this.reconnectAttempts)),
        );
      }
    }
  }

  private handleSSEMessage(data: string): void {
    try {
      const msg = JSON.parse(data) as {
        id?: string;
        result?: unknown;
        error?: { message?: string };
      };
      if (msg.id === undefined) return;
      const pending = this.pendingRequests.get(msg.id);
      if (!pending) return;
      clearTimeout(pending.timer);
      this.pendingRequests.delete(msg.id);
      if (msg.error) {
        pending.reject(
          new Error(msg.error.message ?? JSON.stringify(msg.error)),
        );
      } else {
        pending.resolve(msg.result);
      }
    } catch {
      // Malformed SSE message — ignore
    }
  }

  async sendRequestInternal(method: string, params: unknown): Promise<unknown> {
    const id = `sse-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
    return new Promise<unknown>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingRequests.delete(id);
        reject(new Error(`MCP SSE request "${method}" timed out after 30s`));
      }, 30_000);
      this.pendingRequests.set(id, { resolve, reject, timer });
      void fetch(this.messageUrl, {
        method: "POST",
        headers: { "Content-Type": "application/json", ...this.extraHeaders },
        body: JSON.stringify({ jsonrpc: "2.0", id, method, params }),
      }).catch((err: Error) => {
        clearTimeout(timer);
        this.pendingRequests.delete(id);
        reject(err);
      });
    });
  }

  async sendNotificationInternal(
    method: string,
    params: unknown,
  ): Promise<void> {
    await fetch(this.messageUrl, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...this.extraHeaders },
      body: JSON.stringify({ jsonrpc: "2.0", method, params }),
    }).catch(() => {});
  }

  disconnect(): void {
    this.disposed = true;
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.sseAbort?.abort();
    this.sseAbort = null;
    for (const [, pending] of this.pendingRequests) {
      clearTimeout(pending.timer);
      pending.reject(new Error("MCP SSE disconnected"));
    }
    this.pendingRequests.clear();
    this.connected = false;
  }

  async reconnect(): Promise<void> {
    this.sseAbort?.abort();
    this.sseAbort = null;
    this.reconnectAttempts = 0;
    this.error = undefined;
    this.connected = false;
    await this.connect();
  }
}

export interface MCPClientManagerOptions {
  /** Injected for tests; defaults to the shared public-URL guard. */
  validateUrl?: (url: string) => Promise<UrlGuardResult>;
}

export class MCPClientManager {
  private connections = new Map<string, MCPConnection>();
  private readonly validateUrl: (url: string) => Promise<UrlGuardResult>;

  constructor(options: MCPClientManagerOptions = {}) {
    this.validateUrl =
      options.validateUrl ?? ((url) => validatePublicHttpUrlAsync(url));
  }

  /** Called when a server process exits unexpectedly. Wired by McpRegistry. */
  onServerExit?: (serverName: string, code: number | null) => void;

  /** Optional analytics collector. Set by the extension on activation. */
  analytics?: McpAnalytics;

  /** Called when an MCP server requests a sampling/createMessage. */
  onSamplingRequest?: (
    serverName: string,
    messages: Array<{ role: "user" | "assistant"; content: string }>,
    maxTokens: number,
  ) => Promise<string>;

  /**
   * Connect to an MCP server via stdio. Spawns the server process,
   * performs the JSON-RPC initialize handshake, and fetches the tool list.
   */
  async connect(config: MCPServerConfig): Promise<void> {
    // If already connected, cleanly disconnect before reconnecting.
    if (this.connections.has(config.name)) {
      await this.disconnect(config.name);
    }

    // Remote HTTP (streamable) uses the same SSE client as POST+event stream.
    if (config.transport === "http" || config.transport === "sse") {
      const url = config.url;
      if (!url) {
        throw new Error(
          `MCP server "${config.name}" requires a \`url\` field for SSE transport`,
        );
      }
      const verdict = await this.validateUrl(url);
      if (!verdict.ok) {
        throw new Error(
          `Refused MCP SSE URL for "${config.name}": ${verdict.reason}`,
        );
      }
      const sseConn = new MCPSSEConnection(url, config.auth);
      await sseConn.connect();
      const stub: MCPConnection = {
        config,
        tools: sseConn.tools,
        process: null,
        nextId: 0,
        pendingRequests: new Map(),
        buffer: "",
        sseConnection: sseConn,
        capabilities: sseConn.capabilities,
      };
      this.connections.set(config.name, stub);
      return;
    }

    if (!config.command) {
      throw new Error(`MCP server "${config.name}" has no command configured`);
    }

    const env = buildSafeMcpEnv(process.env, config.env);
    const child = spawn(config.command, config.args ?? [], {
      stdio: ["pipe", "pipe", "pipe"],
      env,
    });

    const connection: MCPConnection = {
      config,
      tools: [],
      process: child,
      nextId: 1,
      pendingRequests: new Map(),
      buffer: "",
      capabilities: {},
    };

    // Wire stdout to parse JSON-RPC responses with a strict buffer cap.
    child.stdout?.on("data", (chunk: Buffer) => {
      connection.buffer += chunk.toString();
      if (
        Buffer.byteLength(connection.buffer, "utf-8") > MAX_STDIO_BUFFER_BYTES
      ) {
        const overflowErr = new Error(
          `MCP server "${config.name}" stdout buffer exceeded ${MAX_STDIO_BUFFER_BYTES} bytes`,
        );
        connection.buffer = "";
        for (const [, pending] of connection.pendingRequests) {
          clearTimeout(pending.timer);
          pending.reject(overflowErr);
        }
        connection.pendingRequests.clear();
        this.connections.delete(config.name);
        child.kill();
        return;
      }
      this.processBuffer(connection);
    });

    // Drain stderr continuously into a bounded tail buffer so a verbose child
    // never blocks on a full OS pipe buffer.
    let stderrTail = "";
    child.stderr?.on("data", (chunk: Buffer) => {
      stderrTail = (stderrTail + chunk.toString("utf-8")).slice(
        -MAX_STDIO_STDERR_BYTES,
      );
    });

    child.stdin?.on("error", () => {
      // Ignore broken-pipe errors when the child exits mid-write; exit handler rejects pending calls.
    });

    child.on("error", (err) => {
      console.error(`Champ MCP: server "${config.name}" error:`, err.message);
    });

    child.on("exit", (code) => {
      if (code && code !== 0 && stderrTail.trim()) {
        console.warn(
          `Champ MCP: server "${config.name}" stderr tail: ${stderrTail.trim().slice(-500)}`,
        );
      }
      console.log(
        `Champ MCP: server "${config.name}" exited with code ${code}`,
      );
      // Reject and clean up all pending requests so that in-flight sendRequest()
      // promises (including the initialize handshake) resolve immediately with an
      // error rather than hanging forever when the process exits unexpectedly.
      for (const [, pending] of connection.pendingRequests) {
        clearTimeout(pending.timer);
        pending.reject(new Error(`MCP server exited with code ${code}`));
      }
      connection.pendingRequests.clear();
      // Remove the dead connection so reconnect works correctly.
      this.connections.delete(config.name);
      // Notify the registry so it can unregister the server's tools.
      this.onServerExit?.(config.name, code);
    });

    this.connections.set(config.name, connection);

    // MCP handshake: initialize.
    try {
      const initResult = (await this.sendRequest(config.name, "initialize", {
        protocolVersion: "2024-11-05",
        capabilities: {
          sampling: {}, // Declare we support sampling
        },
        clientInfo: { name: "champ-vscode", version: "0.3.0" },
      })) as { capabilities?: MCPServerCapabilities };
      connection.capabilities = initResult?.capabilities ?? {};

      // Notify initialized.
      this.sendNotification(config.name, "notifications/initialized", {});

      // Fetch tool catalog.
      const toolsResult = (await this.sendRequest(
        config.name,
        "tools/list",
        {},
      )) as { tools?: MCPTool[] };
      connection.tools = toolsResult?.tools ?? [];
    } catch (err) {
      // If handshake fails, clean up.
      child.kill();
      this.connections.delete(config.name);
      throw err;
    }
  }

  async disconnect(serverName: string): Promise<void> {
    const connection = this.connections.get(serverName);
    if (connection?.sseConnection) {
      connection.sseConnection.disconnect();
    } else if (connection) {
      for (const [, pending] of connection.pendingRequests) {
        clearTimeout(pending.timer);
        pending.reject(new Error(`MCP server "${serverName}" disconnected`));
      }
      connection.pendingRequests.clear();
      if (connection.process) {
        const proc = connection.process;
        proc.kill("SIGTERM");
        const escalation = setTimeout(() => {
          try {
            if (!proc.killed && proc.exitCode === null) proc.kill("SIGKILL");
          } catch {
            // Best-effort escalation if child already exited.
          }
        }, 2_000);
        escalation.unref?.();
      }
    }
    this.connections.delete(serverName);
  }

  async listTools(serverName: string): Promise<MCPTool[]> {
    const connection = this.connections.get(serverName);
    return connection ? [...connection.tools] : [];
  }

  async invokeTool(
    serverName: string,
    toolName: string,
    args: Record<string, unknown>,
  ): Promise<MCPToolResult> {
    const startTime = Date.now();
    const result = await this._invokeToolInternal(serverName, toolName, args);
    const latencyMs = Date.now() - startTime;
    this.analytics?.record({
      serverName,
      toolName,
      latencyMs,
      success: !result.isError,
      timestamp: Date.now(),
    });
    return result;
  }

  private async _invokeToolInternal(
    serverName: string,
    toolName: string,
    args: Record<string, unknown>,
  ): Promise<MCPToolResult> {
    const connection = this.connections.get(serverName);
    if (!connection) {
      return {
        content: [
          {
            type: "text",
            text: `MCP server "${serverName}" is not connected`,
          },
        ],
        isError: true,
      };
    }

    try {
      const result = (await this.sendRequest(serverName, "tools/call", {
        name: toolName,
        arguments: args,
      })) as { content?: MCPContentBlock[]; isError?: boolean };

      return {
        content: result?.content ?? [{ type: "text", text: "" }],
        isError: result?.isError ?? false,
      };
    } catch (err) {
      return {
        content: [
          {
            type: "text",
            text: `MCP tool call failed: ${err instanceof Error ? err.message : String(err)}`,
          },
        ],
        isError: true,
      };
    }
  }

  /**
   * List all resources exposed by a connected MCP server.
   * Resources are file-like data objects the server can serve.
   * Returns [] if server not connected or doesn't support resources.
   */
  async listResources(serverName: string): Promise<McpResource[]> {
    const connection = this.connections.get(serverName);
    if (!connection) return [];
    // Skip the call if the server didn't declare resources capability
    if (!connection.capabilities.resources) return [];
    try {
      const result = (await this.sendRequest(
        serverName,
        "resources/list",
        {},
      )) as {
        resources?: McpResource[];
      };
      return result?.resources?.slice(0, 50) ?? []; // cap at 50 per server
    } catch {
      return [];
    }
  }

  /**
   * Read a specific resource by URI.
   * Returns text content (capped at 50K chars) or null for binary/unavailable resources.
   */
  async readResource(serverName: string, uri: string): Promise<string | null> {
    const connection = this.connections.get(serverName);
    if (!connection) return null;
    try {
      const result = (await this.sendRequest(serverName, "resources/read", {
        uri,
      })) as {
        contents?: Array<{
          uri: string;
          mimeType?: string;
          text?: string;
          blob?: string;
        }>;
      };
      const content = result?.contents?.[0];
      if (!content) return null;
      if (content.text) return content.text.slice(0, 50_000);
      if (content.blob) return `[Binary resource: ${uri}]`;
      return null;
    } catch {
      return null;
    }
  }

  /**
   * List all prompt templates from a connected MCP server.
   */
  async listPrompts(serverName: string): Promise<McpPromptTemplate[]> {
    const connection = this.connections.get(serverName);
    if (!connection) return [];
    if (!connection.capabilities.prompts) return [];
    try {
      const result = (await this.sendRequest(
        serverName,
        "prompts/list",
        {},
      )) as {
        prompts?: McpPromptTemplate[];
      };
      return result?.prompts ?? [];
    } catch {
      return [];
    }
  }

  /**
   * Get a specific prompt template with arguments applied.
   * Returns the rendered prompt text or null if unavailable.
   */
  async getPrompt(
    serverName: string,
    promptName: string,
    args: Record<string, string> = {},
  ): Promise<string | null> {
    const connection = this.connections.get(serverName);
    if (!connection) return null;
    try {
      const result = (await this.sendRequest(serverName, "prompts/get", {
        name: promptName,
        arguments: args,
      })) as {
        messages?: Array<{
          role: string;
          content: { type: string; text?: string };
        }>;
      };
      return (
        result?.messages
          ?.filter((m) => m.content.type === "text")
          .map((m) => m.content.text ?? "")
          .join("\n") ?? null
      );
    } catch {
      return null;
    }
  }

  getConnectedServers(): string[] {
    return Array.from(this.connections.keys());
  }

  getCapabilities(serverName: string): MCPServerCapabilities {
    return this.connections.get(serverName)?.capabilities ?? {};
  }

  async disconnectAll(): Promise<void> {
    for (const name of Array.from(this.connections.keys())) {
      await this.disconnect(name);
    }
  }

  async reconnect(serverName: string): Promise<void> {
    const conn = this.connections.get(serverName);
    if (!conn) {
      throw new Error(
        `MCP server "${serverName}" not found in manager connections`,
      );
    }
    if (conn.sseConnection) {
      await conn.sseConnection.reconnect();
      const toolsResult = (await conn.sseConnection.sendRequestInternal(
        "tools/list",
        {},
      )) as { tools?: MCPTool[] };
      (conn.tools as MCPTool[]).length = 0;
      (conn.tools as MCPTool[]).push(...(toolsResult?.tools ?? []));
    } else {
      const config = conn.config;
      await this.disconnect(serverName);
      await this.connect(config);
    }
  }

  // ---- JSON-RPC helpers ------------------------------------------------

  private sendRequest(
    serverName: string,
    method: string,
    params: unknown,
  ): Promise<unknown> {
    const connection = this.connections.get(serverName);
    if (!connection) {
      return Promise.reject(
        new Error(`MCP server "${serverName}" is not connected`),
      );
    }

    // SSE transport: delegate to the SSE connection
    if (connection.sseConnection) {
      return connection.sseConnection.sendRequestInternal(method, params);
    }

    // Stdio transport
    if (!connection.process?.stdin) {
      return Promise.reject(
        new Error(`MCP server "${serverName}" is not connected`),
      );
    }

    const id = connection.nextId++;
    const message = JSON.stringify({
      jsonrpc: "2.0",
      id,
      method,
      params,
    });

    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (connection.pendingRequests.has(id)) {
          connection.pendingRequests.delete(id);
          reject(new Error(`MCP request ${method} timed out after 30s`));
        }
      }, 30_000);
      connection.pendingRequests.set(id, { resolve, reject, timer });
      connection.process!.stdin!.write(message + "\n");
    });
  }

  private sendNotification(
    serverName: string,
    method: string,
    params: unknown,
  ): void {
    const connection = this.connections.get(serverName);
    if (!connection?.process?.stdin) return;

    const message = JSON.stringify({
      jsonrpc: "2.0",
      method,
      params,
    });
    connection.process.stdin.write(message + "\n");
  }

  private processBuffer(connection: MCPConnection): void {
    const lines = connection.buffer.split("\n");
    // Keep the last incomplete line in the buffer.
    connection.buffer = lines.pop() ?? "";

    for (const line of lines) {
      const trimmed = line.trim();
      if (!trimmed) continue;
      try {
        const msg = JSON.parse(trimmed) as {
          id?: number | string;
          method?: string;
          result?: unknown;
          error?: { code: number; message: string };
          params?: unknown;
        };

        // Handle responses to our own outgoing requests.
        if (msg.id !== undefined && !msg.method) {
          const pending = connection.pendingRequests.get(msg.id as number);
          if (pending) {
            clearTimeout(pending.timer);
            connection.pendingRequests.delete(msg.id as number);
            if (msg.error) {
              pending.reject(
                new Error(`MCP error ${msg.error.code}: ${msg.error.message}`),
              );
            } else {
              pending.resolve(msg.result);
            }
          }
        }

        // Handle server-initiated requests (e.g. sampling/createMessage).
        else if (msg.method && msg.id !== undefined) {
          void this.handleServerRequest(
            connection,
            msg.id,
            msg.method,
            msg.params,
          );
        }

        // Handle server notifications (no id).
        else if (msg.method && msg.id === undefined) {
          this.handleServerNotification(connection, msg.method, msg.params);
        }
      } catch {
        // Malformed JSON — skip.
      }
    }
  }

  private async handleServerRequest(
    connection: MCPConnection,
    id: number | string,
    method: string,
    params: unknown,
  ): Promise<void> {
    if (method !== "sampling/createMessage") {
      // Respond with method-not-found for unknown methods.
      this.sendJsonRpcResponse(connection, id, null, {
        code: -32601,
        message: "Method not found",
      });
      return;
    }

    const req = params as {
      messages?: Array<{
        role: string;
        content: { type: string; text?: string };
      }>;
      maxTokens?: number;
    };

    const messages = (req.messages ?? []).map((m) => ({
      role: (m.role === "assistant" ? "assistant" : "user") as
        | "user"
        | "assistant",
      content: m.content?.text ?? "",
    }));

    try {
      const text = await this.onSamplingRequest?.(
        connection.config.name,
        messages,
        req.maxTokens ?? 1000,
      );
      if (text === undefined) {
        this.sendJsonRpcResponse(connection, id, null, {
          code: -32603,
          message: "Sampling not configured",
        });
        return;
      }
      this.sendJsonRpcResponse(connection, id, {
        role: "assistant",
        content: { type: "text", text },
        stopReason: "endTurn",
        model: "champ",
      });
    } catch (err) {
      this.sendJsonRpcResponse(connection, id, null, {
        code: -32603,
        message: err instanceof Error ? err.message : "Sampling failed",
      });
    }
  }

  private sendJsonRpcResponse(
    connection: MCPConnection,
    id: number | string,
    result: unknown,
    error?: { code: number; message: string },
  ): void {
    const msg = error
      ? { jsonrpc: "2.0", id, error }
      : { jsonrpc: "2.0", id, result };
    connection.process?.stdin?.write(JSON.stringify(msg) + "\n");
  }

  private handleServerNotification(
    _connection: MCPConnection,
    method: string,
    _params: unknown,
  ): void {
    // Log server notifications for debugging; extend as needed.
    console.log(`Champ MCP: server notification: ${method}`);
  }
}
