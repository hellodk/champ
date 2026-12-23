/**
 * Unit tests for Playwright DNS rebinding protection:
 * - Chromium `--host-resolver-rules` blocks local/mDNS names in-browser.
 * - Validated public hostnames are IP-pinned for the session and fulfilled via
 *   the pinned IP, so mid-session DNS rebinding to private/link-local IPs
 *   cannot occur.
 */
import { describe, expect, it, vi } from "vitest";
import {
  createBrowserAdapter,
  readBrowserSettings,
  type DnsLookupFn,
  type PinnedRequestFn,
} from "@/tools/browser-adapters";
import { resolvePublicHttpUrl } from "@/utils/url-guard";

type RouteHandler = (route: {
  request(): {
    url(): string;
    method?(): string;
    headers?(): Record<string, string>;
    postDataBuffer?(): Buffer | null;
  };
  continue(): Promise<void>;
  abort(errorCode?: string): Promise<void>;
  fulfill?(response: {
    status?: number;
    headers?: Record<string, string>;
    body?: Buffer | string;
  }): Promise<void>;
}) => Promise<void> | void;

type WebSocketRouteHandler = (ws: {
  url(): string;
  connectToServer(): unknown;
  close(options?: { code?: number; reason?: string }): Promise<void>;
}) => Promise<void> | void;

function makePlaywrightHarness(deps: {
  lookupDns?: DnsLookupFn;
  pinnedRequest?: PinnedRequestFn;
  browserName?: "chromium" | "firefox";
}) {
  let registeredHandler: RouteHandler | undefined;
  let registeredWsHandler: WebSocketRouteHandler | undefined;
  let currentUrl = "about:blank";
  const launch = vi.fn().mockImplementation(async () => ({
    newPage: vi.fn().mockResolvedValue({
      route: vi
        .fn()
        .mockImplementation(async (_pat: string, handler: RouteHandler) => {
          registeredHandler = handler;
        }),
      routeWebSocket: vi
        .fn()
        .mockImplementation(
          async (_pat: string, handler: WebSocketRouteHandler) => {
            registeredWsHandler = handler;
          },
        ),
      goto: vi.fn().mockImplementation(async (url: string) => {
        currentUrl = url;
        if (registeredHandler && /^https?:\/\//i.test(url)) {
          await registeredHandler({
            request: () => ({
              url: () => url,
              method: () => "GET",
              headers: () => ({}),
            }),
            continue: async () => undefined,
            abort: async () => undefined,
            fulfill: async () => undefined,
          });
        }
        return null;
      }),
      url: vi.fn().mockImplementation(() => currentUrl),
      screenshot: vi.fn().mockResolvedValue(Buffer.from("png")),
      click: vi.fn().mockResolvedValue(null),
      fill: vi.fn().mockResolvedValue(null),
      close: vi.fn().mockResolvedValue(null),
    }),
    close: vi.fn().mockResolvedValue(null),
  }));

  const browserName = deps.browserName ?? "chromium";
  const adapter = createBrowserAdapter(
    readBrowserSettings({
      CHAMP_BROWSER_PROTOCOL: "playwright",
      CHAMP_PLAYWRIGHT_BROWSER: browserName,
    }),
    {
      importPlaywright: async () => ({ [browserName]: { launch } }),
      lookupDns: deps.lookupDns,
      pinnedRequest: deps.pinnedRequest,
    },
  );

  return {
    adapter,
    launch,
    getHandler: () => registeredHandler!,
    getWsHandler: () => registeredWsHandler!,
  };
}

