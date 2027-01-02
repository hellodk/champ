/**
 * Public, versioned contract for the subprocess JSON-RPC transport.
 *
 * This module is the single place consumers look up method names, error
 * codes and the protocol version. It deliberately reuses the server-side
 * types so the client and server cannot drift apart silently.
 */
import {
  RPC_PROTOCOL_VERSION,
  type RpcNotification,
  type RpcResponse,
} from "../cli/rpc";
import type { TurnStatus } from "../cli/turn-runtime";
import type { ToolCall } from "../providers/types";

export type { RpcNotification, RpcResponse } from "../cli/rpc";

/** Must match the version advertised by `get_state`. */
export const SDK_PROTOCOL_VERSION = RPC_PROTOCOL_VERSION;

export const RPC_METHODS = [
  "prompt",
  "abort",
  "get_state",
  "get_session",
  "set_model",
  "set_mode",
  "approve_tool",
  "list_tools",
] as const;
export type RpcMethod = (typeof RPC_METHODS)[number];

/** Documented on Rust `champ --rpc` only — see `test/fixtures/rpc/rpc-contract-v1.json`. */
export const RPC_EXTENSION_METHODS = [
  "compact",
  "list_models",
  "list_mcp",
  "list_lsp",
  "load_session",
  "hydrate_transcript",
  "get_capabilities",
  "set_plan_mode",
  "rewind",
  "search_sessions",
  "fork_session",
  "steer",
] as const;

export const RPC_NOTIFICATIONS = [
  "message.delta",
  "tool.started",
  "tool.completed",
  "tool.failed",
  "usage",
  "error",
  "approval.required",
  "turn.done",
] as const;
export type RpcNotificationMethod = (typeof RPC_NOTIFICATIONS)[number];

export const RPC_ERROR_CODES = {
  invalidParams: "invalid_params",
  unknownMethod: "unknown_method",
  busy: "busy",
  noPendingApproval: "no_pending_approval",
  internalError: "internal_error",
  /** Raised locally by the SDK when the server advertises a foreign version. */
  protocolMismatch: "protocol_mismatch",
} as const;
export type RpcErrorCode =
  (typeof RPC_ERROR_CODES)[keyof typeof RPC_ERROR_CODES];

export interface PromptResult {
  text: string;
  status: TurnStatus;
  aborted: boolean;
  error?: string;
}
export interface AbortResult {
  aborted: boolean;
}
export interface StateResult {
  protocol: number;
  busy: boolean;
  aborting: boolean;
  [key: string]: unknown;
}
export interface SessionResult {
  [key: string]: unknown;
}
export interface SetModelResult {
  [key: string]: unknown;
}
export interface SetModeResult {
  mode: string;
  [key: string]: unknown;
}
export interface ApproveToolResult {
  approved: boolean;
}
export interface ToolSummary {
  name: string;
  description?: string;
}
export interface ListToolsResult {
  tools: ToolSummary[];
}

export interface MethodResultMap {
  prompt: PromptResult;
  abort: AbortResult;
  get_state: StateResult;
  get_session: SessionResult;
  set_model: SetModelResult;
  set_mode: SetModeResult;
  approve_tool: ApproveToolResult;
  list_tools: ListToolsResult;
}

export interface NotificationParamsMap {
  "message.delta": { text: string };
  "tool.started": {
    id: string;
    name: string;
    arguments: Record<string, unknown>;
  };
  "tool.completed": { id: string; name: string; output: unknown };
  "tool.failed": { id: string; name: string; output: unknown };
  usage: {
    inputTokens?: number;
    outputTokens?: number;
    promptTokens?: number;
    completionTokens?: number;
    totalTokens?: number;
    cacheReadTokens?: number;
    cacheCreationTokens?: number;
    estimatedCostUsd?: number;
    cumulativeCostUsd?: number;
  };
  error: { message: string };
  "approval.required": { token: string; description: string };
  "turn.done": { id?: string | number; status: TurnStatus; error?: string };
}

/** Narrow a parsed JSON value to a server response. */
export function isRpcResponse(value: unknown): value is RpcResponse {
  if (typeof value !== "object" || value === null) return false;
  const candidate = value as Partial<RpcResponse>;
  if (!(
    typeof candidate.id === "string" ||
    typeof candidate.id === "number" ||
    candidate.id === undefined
  )) {
    return false;
  }
  if (candidate.ok === true) {
    return typeof candidate.result === "object" && candidate.result !== null;
  }
  if (candidate.ok === false) {
    return typeof candidate.error === "object" && candidate.error !== null;
  }
  return false;
}

/** Narrow a parsed JSON value to a server notification. */
export function isRpcNotification(value: unknown): value is RpcNotification {
  if (typeof value !== "object" || value === null) return false;
  const candidate = value as Partial<RpcNotification>;
  return (
    typeof candidate.method === "string" &&
    typeof candidate.params === "object" &&
    candidate.params !== null
  );
}

/** Reject a foreign protocol version instead of guessing at the shape. */
export function assertProtocolVersion(result: StateResult): void {
  if (result.protocol !== SDK_PROTOCOL_VERSION) {
    throw Object.assign(
      new Error(
        `RPC protocol mismatch: server ${String(result.protocol)}, SDK ${SDK_PROTOCOL_VERSION}`,
      ),
      { code: RPC_ERROR_CODES.protocolMismatch },
    );
  }
}

/** Typed notification helper used by SDK consumers. */
export function isTypedNotification<K extends RpcNotificationMethod>(
  notification: RpcNotification,
  method: K,
): notification is { method: K; params: NotificationParamsMap[K] } {
  return notification.method === method;
}

export type { ToolCall, TurnStatus };
