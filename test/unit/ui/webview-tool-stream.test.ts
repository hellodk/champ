import { describe, expect, it, vi } from "vitest";
import { ThinkingTagRouter } from "@/providers/thinking-tag-router";
import { EditReviewTracker } from "@/agent/edit-review-tracker";
import { forwardStreamDeltaToWebview } from "@/ui/webview-tool-stream";

describe("webview-tool-stream", () => {
  it("posts streamDelta for plain text chunks", () => {
    const postMessage = vi.fn();
    const editTracker = new EditReviewTracker();
    forwardStreamDeltaToWebview(
      {
        thinkingTagRouter: new ThinkingTagRouter(),
        editTracker,
        diffOverlayController: null,
        postMessage,
        emitEditSummary: () => {},
      },
      { type: "text", text: "hello" },
    );
    expect(postMessage).toHaveBeenCalledWith(
      expect.objectContaining({ type: "streamDelta", text: "hello" }),
    );
  });

  it("ends stream on error delta", () => {
    const postMessage = vi.fn();
    forwardStreamDeltaToWebview(
      {
        thinkingTagRouter: new ThinkingTagRouter(),
        editTracker: new EditReviewTracker(),
        diffOverlayController: null,
        postMessage,
        onStreamError: vi.fn(),
        emitEditSummary: () => {},
      },
      { type: "error", error: "boom" },
    );
    expect(postMessage).toHaveBeenCalledWith(
      expect.objectContaining({ type: "error", message: "boom" }),
    );
    expect(postMessage).toHaveBeenCalledWith(
      expect.objectContaining({ type: "streamEnd" }),
    );
  });
});
