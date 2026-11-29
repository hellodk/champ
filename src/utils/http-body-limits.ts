/**
 * Bounded HTTP body helpers.
 *
 * Remote responses are untrusted and must never be buffered without a limit.
 * These helpers stop reading at a byte cap and expose whether the payload was
 * truncated so callers can fail closed instead of parsing a partial body.
 */

export interface CappedText {
  text: string;
  truncated: boolean;
}

/**
 * Read at most `maxBytes` from a streaming response body. No more than the
 * cap is ever buffered in memory.
 */
export async function readCappedText(
  response: Response,
  maxBytes: number,
): Promise<CappedText> {
  if (!response.body) {
    const text = await response.text();
    const bytes = Buffer.byteLength(text, "utf-8");
    return {
      text: bytes > maxBytes ? text.slice(0, maxBytes) : text,
      truncated: bytes > maxBytes,
    };
  }

  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let text = "";
  let received = 0;
  let truncated = false;

  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;

      const remaining = maxBytes - received;
      if (value.byteLength > remaining) {
        if (remaining > 0) {
          text += decoder.decode(value.slice(0, remaining), { stream: true });
        }
        truncated = true;
        await reader.cancel();
        break;
      }

      received += value.byteLength;
      text += decoder.decode(value, { stream: true });
    }
  } finally {
    reader.releaseLock();
  }

  if (!truncated) text += decoder.decode();
  return { text, truncated };
}

/**
 * Append a chunk to a partially buffered line, refusing to grow past `maxBytes`.
 */
export function appendCappedText(
  current: string,
  chunk: string,
  maxBytes: number,
): string {
  const next = current + chunk;
  if (Buffer.byteLength(next, "utf-8") > maxBytes) {
    throw new Error(
      `Buffered response line exceeds the ${maxBytes} byte limit`,
    );
  }
  return next;
}

/** Parse a capped JSON body, returning null when the body was truncated or invalid. */
export async function readCappedJson(
  response: Response,
  maxBytes: number,
): Promise<unknown | null> {
  const { text, truncated } = await readCappedText(response, maxBytes);
  if (truncated) return null;
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return null;
  }
}
