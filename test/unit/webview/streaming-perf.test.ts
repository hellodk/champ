import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

/**
 * Regression guards for #110 (webview streaming perf):
 * - stream deltas must be rAF-batched, not rendered per token
 * - per-delta document-wide scans (injectRunButtons) must be gone
 * - highlight.js must not be eagerly loaded as a script tag
 */

const ROOT = path.resolve(__dirname, "../../..");
const BOOTSTRAP_SRC = readFileSync(
  path.join(ROOT, "webview-ui/src/chat-shell-bootstrap.ts"),
  "utf8",
);
const PROVIDER = readFileSync(
  path.join(ROOT, "src/ui/chat-view-provider.ts"),
  "utf8",
);
const COMPONENTS_JS = readFileSync(
  path.join(ROOT, "webview-ui/dist/components.js"),
  "utf8",
);
const COMPOSER_INPUT_SRC = readFileSync(
  path.join(ROOT, "webview-ui/src/chat-composer-input.ts"),
  "utf8",
);
const MESSAGE_STREAM_SRC = readFileSync(
  path.join(ROOT, "webview-ui/src/chat-message-stream.tsx"),
  "utf8",
);
const EXTENSION_LISTENER_SRC = readFileSync(
  path.join(ROOT, "webview-ui/src/chat-extension-message-listener.ts"),
  "utf8",
);

describe("streaming render batching (#110)", () => {
  it("appendStreamDelta buffers and defers to the rAF scheduler", () => {
    const fn = MESSAGE_STREAM_SRC.slice(
      MESSAGE_STREAM_SRC.indexOf("function appendStreamDelta"),
      MESSAGE_STREAM_SRC.indexOf("function appendThinking"),
    );
    expect(fn).toContain("scheduleStreamRender(false)");
    expect(fn).not.toContain(".innerHTML = renderMarkdown(");
    expect(fn).not.toContain("applyHighlightToBlock");
  });

  it("mid-stream renders skip highlighting; final pass highlights once", () => {
    const fn = MESSAGE_STREAM_SRC.slice(
      MESSAGE_STREAM_SRC.indexOf("function flushStreamRender"),
      MESSAGE_STREAM_SRC.indexOf("function activateMessageEdit"),
    );
    expect(fn).toContain("isFinal");
    expect(fn).toMatch(
      /if \(isFinal\) \{\s*\n\s*highlightPendingBlocks\(body\);/,
    );
  });

  it("streamDelta message path performs no per-delta run-button scan", () => {
    const start = EXTENSION_LISTENER_SRC.indexOf('case "streamDelta"');
    const caseBody = EXTENSION_LISTENER_SRC.slice(
      start,
      EXTENSION_LISTENER_SRC.indexOf('case "streamEnd"'),
    );
    expect(caseBody).not.toContain("injectRunButtons()");
    const endCase = EXTENSION_LISTENER_SRC.slice(
      EXTENSION_LISTENER_SRC.indexOf('case "streamEnd"'),
      EXTENSION_LISTENER_SRC.indexOf('case "streamEnd"') + 1200,
    );
    expect(endCase).toContain("scheduleStreamRender(true)");
  });
});

describe("lazy highlight.js (#110)", () => {
  it("provider no longer emits an eager hljs script tag", () => {
    expect(PROVIDER).not.toContain(
      `<script nonce="\${nonce}" src="\${hljsUri}">`,
    );
    expect(PROVIDER).toContain("__CHAMP_HLJS_SRC__");
  });

  it("components.js loads hljs lazily on first highlight need", () => {
    expect(BOOTSTRAP_SRC).not.toContain("highlightPendingBlocks");
    expect(COMPONENTS_JS).toContain("__CHAMP_HLJS_SRC__");
    expect(COMPONENTS_JS).toContain('document.createElement("script")');
  });
});

describe("stale-stream watchdog (#132)", () => {
  it("streamEnd clears streaming BEFORE the render/finalize steps", () => {
    const start = EXTENSION_LISTENER_SRC.indexOf('case "streamEnd"');
    const caseBody = EXTENSION_LISTENER_SRC.slice(start, start + 1200);
    expect(caseBody.indexOf("setStreaming(false);")).toBeLessThan(
      caseBody.indexOf("scheduleStreamRender(true)"),
    );
  });

  it("the error message path force-exits streaming as a safety net", () => {
    const start = EXTENSION_LISTENER_SRC.indexOf('case "error"');
    const caseBody = EXTENSION_LISTENER_SRC.slice(
      start,
      EXTENSION_LISTENER_SRC.indexOf('case "modeChanged"'),
    );
    expect(caseBody).toContain("setStreaming(false)");
  });

  it("arms a watchdog on stream start and resets it on deltas", () => {
    expect(MESSAGE_STREAM_SRC).toContain("STREAM_WATCHDOG_MS");
    expect(MESSAGE_STREAM_SRC).toContain("function armStreamingWatchdog");
    expect(MESSAGE_STREAM_SRC).toContain("function clearStreamingWatchdog");
    expect(
      MESSAGE_STREAM_SRC.slice(
        MESSAGE_STREAM_SRC.indexOf("function appendStreamDelta"),
        MESSAGE_STREAM_SRC.indexOf("function appendThinking"),
      ),
    ).toContain("armStreamingWatchdog()");
  });

  it("setStreaming toggles the stream watchdog via chat-composer-input", () => {
    const fn = COMPOSER_INPUT_SRC.slice(
      COMPOSER_INPUT_SRC.indexOf("function setStreaming"),
      COMPOSER_INPUT_SRC.indexOf("function sendCurrentInput"),
    );
    expect(fn).toContain("armStreamingWatchdog");
    expect(fn).toContain("clearStreamingWatchdog");
    expect(BOOTSTRAP_SRC).toContain("createComposerInputController");
  });
});
