/**
 * Chat sidebar turn runtime — implemented by in-process AgentController (default)
 * and RpcAgentAdapter when `champ.experimental.rustAgent` is enabled (MR-2).
 */
import type { ContentBlock, LLMMessage, StreamDelta } from "../providers/types";
import type {
  AgentMode,
  AgentStatusListener,
  ProcessMessageOptions,
  ProcessMessageResult,
} from "./agent-controller";
import type { EditReviewTracker } from "./edit-review-tracker";

export interface ChatAgentHost {
  getMode(): AgentMode;
  getHistory(): LLMMessage[];
  truncateHistory(from: number): void;
  setMode(mode: AgentMode): void | Promise<void>;
  onStreamDelta(listener: (delta: StreamDelta) => void): () => void;
  onStatusEvent?(listener: AgentStatusListener): () => void;
  processMessage(
    userText: string | ContentBlock[],
    options?: ProcessMessageOptions,
  ): Promise<ProcessMessageResult>;
  reset(): void;
  setEditReviewTracker?(tracker: EditReviewTracker): void;
  getBudget?(): import("../config/budget").BudgetEnforcer | undefined;
  /** RPC path: cancel in-flight `prompt` via `abort` (optional). */
  abortTurn?(): Promise<void>;
}
