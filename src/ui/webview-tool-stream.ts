/**
 * Maps agent StreamDelta events to extension→webview messages (W-WV W.2).
 */
import {
  createStreamDelta,
  createStreamEnd,
  createThinkingDelta,
  createToolCallStart,
  createToolCallResult,
  createTerminalOutputChunk,
  createError,
  type ExtensionToWebviewMessage,
} from "./messages";
import type { StreamDelta, TokenUsage } from "../providers/types";
import type { ThinkingTagRouter } from "../providers/thinking-tag-router";
import type {
  EditReviewTracker,
  EditRecord,
} from "../agent/edit-review-tracker";
import type { DiffOverlayController } from "./diff-overlay-controller";

export type WebviewStreamForwardDeps = {
  thinkingTagRouter: ThinkingTagRouter;
  editTracker: EditReviewTracker;
  diffOverlayController: DiffOverlayController | null;
  postMessage: (message: ExtensionToWebviewMessage) => void;
  onStreamError?: (error: string) => void;
  onStreamDone?: (usage?: TokenUsage) => void;
  emitEditSummary: (edits: EditRecord[]) => void;
};

function cleanAnswerChunk(text: string): string {
  return text
    .replace(/<｜[^｜]*｜>/g, "")
    .replace(/```json\s*\{[\s\S]*?\}\s*```/g, "");
}

/** Translate an internal StreamDelta into one or more webview messages. */
export function forwardStreamDeltaToWebview(
  deps: WebviewStreamForwardDeps,
  delta: StreamDelta,
): void {
  const {
    thinkingTagRouter,
    editTracker,
    diffOverlayController,
    postMessage,
    onStreamError,
    onStreamDone,
    emitEditSummary,
  } = deps;

  switch (delta.type) {
    case "text":
      if (delta.text) {
        const routed = thinkingTagRouter.push(delta.text);
        if (routed.reasoning) {
          postMessage(createThinkingDelta(routed.reasoning));
        }
        if (routed.answer) {
          const cleaned = cleanAnswerChunk(routed.answer);
          if (cleaned) postMessage(createStreamDelta(cleaned));
        }
      }
      break;
    case "reasoning":
      if (delta.text) {
        postMessage(createThinkingDelta(delta.text));
      }
      break;
    case "tool_call_start":
      if (delta.toolCall) {
        postMessage(
          createToolCallStart(delta.toolCall.name, delta.toolCall.arguments),
        );
      }
      break;
    case "tool_call_end":
      if (delta.toolName) {
        postMessage(
          createToolCallResult(
            delta.toolName,
            delta.toolResult ?? "",
            delta.toolSuccess ?? true,
          ),
        );
      }
      if (delta.fileEditDiff) {
        postMessage({
          type: "fileEditDiff",
          path: delta.fileEditDiff.path,
          oldContent: delta.fileEditDiff.oldContent,
          newContent: delta.fileEditDiff.newContent,
        });
      }
      break;
    case "terminal_chunk":
      postMessage(
        createTerminalOutputChunk(delta.executionId, delta.chunk, delta.done),
      );
      break;
    case "done": {
      console.log("[champ] stream end (done)");
      const flushed = thinkingTagRouter.end();
      if (flushed.reasoning) {
        postMessage(createThinkingDelta(flushed.reasoning));
      }
      if (flushed.answer) {
        const cleaned = cleanAnswerChunk(flushed.answer);
        if (cleaned) postMessage(createStreamDelta(cleaned));
      }
      postMessage(createStreamEnd(delta.usage));
      const editRecords = editTracker.flush();
      emitEditSummary(editRecords);
      editTracker.reset();
      onStreamDone?.(delta.usage);
      if (diffOverlayController && editRecords.length > 0) {
        for (const record of editRecords) {
          diffOverlayController.registerEdit({
            path: record.path,
            oldContent: record.oldContent,
            newContent: record.newContent,
          });
        }
      }
      break;
    }
    case "error":
      if (delta.error) {
        console.log(`[champ] stream end (error=${delta.error})`);
        postMessage(createError(delta.error));
        onStreamError?.(delta.error);
        postMessage(createStreamEnd());
      }
      break;
    default:
      break;
  }
}