describe("Playwright DNS rebinding protection", () => {
  it("passes --host-resolver-rules to Chromium launch to block localhost and .local", async () => {
    const { adapter, launch } = makePlaywrightHarness({
      lookupDns: vi
        .fn()
        .mockResolvedValue([{ address: "93.184.216.34", family: 4 }]),
      pinnedRequest: vi.fn().mockResolvedValue({
        status: 200,
        headers: {},
        body: Buffer.from("ok"),
      }),
    });

    await adapter.navigate("https://rebind.example/page");

    expect(launch).toHaveBeenCalledWith(
      expect.objectContaining({
        headless: true,
        args: expect.arrayContaining([
          expect.stringContaining("--host-resolver-rules="),
        ]),
      }),
    );
    const launchArgs = (launch.mock.calls[0][0] as { args: string[] }).args;
    expect(launchArgs[0]).toContain("MAP localhost ~NOTFOUND");
    expect(launchArgs[0]).toContain("MAP *.localhost ~NOTFOUND");
    expect(launchArgs[0]).toContain("MAP *.local ~NOTFOUND");
  });

  it("pins resolved public IP for the session and resists mid-session DNS rebinding", async () => {
    const lookupDns = vi
      .fn<DnsLookupFn>()
      .mockResolvedValueOnce([{ address: "93.184.216.34", family: 4 }])
      // If re-queried mid-session, DNS would rebind to cloud metadata IP:
      .mockResolvedValueOnce([{ address: "169.254.169.254", family: 4 }]);

    const pinnedRequest = vi.fn<PinnedRequestFn>().mockResolvedValue({
      status: 200,
      headers: { "content-type": "text/html" },
      body: Buffer.from("<html>ok</html>"),
    });

    const { adapter, getHandler } = makePlaywrightHarness({
      lookupDns,
      pinnedRequest,
    });

    await adapter.navigate("https://rebind.example/page");
    const handler = getHandler();

    const fulfill2 = vi.fn().mockResolvedValue(undefined);
    const abort2 = vi.fn().mockResolvedValue(undefined);
    await handler({
      request: () => ({
        url: () => "https://rebind.example/latest/meta-data/",
        method: () => "GET",
        headers: () => ({}),
      }),
      continue: vi.fn(),
      abort: abort2,
      fulfill: fulfill2,
    });

    expect(lookupDns).toHaveBeenCalledTimes(1);
    expect(abort2).not.toHaveBeenCalled();
    expect(fulfill2).toHaveBeenCalledTimes(1);
    expect(pinnedRequest).toHaveBeenNthCalledWith(
      1,
      "https://rebind.example/page",
      { address: "93.184.216.34", family: 4 },
      expect.objectContaining({ method: "GET" }),
    );
    expect(pinnedRequest).toHaveBeenNthCalledWith(
      2,
      "https://rebind.example/latest/meta-data/",
      { address: "93.184.216.34", family: 4 },
      expect.objectContaining({ method: "GET" }),
    );
  });

  it("aborts requests whose initial DNS resolution points to a private or link-local IP", async () => {
    const lookupDns = vi
      .fn<DnsLookupFn>()
      .mockResolvedValueOnce([{ address: "93.184.216.34", family: 4 }])
      .mockResolvedValueOnce([{ address: "127.0.0.1", family: 4 }]);
    const pinnedRequest = vi.fn<PinnedRequestFn>().mockResolvedValue({
      status: 200,
      headers: {},
      body: Buffer.from("ok"),
    });

    const { adapter, getHandler } = makePlaywrightHarness({
      lookupDns,
      pinnedRequest,
    });

    await adapter.navigate("https://rebind.example/page");
    const handler = getHandler();
    pinnedRequest.mockClear();

    const abort = vi.fn().mockResolvedValue(undefined);
    const fulfill = vi.fn().mockResolvedValue(undefined);
    await handler({
      request: () => ({ url: () => "https://evil.example/admin" }),
      continue: vi.fn(),
      abort,
      fulfill,
    });

    expect(abort).toHaveBeenCalledWith("blockedbyclient");
    expect(fulfill).not.toHaveBeenCalled();
    expect(pinnedRequest).not.toHaveBeenCalled();
  });

  it("clears pinned hosts on close() so a new session resolves fresh", async () => {
    const lookupDns = vi
      .fn<DnsLookupFn>()
      .mockResolvedValueOnce([{ address: "93.184.216.34", family: 4 }])
      .mockResolvedValueOnce([{ address: "93.184.216.35", family: 4 }]);
    const pinnedRequest = vi.fn<PinnedRequestFn>().mockResolvedValue({
      status: 200,
      headers: {},
      body: Buffer.from("ok"),
    });

    const { adapter } = makePlaywrightHarness({
      lookupDns,
      pinnedRequest,
    });

    await adapter.navigate("https://rebind.example/a");
    await adapter.close();
    await adapter.navigate("https://rebind.example/b");

    expect(lookupDns).toHaveBeenCalledTimes(2);
    expect(pinnedRequest).toHaveBeenLastCalledWith(
      "https://rebind.example/b",
      { address: "93.184.216.35", family: 4 },
      expect.any(Object),
    );
  });

  it("rejects mixed public and private DNS answers", async () => {
    const lookupDns = vi.fn<DnsLookupFn>().mockResolvedValue([
      { address: "93.184.216.34", family: 4 },
      { address: "169.254.169.254", family: 4 },
    ]);
    const pinnedRequest = vi.fn<PinnedRequestFn>();

    const { adapter, getHandler } = makePlaywrightHarness({
      lookupDns,
      pinnedRequest,
    });

    await adapter.navigate("about:blank");
    const abort = vi.fn().mockResolvedValue(undefined);
    await getHandler()({
      request: () => ({ url: () => "https://mixed.example/data" }),
      continue: vi.fn(),
      abort,
      fulfill: vi.fn(),
    });

    expect(abort).toHaveBeenCalledWith("blockedbyclient");
    expect(pinnedRequest).not.toHaveBeenCalled();
  });

  it("blocks WebSocket connections fail-closed because Playwright cannot IP-pin WebSocket sockets", async () => {
    const lookupDns = vi
      .fn<DnsLookupFn>()
      .mockResolvedValueOnce([{ address: "93.184.216.34", family: 4 }])
      .mockResolvedValueOnce([{ address: "10.0.0.5", family: 4 }]);

    const { adapter, getWsHandler } = makePlaywrightHarness({ lookupDns });
    await adapter.navigate("about:blank");
    const wsHandler = getWsHandler();

    const publicConnect = vi.fn();
    const publicClose = vi.fn().mockResolvedValue(undefined);
    await wsHandler({
      url: () => "wss://public.example/stream",
      connectToServer: publicConnect,
      close: publicClose,
    });
    expect(publicConnect).not.toHaveBeenCalled();
    expect(publicClose).toHaveBeenCalledWith(
      expect.objectContaining({ code: 1008 }),
    );

    const privateConnect = vi.fn();
    const privateClose = vi.fn().mockResolvedValue(undefined);
    await wsHandler({
      url: () => "ws://internal.example/socket",
      connectToServer: privateConnect,
      close: privateClose,
    });
    expect(privateConnect).not.toHaveBeenCalled();
    expect(privateClose).toHaveBeenCalledWith(
      expect.objectContaining({ code: 1008 }),
    );
  });

  it("blocks multicast, reserved, CGNAT, IPv4-compatible IPv6, and DNS timeouts", async () => {
    for (const badIp of [
      "http://224.0.0.1/",
      "http://240.0.0.1/",
      "http://100.100.100.200/latest/meta-data/",
      "http://[::127.0.0.1]/",
      "http://[ff02::1]/",
    ]) {
      const res = await resolvePublicHttpUrl(badIp);
      expect(res.ok, badIp).toBe(false);
    }

    const timeoutRes = await resolvePublicHttpUrl("https://slow.example/", {
      lookupFn: () => new Promise(() => {}),
      timeoutMs: 25,
    });
    expect(timeoutRes.ok).toBe(false);
    if (!timeoutRes.ok) {
      expect(timeoutRes.reason).toMatch(/timed out/i);
    }
  });
});
