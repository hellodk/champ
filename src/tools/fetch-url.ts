/**
 * fetch_url: fetch a public URL and return guarded, citable text.
 *
 * SSRF protection stays in the shared url-guard. Remote content is passed
 * through PromptGuard before it can enter model context, and the page gets a
 * stable [S#] source id shared with web_search citations.
 */
import { PromptGuard } from "../safety/prompt-guard";
import {
  formatIstTimestamp,
  WebSourceRegistry,
  type WebSource,
} from "./web-sources";
import type { Tool, ToolResult, ToolExecutionContext } from "./types";
import { validatePublicHttpUrlAsync } from "../utils/url-guard";

const MAX_BYTES = 20_000;
const MAX_REDIRECTS = 5;
const TIMEOUT_MS = 15_000;

async function readResponseLimited(
  response: Response,
  maxBytes: number,
): Promise<{ raw: string; truncated: boolean }> {
  const body = response.body;
  if (body && typeof body.getReader === "function") {
    const reader = body.getReader();
    const chunks: Uint8Array[] = [];
    let totalBytes = 0;
    let truncated = false;
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (!value || value.byteLength === 0) continue;
        const remaining = maxBytes - totalBytes;
        if (value.byteLength >= remaining) {
          if (remaining > 0) {
            chunks.push(value.subarray(0, remaining));
            totalBytes += remaining;
          }
          if (value.byteLength > remaining) {
            truncated = true;
          } else {
            // Check whether there is any trailing byte only if needed, or stop at limit.
            const peek = await reader.read();
            if (!peek.done && peek.value && peek.value.byteLength > 0) {
              truncated = true;
            }
          }
          await reader.cancel().catch(() => {});
          break;
        }
        chunks.push(value);
        totalBytes += value.byteLength;
      }
    } finally {
      reader.releaseLock();
    }
    const merged = new Uint8Array(totalBytes);
    let offset = 0;
    for (const chunk of chunks) {
      merged.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return {
      raw: new TextDecoder("utf-8", { fatal: false }).decode(merged),
      truncated,
    };
  }

  const buffer = await response.arrayBuffer();
  const truncated = buffer.byteLength > maxBytes;
  const sliced = truncated ? buffer.slice(0, maxBytes) : buffer;
  return {
    raw: new TextDecoder("utf-8", { fatal: false }).decode(sliced),
    truncated,
  };
}

/** Strip script/style blocks then all remaining HTML tags. */
function stripHtml(html: string): string {
  return html
    .replace(/<script\b[^<]*(?:(?!<\/script>)<[^<]*)*<\/script>/gi, "")
    .replace(/<style\b[^<]*(?:(?!<\/style>)<[^<]*)*<\/style>/gi, "")
    .replace(/<[^>]+>/g, " ")
    .replace(/&nbsp;/g, " ")
    .replace(/&amp;/g, "&")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/\s{3,}/g, "\n\n")
    .trim();
}

export interface FetchUrlToolOptions {
  guard?: Pick<PromptGuard, "check">;
  sources?: WebSourceRegistry;
  fetchImpl?: typeof fetch;
  now?: () => number;
}

