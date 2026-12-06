/**
 * Bounded HTTP body helpers.
 *
 * Remote responses are untrusted and must never be buffered without a limit.
 * These helpers stop reading at a byte cap and expose whether the payload was
 * truncated so callers can fail closed instead of parsing a partial body.
 */

export const MAX_PROVIDER_ERROR_BODY_BYTES = 8 * 1024;
const MAX_PROVIDER_ERROR_DETAIL_CHARS = 1000;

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

/** Scrub credential-bearing lines and inline tokens from provider error bodies. */
export function sanitizeProviderErrorDetail(
  text: string,
  maxChars = MAX_PROVIDER_ERROR_DETAIL_CHARS,
): string {
  const cleaned = text
    .split(/\r?\n/)
    .filter(
      (line) =>
        !/api[_-]?key|authorization|bearer|token|secret|password/i.test(line),
    )
    .join(" ")
    .replace(/\bsk-[A-Za-z0-9_-]{8,}/g, "[redacted]")
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]{6,}/gi, "Bearer [redacted]")
    .replace(/\b([a-z][a-z0-9+.-]*:\/\/)[^\s/@:]+:[^\s/@]+@/gi, "$1[redacted]@")
    .replace(/\s+/g, " ")
    .trim();
  if (cleaned.length <= maxChars) return cleaned;
  return `${cleaned.slice(0, maxChars - 1)}…`;
}

/**
 * Bounded read of a provider error body. Stops buffering at `maxBytes`,
 * extracts structured diagnostic messages when JSON fits, and redacts credentials.
 */
export async function readProviderErrorDetail(
  response: Response,
  maxBytes = MAX_PROVIDER_ERROR_BODY_BYTES,
): Promise<string> {
  let raw = "";
  let truncated = false;
  try {
    const capped = await readCappedText(response, maxBytes);
    raw = capped.text;
    truncated = capped.truncated;
  } catch {
    return "";
  }
  if (!raw) return "";
  try {
    const parsed = JSON.parse(raw) as {
      error?: { message?: unknown } | string;
      message?: unknown;
      detail?: unknown;
    };
    const candidates = [
      typeof parsed.error === "object" ? parsed.error?.message : parsed.error,
      parsed.message,
      parsed.detail,
    ];
    for (const candidate of candidates) {
      if (typeof candidate === "string" && candidate.trim()) {
        const sanitized = sanitizeProviderErrorDetail(candidate);
        return truncated && sanitized && !sanitized.endsWith("…")
          ? `${sanitized}…`
          : sanitized;
      }
    }
  } catch {
    // Plain-text or truncated JSON bodies still return a bounded sanitized snippet.
  }
  const sanitized = sanitizeProviderErrorDetail(raw);
  return truncated && sanitized && !sanitized.endsWith("…")
    ? `${sanitized}…`
    : sanitized;
}
