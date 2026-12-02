import { describe, it, expect, vi } from "vitest";
import { createFetchUrlTool, fetchUrlTool } from "@/tools/fetch-url";
import type { ToolExecutionContext } from "@/tools/types";

describe("fetch_url URL guard", () => {
  const mockContext: ToolExecutionContext = {
    workspaceRoot: "/test/workspace",
    abortSignal: new AbortController().signal,
    reportProgress: vi.fn(),
    requestApproval: vi.fn(() => Promise.resolve(true)),
  };

  it("rejects non-http schemes with the established message", async () => {
    const result = await fetchUrlTool.execute(
      { url: "file:///etc/passwd" },
      mockContext,
    );
    expect(result.success).toBe(false);
    expect(result.output).toContain(
      "Only http:// and https:// URLs are allowed",
    );
  });

  it("rejects loopback addresses with the established message", async () => {
    const result = await fetchUrlTool.execute(
      { url: "http://127.0.0.1:8080/admin" },
      mockContext,
    );
    expect(result.success).toBe(false);
    expect(result.output).toContain("internal/private network addresses");
  });

  it("rejects link-local metadata endpoints", async () => {
    const result = await fetchUrlTool.execute(
      { url: "http://169.254.169.254/latest/meta-data" },
      mockContext,
    );
    expect(result.success).toBe(false);
    expect(result.output).toContain("internal/private network addresses");
  });

  it("rejects unparseable URLs with the established message", async () => {
    const result = await fetchUrlTool.execute(
      { url: "not-a-url" },
      mockContext,
    );
    expect(result.success).toBe(false);
    expect(result.output).toBe('Error: Invalid URL "not-a-url"');
  });

  it("blocks redirects to localhost and private IPv4/IPv6 addresses", async () => {
    for (const redirectTarget of [
      "http://127.0.0.1:8080/secret",
      "http://10.0.0.5/internal",
      "http://[::1]:3000/admin",
    ]) {
      const calls: Array<{ url: string; init?: RequestInit }> = [];
      const tool = createFetchUrlTool({
        fetchImpl: (async (input: RequestInfo | URL, init?: RequestInit) => {
          calls.push({ url: String(input), init });
          return new Response(null, {
            status: 302,
            headers: { location: redirectTarget },
          });
        }) as typeof fetch,
      });

      const result = await tool.execute(
        { url: "https://93.184.216.34/start" },
        mockContext,
      );

      expect(result.success, redirectTarget).toBe(false);
      expect(result.output).toContain("Redirect blocked");
      expect(calls).toHaveLength(1);
      expect(calls[0].init?.redirect).toBe("manual");
    }
  });

  it("streams response and stops reading once the 20KB byte limit is reached", async () => {
    let chunksPulled = 0;
    let cancelled = false;
    const stream = new ReadableStream<Uint8Array>({
      pull(controller) {
        chunksPulled++;
        if (chunksPulled > 20) {
          controller.close();
          return;
        }
        controller.enqueue(new Uint8Array(8_000).fill(65)); // 8KB of 'A'
      },
      cancel() {
        cancelled = true;
      },
    });

    const tool = createFetchUrlTool({
      fetchImpl: (async () =>
        new Response(stream, {
          status: 200,
          headers: { "content-type": "text/plain" },
        })) as typeof fetch,
    });

    const result = await tool.execute(
      { url: "https://93.184.216.34/huge" },
      mockContext,
    );

    expect(result.success).toBe(true);
    expect(result.output).toContain("truncated at 20KB");
    expect(cancelled).toBe(true);
    expect(chunksPulled).toBeLessThan(6);
  });
});