export function createFetchUrlTool(options: FetchUrlToolOptions = {}): Tool {
  return {
    name: "fetch_url",
    description:
      "Fetch the content of a public HTTP(S) URL and return its text with a citable [S#] source id. HTML is stripped and remote content is screened for prompt injection. Limited to 20KB.",
    parameters: {
      type: "object",
      properties: {
        url: {
          type: "string",
          description: "The URL to fetch (must be http:// or https://)",
        },
      },
      required: ["url"],
    },
    requiresApproval: false,

    async execute(
      args: Record<string, unknown>,
      context: ToolExecutionContext,
    ): Promise<ToolResult> {
      const url = args.url as string;

      // Shared SSRF guard: scheme, loopback, mDNS, private-range and DNS resolution rules.
      const verdict = await validatePublicHttpUrlAsync(url);
      if (!verdict.ok) {
        return { success: false, output: `Error: ${verdict.reason}` };
      }

      const controller = new AbortController();
      const timer = setTimeout(() => controller.abort(), TIMEOUT_MS);
      const onParentAbort = (): void => controller.abort();
      if (context.abortSignal?.aborted) controller.abort();
      context.abortSignal?.addEventListener("abort", onParentAbort, {
        once: true,
      });
      const doFetch = options.fetchImpl ?? fetch;

      try {
        let currentUrl = url;
        let response: Response | null = null;

        for (let hop = 0; hop <= MAX_REDIRECTS; hop++) {
          const hopResponse = await doFetch(currentUrl, {
            signal: controller.signal,
            redirect: "manual",
            headers: {
              "User-Agent": "Champ-AI-Agent/1.0 (documentation-fetcher)",
            },
          });

          if (hopResponse.status >= 300 && hopResponse.status < 400) {
            const location = hopResponse.headers.get("location");
            await hopResponse.body?.cancel?.().catch(() => {});
            if (!location) {
              return {
                success: false,
                output: `Error: HTTP ${hopResponse.status} redirect without Location header from ${currentUrl}`,
              };
            }
            if (hop === MAX_REDIRECTS) {
              return {
                success: false,
                output: `Error: Too many redirects (max ${MAX_REDIRECTS}) fetching ${url}`,
              };
            }
            let nextUrl: string;
            try {
              nextUrl = new URL(location, currentUrl).toString();
            } catch {
              return {
                success: false,
                output: `Error: Invalid redirect Location "${location}" from ${currentUrl}`,
              };
            }
            const redirectVerdict = await validatePublicHttpUrlAsync(nextUrl);
            if (!redirectVerdict.ok) {
              return {
                success: false,
                output: `Error: Redirect blocked: ${redirectVerdict.reason}`,
              };
            }
            currentUrl = nextUrl;
            continue;
          }

          if (hopResponse.url && hopResponse.url !== currentUrl) {
            const finalVerdict = await validatePublicHttpUrlAsync(
              hopResponse.url,
            );
            if (!finalVerdict.ok) {
              await hopResponse.body?.cancel?.().catch(() => {});
              return {
                success: false,
                output: `Error: Redirect blocked: ${finalVerdict.reason}`,
              };
            }
            currentUrl = hopResponse.url;
          }

          response = hopResponse;
          break;
        }

        if (!response) {
          return {
            success: false,
            output: `Error: Too many redirects fetching ${url}`,
          };
        }

        if (!response.ok) {
          await response.body?.cancel?.().catch(() => {});
          return {
            success: false,
            output: `Error: HTTP ${response.status} ${response.statusText} fetching ${currentUrl}`,
          };
        }

        const contentType = response.headers.get("content-type") ?? "";
        const { raw, truncated: streamTruncated } = await readResponseLimited(
          response,
          MAX_BYTES,
        );
        const text = contentType.includes("text/html") ? stripHtml(raw) : raw;
        const truncated = streamTruncated || text.length > MAX_BYTES;
        const body = truncated
          ? text.slice(0, MAX_BYTES) + "\n\n[... truncated at 20KB ...]"
          : text;

        const now = options.now ?? Date.now;
        const registry = options.sources ?? new WebSourceRegistry();
        const source: WebSource = registry.register({
          title: currentUrl,
          url: currentUrl,
          snippet: body.slice(0, 240),
          retrievedAt: new Date(now()).toISOString(),
        });

        // Never hand untrusted page content to the model when it contains an
        // injection attempt. The source id is still recorded for the user.
        const guard = options.guard ?? new PromptGuard();
        const check = guard.check(body);
        if (!check.safe) {
          return {
            success: false,
            output: [
              `Error: content from ${currentUrl} was blocked by PromptGuard (${check.category ?? "prompt_injection"}); nothing was added to context.`,
              `[Source ${source.id}]`,
              ...registry.formatCitations([source]).split("\n"),
            ].join("\n"),
          };
        }

        const lines = [
          `[${source.id}] URL: ${currentUrl}`,
          `Status: ${response.status}`,
          `Content-Type: ${contentType}`,
          `Retrieved: ${formatIstTimestamp(source.retrievedAt)}`,
        ];
        if (truncated) lines.push("Note: Content truncated at 20KB");
        lines.push("", body, registry.formatCitations([source]));

        return { success: true, output: lines.join("\n") };
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (msg.includes("abort") || msg.includes("AbortError")) {
          return {
            success: false,
            output: `Error: Request timed out or was cancelled fetching ${url}`,
          };
        }
        return { success: false, output: `Error fetching ${url}: ${msg}` };
      } finally {
        clearTimeout(timer);
        context.abortSignal?.removeEventListener("abort", onParentAbort);
      }
    },
  };
}

/** Default instance used by the extension until a shared registry is wired. */
export const fetchUrlTool: Tool = createFetchUrlTool();
