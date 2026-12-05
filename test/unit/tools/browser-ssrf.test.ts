import { describe, it, expect, beforeEach, vi } from "vitest";
import type { ToolExecutionContext } from "@/tools/types";

vi.mock("playwright", () => ({
  chromium: {
    launch: vi.fn(),
  },
}));

import { browserTool } from "@/tools/browser";
import { chromium } from "playwright";

describe("browser tool SSRF guard", () => {
  let mockContext: ToolExecutionContext;

  beforeEach(() => {
    vi.clearAllMocks();
    mockContext = {
      workspaceRoot: "/test/workspace",
      abortSignal: new AbortController().signal,
      reportProgress: vi.fn(),
      requestApproval: vi.fn(() => Promise.resolve(true)),
    };
  });

  it("rejects goto to loopback address without launching playwright", async () => {
    const result = await browserTool.execute(
      { action: "goto", url: "http://127.0.0.1:9222" },
      mockContext,
    );

    expect(result.success).toBe(false);
    expect(result.output).toMatch(/loopback|private|internal/i);
    expect(chromium.launch).not.toHaveBeenCalled();
  });

  it("rejects goto to file:// URLs without launching playwright", async () => {
    const result = await browserTool.execute(
      { action: "goto", url: "file:///etc/passwd" },
      mockContext,
    );

    expect(result.success).toBe(false);
    expect(result.output).toMatch(/scheme|http/i);
    expect(chromium.launch).not.toHaveBeenCalled();
  });

  it("blocks Playwright page.route requests and redirects targeting loopback/private URLs", async () => {
    const { createBrowserAdapter } = await import("@/tools/browser-adapters");
    let registeredRouteHandler:
      | ((route: {
          request(): { url(): string };
          continue(): Promise<void>;
          abort(errorCode?: string): Promise<void>;
        }) => Promise<void>)
      | undefined;

    const pageMock = {
      route: vi.fn(
        async (_pattern: string, handler: typeof registeredRouteHandler) => {
          registeredRouteHandler = handler;
        },
      ),
      goto: vi.fn(async () => undefined),
      url: vi.fn(() => "http://127.0.0.1:8080/internal"),
      screenshot: vi.fn(),
      click: vi.fn(),
      fill: vi.fn(),
      close: vi.fn(),
    };

    const adapter = createBrowserAdapter(
      {
        protocol: "playwright",
        webdriverUrl: "http://127.0.0.1:4444",
        playwrightBrowser: "chromium",
        capabilities: {},
        timeoutMs: 5000,
      },
      {
        importPlaywright: async () => ({
          chromium: {
            launch: async () => ({
              newPage: async () => pageMock,
              close: async () => undefined,
            }),
          },
        }),
      },
    );

    await expect(
      adapter.navigate("https://93.184.216.34/start"),
    ).rejects.toThrow(/Blocked redirect|loopback|private|Blocked/i);

    const abortMock = vi.fn().mockResolvedValue(undefined);
    const continueMock = vi.fn().mockResolvedValue(undefined);
    await registeredRouteHandler?.({
      request: () => ({ url: () => "http://169.254.169.254/latest/meta-data" }),
      abort: abortMock,
      continue: continueMock,
    });
    expect(abortMock).toHaveBeenCalledWith("blockedbyclient");
    expect(continueMock).not.toHaveBeenCalled();
  });

  it("rejects WebDriver post-navigation redirects to loopback/private URLs", async () => {
    const { createBrowserAdapter } = await import("@/tools/browser-adapters");
    const fetchMock = vi.fn(async (input: string | URL, init?: RequestInit) => {
      const target = String(input);
      const method = init?.method ?? "GET";
      if (target.endsWith("/session") && method === "POST") {
        return new Response(
          JSON.stringify({ value: { sessionId: "s1", capabilities: {} } }),
          { status: 200 },
        );
      }
      if (target.endsWith("/session/s1/url") && method === "GET") {
        return new Response(
          JSON.stringify({ value: "http://127.0.0.1:8080/internal" }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ value: null }), { status: 200 });
    });

    const adapter = createBrowserAdapter(
      {
        protocol: "webdriver",
        webdriverUrl: "http://127.0.0.1:4444",
        playwrightBrowser: "chromium",
        capabilities: {},
        timeoutMs: 5000,
      },
      { fetch: fetchMock as never },
    );

    await expect(
      adapter.navigate("https://93.184.216.34/start"),
    ).rejects.toThrow(/Redirect to blocked URL rejected/i);
  });
});
