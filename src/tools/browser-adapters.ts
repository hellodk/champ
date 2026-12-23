/**
 * Protocol-neutral browser adapters.
 *
 * Champ speaks W3C WebDriver by default. Playwright, CDP and remote WebDriver
 * endpoints are opt-in adapters selected with CHAMP_BROWSER_PROTOCOL. The
 * extension and CLI ship no browser binary and no mandatory browser package.
 */

import * as http from "http";
import * as https from "https";
import {
  resolvePublicHttpUrl,
  validatePublicHttpUrl,
  validatePublicHttpUrlAsync,
} from "../utils/url-guard";

const PLAYWRIGHT_MODULE = "playwright";
const W3C_ELEMENT_KEY = "element-6066-11e4-a52e-4f735466cecf";
const DEFAULT_WEBDRIVER_URL = "http://127.0.0.1:4444";
const DEFAULT_TIMEOUT_MS = 30_000;

export type BrowserProtocol = "webdriver" | "remote" | "cdp" | "playwright";
export type PlaywrightBrowserName = "chromium" | "firefox" | "webkit";

const VALID_PROTOCOLS: BrowserProtocol[] = [
  "webdriver",
  "remote",
  "cdp",
  "playwright",
];
const VALID_PLAYWRIGHT_BROWSERS: PlaywrightBrowserName[] = [
  "chromium",
  "firefox",
  "webkit",
];

export interface BrowserSettings {
  protocol: BrowserProtocol;
  webdriverUrl: string;
  remoteUrl?: string;
  cdpUrl?: string;
  playwrightBrowser: PlaywrightBrowserName;
  capabilities: Record<string, unknown>;
  timeoutMs: number;
}

export interface BrowserOperationOptions {
  timeoutMs?: number;
  signal?: AbortSignal;
}

export interface BrowserAdapter {
  readonly protocol: BrowserProtocol;
  navigate(url: string, options?: BrowserOperationOptions): Promise<void>;
  click(selector: string, options?: BrowserOperationOptions): Promise<void>;
  type(
    selector: string,
    text: string,
    options?: BrowserOperationOptions,
  ): Promise<void>;
  screenshot(options?: BrowserOperationOptions): Promise<string>;
  close(): Promise<void>;
}

export type FetchLike = (
  input: string | URL,
  init?: RequestInit,
) => Promise<Response>;

export interface CdpSocket {
  onmessage?: ((event: { data: string }) => void) | null;
  onopen?: (() => void) | null;
  onerror?: ((error: unknown) => void) | null;
  readyState?: number;
  send(payload: string): void;
  close(): void;
}

export type WebSocketFactory = (url: string) => CdpSocket;

export type DnsLookupFn = (
  hostname: string,
) => Promise<Array<{ address: string; family: number }>>;

export type PinnedRequestFn = (
  url: string,
  pinned: { address: string; family: number },
  init: {
    method: string;
    headers: Record<string, string>;
    body?: Buffer;
  },
) => Promise<{
  status: number;
  headers: Record<string, string>;
  body: Buffer;
}>;

export interface BrowserAdapterDeps {
  fetch?: FetchLike;
  webSocket?: WebSocketFactory;
  importPlaywright?: () => Promise<unknown>;
  lookupDns?: DnsLookupFn;
  pinnedRequest?: PinnedRequestFn;
}

export interface BrowserRuntimeStatus {
  protocol: BrowserProtocol;
  endpoint: string;
  ok: boolean;
  message: string;
}

interface PlaywrightRoute {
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
}

interface PlaywrightWebSocketRoute {
  url(): string;
  connectToServer(): unknown;
  close(options?: { code?: number; reason?: string }): Promise<void>;
}

interface PlaywrightPage {
  goto(url: string): Promise<unknown>;
  screenshot(): Promise<Buffer | string>;
  click(selector: string): Promise<unknown>;
  fill(selector: string, text: string): Promise<unknown>;
  close(): Promise<unknown>;
  url?(): string;
  route?(
    url: string,
    handler: (route: PlaywrightRoute) => Promise<void> | void,
  ): Promise<void>;
  routeWebSocket?(
    url: string,
    handler: (ws: PlaywrightWebSocketRoute) => Promise<void> | void,
  ): Promise<void>;
}

interface PlaywrightBrowser {
  newPage(): Promise<PlaywrightPage>;
  close(): Promise<unknown>;
}

interface PlaywrightBrowserType {
  launch(options: {
    headless: boolean;
    args?: string[];
  }): Promise<PlaywrightBrowser>;
}

type PlaywrightModule = Record<PlaywrightBrowserName, PlaywrightBrowserType>;

interface CdpMessage {
  id: number;
  method: string;
  params?: Record<string, unknown>;
}

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function requireUrl(raw: string, envName: string, schemes: string[]): string {
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    throw new Error(`${envName} must be a valid URL (got "${raw}")`);
  }
  if (!schemes.includes(parsed.protocol)) {
    throw new Error(
      `${envName} must use ${schemes.map((scheme) => scheme.replace(":", "")).join(" or ")} (got "${parsed.protocol}")`,
    );
  }
  return raw.replace(/\/+$/, "") || raw;
}

function parseTimeout(raw: string | undefined): number {
  if (raw === undefined || raw.trim() === "") return DEFAULT_TIMEOUT_MS;
  const value = Number(raw);
  if (!Number.isInteger(value) || value <= 0) {
    throw new Error("CHAMP_BROWSER_TIMEOUT_MS must be a positive integer");
  }
  return value;
}

function parseCapabilities(raw: string | undefined): Record<string, unknown> {
  if (raw === undefined || raw.trim() === "") return {};
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error("CHAMP_BROWSER_CAPABILITIES_JSON must be valid JSON");
  }
  const record = asRecord(parsed);
  if (!record) {
    throw new Error("CHAMP_BROWSER_CAPABILITIES_JSON must be a JSON object");
  }
  return record;
}

export function readBrowserSettings(
  env: Record<string, string | undefined> = process.env,
): BrowserSettings {
  const protocolRaw = (env.CHAMP_BROWSER_PROTOCOL ?? "webdriver").toLowerCase();
  if (!VALID_PROTOCOLS.includes(protocolRaw as BrowserProtocol)) {
    throw new Error(
      `CHAMP_BROWSER_PROTOCOL must be one of ${VALID_PROTOCOLS.join(", ")} (got "${protocolRaw}")`,
    );
  }
  const protocol = protocolRaw as BrowserProtocol;

  const playwrightRaw = (
    env.CHAMP_PLAYWRIGHT_BROWSER ?? "chromium"
  ).toLowerCase();
  if (
    !VALID_PLAYWRIGHT_BROWSERS.includes(playwrightRaw as PlaywrightBrowserName)
  ) {
    throw new Error(
      `CHAMP_PLAYWRIGHT_BROWSER must be one of ${VALID_PLAYWRIGHT_BROWSERS.join(", ")}`,
    );
  }

  const settings: BrowserSettings = {
    protocol,
    webdriverUrl: requireUrl(
      env.CHAMP_WEBDRIVER_URL ?? DEFAULT_WEBDRIVER_URL,
      "CHAMP_WEBDRIVER_URL",
      ["http:", "https:"],
    ),
    remoteUrl:
      env.CHAMP_REMOTE_BROWSER_URL === undefined
        ? undefined
        : requireUrl(env.CHAMP_REMOTE_BROWSER_URL, "CHAMP_REMOTE_BROWSER_URL", [
            "http:",
            "https:",
          ]),
    cdpUrl:
      env.CHAMP_CDP_URL === undefined
        ? undefined
        : requireUrl(env.CHAMP_CDP_URL, "CHAMP_CDP_URL", [
            "ws:",
            "wss:",
            "http:",
            "https:",
          ]),
    playwrightBrowser: playwrightRaw as PlaywrightBrowserName,
    capabilities: parseCapabilities(env.CHAMP_BROWSER_CAPABILITIES_JSON),
    timeoutMs: parseTimeout(env.CHAMP_BROWSER_TIMEOUT_MS),
  };

  if (protocol === "remote" && !settings.remoteUrl) {
    throw new Error("CHAMP_REMOTE_BROWSER_URL is required for remote");
  }
  if (protocol === "cdp" && !settings.cdpUrl) {
    throw new Error("CHAMP_CDP_URL is required for cdp");
  }
  return settings;
}

export function browserEndpoint(settings: BrowserSettings): string {
  switch (settings.protocol) {
    case "remote":
      if (!settings.remoteUrl) {
        throw new Error("CHAMP_REMOTE_BROWSER_URL is required for remote");
      }
      return settings.remoteUrl;
    case "cdp":
      if (!settings.cdpUrl) {
        throw new Error("CHAMP_CDP_URL is required for cdp");
      }
      return settings.cdpUrl;
    case "playwright":
      return `optional:${settings.playwrightBrowser}`;
    case "webdriver":
      return settings.webdriverUrl;
  }
}

function endpointUrl(baseUrl: string, path: string): string {
  const url = new URL(baseUrl);
  const basePath = url.pathname.replace(/\/+$/, "");
  url.pathname = `${basePath}${path.startsWith("/") ? path : `/${path}`}`;
  return url.toString();
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

async function describeHttpEndpoint(
  endpoint: string,
  path: string,
  fetchImpl: FetchLike,
): Promise<void> {
  const response = await fetchImpl(endpointUrl(endpoint, path), {
    method: "GET",
    headers: { accept: "application/json" },
  });
  if (!response.ok) {
    throw new Error(`HTTP ${response.status}`);
  }
}

export async function describeBrowserRuntime(
  settings: BrowserSettings,
  deps: BrowserAdapterDeps = {},
): Promise<BrowserRuntimeStatus> {
  const endpoint = browserEndpoint(settings);
  const fetchImpl = deps.fetch ?? globalThis.fetch;

  if (settings.protocol === "playwright") {
    return {
      protocol: settings.protocol,
      endpoint,
      ok: true,
      message:
        "optional Playwright adapter configured. Champ does not bundle browsers; install Playwright separately to use it.",
    };
  }

  const label =
    settings.protocol === "remote"
      ? "Remote WebDriver"
      : settings.protocol === "cdp"
        ? "CDP"
        : "W3C WebDriver";

  if (settings.protocol === "cdp" && /^wss?:/.test(endpoint)) {
    return {
      protocol: settings.protocol,
      endpoint,
      ok: true,
      message: `CDP adapter configured at ${endpoint}. No browser binary is bundled.`,
    };
  }

  const endpointEnv =
    settings.protocol === "remote"
      ? "CHAMP_REMOTE_BROWSER_URL"
      : settings.protocol === "cdp"
        ? "CHAMP_CDP_URL"
        : "CHAMP_WEBDRIVER_URL";
  try {
    await describeHttpEndpoint(
      endpoint,
      settings.protocol === "cdp" ? "/json/version" : "/status",
      fetchImpl,
    );
    return {
      protocol: settings.protocol,
      endpoint,
      ok: true,
      message: `${label} endpoint ready at ${endpoint}`,
    };
  } catch (error) {
    return {
      protocol: settings.protocol,
      endpoint,
      ok: false,
      message: `${label} endpoint unavailable at ${endpoint}: ${errorMessage(error)}. Start an adapter endpoint or set ${endpointEnv}.`,
    };
  }
}

function resolveOptions(
  options: BrowserOperationOptions | undefined,
  timeoutMs: number,
): {
  timeoutMs: number;
  signal?: AbortSignal;
} {
  return {
    timeoutMs: options?.timeoutMs ?? timeoutMs,
    signal: options?.signal,
  };
}

/**
 * W3C WebDriver adapter (`webdriver` and `remote` protocols).
 *
 * Driver-side network isolation note:
 * WebDriver drives an out-of-process browser whose DNS resolution and TCP
 * connections occur inside the external browser/driver process. Champ
 * validates the initial target URL and the post-navigation landed URL via
 * `validatePublicHttpUrlAsync`, but cannot intercept subresource fetches or
 * prevent mid-session DNS rebinding inside the driver. Deployments using
 * `webdriver` or `remote` MUST enforce driver-side network isolation (e.g.,
 * running the driver in an isolated container/network namespace with egress
 * firewall rules blocking RFC 1918, loopback, and link-local 169.254.0.0/16,
 * or routing browser traffic through an IP-pinning egress proxy).
 */
/**
 * WebDriver-backed browser adapter.
 *
 * Residual network-policy limitation: external WebDriver servers manage their
 * own browser process and DNS/TCP stack outside Champ's Node process, so Champ
 * cannot intercept subresource sockets or pin DNS for WebDriver sessions.
 * Pre-navigation URL validation still runs in `browser.ts`.
 */
class WebDriverAdapter implements BrowserAdapter {
  readonly protocol: BrowserProtocol;
  private sessionId: string | undefined;

  constructor(
    protocol: BrowserProtocol,
    private readonly baseUrl: string,
    private readonly capabilities: Record<string, unknown>,
    private readonly defaultTimeoutMs: number,
    private readonly fetchImpl: FetchLike,
  ) {
    this.protocol = protocol;
  }

  private async request(
    method: string,
    path: string,
    body: unknown,
    options?: BrowserOperationOptions,
  ): Promise<unknown> {
    const resolved = resolveOptions(options, this.defaultTimeoutMs);
    if (resolved.signal?.aborted) {
      throw new Error("operation aborted");
    }

    const controller = new AbortController();
    const onAbort = (): void => controller.abort();
    resolved.signal?.addEventListener("abort", onAbort, { once: true });
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      controller.abort();
    }, resolved.timeoutMs);

    try {
      const response = await this.fetchImpl(endpointUrl(this.baseUrl, path), {
        method,
        headers: { "content-type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
        signal: controller.signal,
      });
      const text = await response.text();
      const parsed: { value?: unknown } = text
        ? (JSON.parse(text) as { value?: unknown })
        : {};
      if (!response.ok) {
        throw new Error(`WebDriver HTTP ${response.status}`);
      }
      const value = parsed.value;
      const error = asRecord(value);
      if (error && typeof error.error === "string") {
        const detail = typeof error.message === "string" ? error.message : "";
        throw new Error(
          detail ? `${error.error}: ${detail}` : String(error.error),
        );
      }
      return value;
    } catch (error) {
      if (resolved.signal?.aborted) throw new Error("operation aborted");
      if (timedOut) {
        throw new Error(`operation timed out after ${resolved.timeoutMs}ms`);
      }
      throw error;
    } finally {
      clearTimeout(timer);
      resolved.signal?.removeEventListener("abort", onAbort);
    }
  }

  private async sessionIdFor(
    options?: BrowserOperationOptions,
  ): Promise<string> {
    if (this.sessionId) return this.sessionId;
    const value = await this.request(
      "POST",
      "/session",
      { capabilities: { alwaysMatch: this.capabilities } },
      options,
    );
    const record = asRecord(value);
    const sessionId = record?.sessionId;
    if (typeof sessionId !== "string" || sessionId.length === 0) {
      throw new Error(
        "WebDriver session response did not include a session id",
      );
    }
    this.sessionId = sessionId;
    return sessionId;
  }

  private async elementId(
    selector: string,
    options?: BrowserOperationOptions,
  ): Promise<string> {
    const sessionId = await this.sessionIdFor(options);
    const value = await this.request(
      "POST",
      `/session/${sessionId}/element`,
      { using: "css selector", value: selector },
      options,
    );
    const record = asRecord(value);
    const elementId = record?.[W3C_ELEMENT_KEY] ?? record?.ELEMENT;
    if (typeof elementId !== "string" || elementId.length === 0) {
      throw new Error(
        `WebDriver response did not include an element id for ${selector}`,
      );
    }
    return elementId;
  }

  async navigate(
    url: string,
    options?: BrowserOperationOptions,
  ): Promise<void> {
    const sessionId = await this.sessionIdFor(options);
    await this.request("POST", `/session/${sessionId}/url`, { url }, options);
    try {
      const landed = await this.request(
        "GET",
        `/session/${sessionId}/url`,
        undefined,
        options,
      );
      if (typeof landed === "string" && /^https?:\/\//i.test(landed)) {
        const verdict = await validatePublicHttpUrlAsync(landed);
        if (!verdict.ok) {
          await this.request(
            "POST",
            `/session/${sessionId}/url`,
            { url: "about:blank" },
            options,
          ).catch(() => undefined);
          throw new Error(
            `Redirect to blocked URL rejected: ${verdict.reason}`,
          );
        }
      }
    } catch (err) {
      if (
        err instanceof Error &&
        err.message.startsWith("Redirect to blocked URL rejected:")
      ) {
        throw err;
      }
    }
  }

  async click(
    selector: string,
    options?: BrowserOperationOptions,
  ): Promise<void> {
    const sessionId = await this.sessionIdFor(options);
    const elementId = await this.elementId(selector, options);
    await this.request(
      "POST",
      `/session/${sessionId}/element/${elementId}/click`,
      {},
      options,
    );
  }

  async type(
    selector: string,
    text: string,
    options?: BrowserOperationOptions,
  ): Promise<void> {
    const sessionId = await this.sessionIdFor(options);
    const elementId = await this.elementId(selector, options);
    await this.request(
      "POST",
      `/session/${sessionId}/element/${elementId}/value`,
      { text },
      options,
    );
  }

  async screenshot(options?: BrowserOperationOptions): Promise<string> {
    const sessionId = await this.sessionIdFor(options);
    const value = await this.request(
      "GET",
      `/session/${sessionId}/screenshot`,
      undefined,
      options,
    );
    if (typeof value !== "string") {
      throw new Error("WebDriver screenshot response was not base64 text");
    }
    return value;
  }

  async close(): Promise<void> {
    if (!this.sessionId) return;
    const sessionId = this.sessionId;
    this.sessionId = undefined;
    try {
      await this.request("DELETE", `/session/${sessionId}`, undefined);
    } catch {
      // Best-effort cleanup; a dead driver session needs no further action.
    }
  }
}

const CHROMIUM_HOST_RESOLVER_RULES =
  "--host-resolver-rules=MAP localhost ~NOTFOUND,MAP *.localhost ~NOTFOUND,MAP *.local ~NOTFOUND";

const MAX_PINNED_RESPONSE_BYTES = 10 * 1024 * 1024; // 10 MiB ceiling per intercepted response
const DEFAULT_PINNED_REQUEST_TIMEOUT_MS = 30_000;
const MAX_CONCURRENT_PINNED_REQUESTS = 16;
let activePinnedRequests = 0;

async function defaultPinnedRequest(
  rawUrl: string,
  pinned: { address: string; family: number },
  init: {
    method: string;
    headers: Record<string, string>;
    body?: Buffer;
    timeoutMs?: number;
    maxBytes?: number;
    signal?: AbortSignal;
  },
): Promise<{
  status: number;
  headers: Record<string, string>;
  body: Buffer;
}> {
  if (activePinnedRequests >= MAX_CONCURRENT_PINNED_REQUESTS) {
    return Promise.reject(
      new Error(
        `Too many concurrent browser subrequests (limit ${MAX_CONCURRENT_PINNED_REQUESTS})`,
      ),
    );
  }
  const parsed = new URL(rawUrl);
  const transport = parsed.protocol === "https:" ? https : http;
  const requestHeaders: Record<string, string> = { ...init.headers };
  delete requestHeaders["content-length"];
  const maxBytes = init.maxBytes ?? MAX_PINNED_RESPONSE_BYTES;
  const timeoutMs = init.timeoutMs ?? DEFAULT_PINNED_REQUEST_TIMEOUT_MS;

  activePinnedRequests++;
  return new Promise((resolve, reject) => {
    let settled = false;
    const finish = (fn: () => void): void => {
      if (settled) return;
      settled = true;
      activePinnedRequests = Math.max(0, activePinnedRequests - 1);
      clearTimeout(timer);
      init.signal?.removeEventListener("abort", onAbort);
      fn();
    };

    if (init.signal?.aborted) {
      finish(() => reject(new Error("Browser request aborted")));
      return;
    }

    const req = transport.request(
      rawUrl,
      {
        method: init.method,
        headers: requestHeaders,
        ...(parsed.protocol === "https:"
          ? { servername: parsed.hostname }
          : {}),
        lookup: (
          _hostname: string,
          options: unknown,
          callback: (...args: unknown[]) => void,
        ) => {
          if (
            typeof options === "object" &&
            options !== null &&
            "all" in options &&
            (options as { all?: boolean }).all
          ) {
            callback(null, [
              { address: pinned.address, family: pinned.family },
            ]);
            return;
          }
          callback(null, pinned.address, pinned.family);
        },
      } as https.RequestOptions,
      (res) => {
        const declaredLen = Number(res.headers["content-length"] ?? NaN);
        if (!Number.isNaN(declaredLen) && declaredLen > maxBytes) {
          res.destroy();
          req.destroy();
          finish(() =>
            reject(
              new Error(
                `Browser response Content-Length (${declaredLen} bytes) exceeds ${maxBytes}-byte limit`,
              ),
            ),
          );
          return;
        }
        const chunks: Buffer[] = [];
        let totalBytes = 0;
        res.on("data", (chunk: Buffer | string) => {
          const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
          totalBytes += buf.byteLength;
          if (totalBytes > maxBytes) {
            res.destroy();
            req.destroy();
            finish(() =>
              reject(
                new Error(`Browser response exceeded ${maxBytes}-byte limit`),
              ),
            );
            return;
          }
          chunks.push(buf);
        });
        res.on("error", (err) => finish(() => reject(err)));
        res.on("end", () => {
          const flatHeaders: Record<string, string> = {};
          for (const [key, val] of Object.entries(res.headers)) {
            if (typeof val === "string") flatHeaders[key] = val;
            else if (Array.isArray(val)) flatHeaders[key] = val.join(", ");
          }
          finish(() =>
            resolve({
              status: res.statusCode ?? 200,
              headers: flatHeaders,
              body: Buffer.concat(chunks),
            }),
          );
        });
      },
    );

    const onAbort = (): void => {
      req.destroy();
      finish(() => reject(new Error("Browser request aborted")));
    };
    init.signal?.addEventListener("abort", onAbort, { once: true });

    const timer = setTimeout(() => {
      req.destroy();
      finish(() =>
        reject(new Error(`Browser request timed out after ${timeoutMs}ms`)),
      );
    }, timeoutMs);

    req.on("error", (err) => finish(() => reject(err)));
    if (init.body && init.body.byteLength > 0) {
      req.write(init.body);
    }
    req.end();
  });
}

class PlaywrightAdapter implements BrowserAdapter {
  readonly protocol: BrowserProtocol = "playwright";
  private browser: PlaywrightBrowser | undefined;
  private page: PlaywrightPage | undefined;
  private readonly pinnedHosts = new Map<
    string,
    { address: string; family: number }
  >();

  constructor(
    private readonly browserName: PlaywrightBrowserName,
    private readonly importPlaywright: () => Promise<unknown>,
    private readonly lookupDns?: DnsLookupFn,
    private readonly pinnedRequest: PinnedRequestFn = defaultPinnedRequest,
  ) {}

  private async resolveAndPinHost(
    reqUrl: string,
  ): Promise<{ address: string; family: number } | null> {
    const syncVerdict = validatePublicHttpUrl(reqUrl);
    if (!syncVerdict.ok) return null;

    let parsed: URL;
    try {
      parsed = new URL(reqUrl);
    } catch {
      return null;
    }

    const hostname = parsed.hostname.toLowerCase();
    const existing = this.pinnedHosts.get(hostname);
    if (existing) return existing;

    const resolved = await resolvePublicHttpUrl(reqUrl, {
      lookupFn: this.lookupDns,
    });
    if (!resolved.ok || resolved.addresses.length === 0) return null;

    const preferred =
      resolved.addresses.find((a) => a.family === 4) ?? resolved.addresses[0];
    this.pinnedHosts.set(hostname, preferred);
    return preferred;
  }

  private async ensurePage(): Promise<PlaywrightPage> {
    if (this.page) return this.page;
    const imported = await this.importPlaywright();
    const module = imported as PlaywrightModule;
    const browserType = module[this.browserName];
    if (!browserType) {
      throw new Error(
        `Playwright adapter does not provide ${this.browserName}`,
      );
    }
    const launchOptions: { headless: boolean; args?: string[] } = {
      headless: true,
    };
    if (this.browserName === "chromium") {
      launchOptions.args = [CHROMIUM_HOST_RESOLVER_RULES];
    }
    this.browser = await browserType.launch(launchOptions);
    this.page = await this.browser.newPage();
    if (typeof this.page.route === "function") {
      // Guard redirects and subresource fetches against private/loopback SSRF
      // and DNS rebinding by pinning each validated hostname to its initial
      // public IP for the duration of the session and fulfilling via that IP.
      await this.page.route("**/*", async (route) => {
        const req = route.request();
        const reqUrl = req.url();
        if (/^https?:\/\//i.test(reqUrl)) {
          const pinned = await this.resolveAndPinHost(reqUrl);
          if (!pinned) {
            await route.abort("blockedbyclient");
            return;
          }
          if (typeof route.fulfill === "function") {
            try {
              const response = await this.pinnedRequest(reqUrl, pinned, {
                method: typeof req.method === "function" ? req.method() : "GET",
                headers: typeof req.headers === "function" ? req.headers() : {},
                body:
                  typeof req.postDataBuffer === "function"
                    ? (req.postDataBuffer() ?? undefined)
                    : undefined,
              });
              await route.fulfill(response);
            } catch {
              await route.abort("failed");
            }
            return;
          }
          await route.continue();
          return;
        }
        if (/^(?:about:blank|data:|blob:)/i.test(reqUrl)) {
          await route.continue();
          return;
        }
        await route.abort("blockedbyclient");
      });
    }
    if (typeof this.page.routeWebSocket === "function") {
      await this.page.routeWebSocket("**/*", async (ws) => {
        // Playwright's WebSocketRoute.connectToServer() cannot enforce IP pinning at the
        // socket layer, which would allow DNS rebinding SSRF. Block external WebSockets
        // fail-closed under the restrictive network policy.
        await ws.close({
          code: 1008,
          reason:
            "Blocked by network policy: unpinned WebSocket connections are disabled",
        });
      });
    }
    return this.page;
  }

  async navigate(
    url: string,
    options?: BrowserOperationOptions,
  ): Promise<void> {
    const page = await this.ensurePage();
    await page.goto(url);
    const landed = typeof page.url === "function" ? page.url() : undefined;
    if (landed && /^https?:\/\//i.test(landed)) {
      let landedHost: string | undefined;
      try {
        landedHost = new URL(landed).hostname.toLowerCase();
      } catch {
        landedHost = undefined;
      }
      if (!landedHost || !this.pinnedHosts.has(landedHost)) {
        const verdict = await validatePublicHttpUrlAsync(landed, {
          lookupFn: this.lookupDns,
        });
        if (!verdict.ok) {
          await page.goto("about:blank").catch(() => undefined);
          throw new Error(
            `Redirect to blocked URL rejected: ${verdict.reason}`,
          );
        }
      }
    }
    void options;
  }

  async click(
    selector: string,
    options?: BrowserOperationOptions,
  ): Promise<void> {
    const page = await this.ensurePage();
    await page.click(selector);
    void options;
  }

  async type(
    selector: string,
    text: string,
    options?: BrowserOperationOptions,
  ): Promise<void> {
    const page = await this.ensurePage();
    await page.fill(selector, text);
    void options;
  }

  async screenshot(): Promise<string> {
    const page = await this.ensurePage();
    const data = await page.screenshot();
    return Buffer.isBuffer(data) ? data.toString("base64") : String(data);
  }

  async close(): Promise<void> {
    this.page = undefined;
    this.pinnedHosts.clear();
    const browser = this.browser;
    this.browser = undefined;
    if (browser) await browser.close();
  }
}

/**
 * Chrome DevTools Protocol (CDP) adapter.
 *
 * Driver-side network isolation note:
 * CDP connects to an external browser instance over WebSocket; DNS resolution
 * and TCP connections happen inside that browser process. Champ validates the
 * initial target URL and the post-navigation `window.location.href` via
 * `validatePublicHttpUrlAsync`, but cannot prevent mid-session DNS rebinding
 * inside an unisolated remote browser. Deployments using `cdp` MUST enforce
 * driver-side network isolation (e.g., launching the browser with
 * `--host-resolver-rules` or running it inside a network-isolated container /
 * namespace with egress firewall rules blocking RFC 1918, loopback, and
 * link-local 169.254.0.0/16).
 */
/**
 * External Chrome DevTools Protocol (CDP) browser adapter.
 *
 * Residual network-policy limitation: `CdpAdapter` attaches to an externally
 * launched browser over WebSocket; Champ cannot control its launch-time
 * `--host-resolver-rules` or OS network namespace unless the external browser
 * is already sandboxed. Pre-navigation validation still runs in `browser.ts`.
 */
class CdpAdapter implements BrowserAdapter {
  readonly protocol: BrowserProtocol = "cdp";
  private socket: CdpSocket | undefined;
  private nextId = 0;

  constructor(
    private readonly cdpUrl: string,
    private readonly defaultTimeoutMs: number,
    private readonly fetchImpl: FetchLike,
    private readonly webSocket: WebSocketFactory,
  ) {}

  private async connect(): Promise<CdpSocket> {
    if (this.socket) return this.socket;

    let socketUrl = this.cdpUrl;
    if (/^https?:/.test(this.cdpUrl)) {
      const response = await this.fetchImpl(
        endpointUrl(this.cdpUrl, "/json/list"),
        { headers: { accept: "application/json" } },
      );
      if (!response.ok) {
        throw new Error(`CDP target list returned HTTP ${response.status}`);
      }
      const targets = JSON.parse(await response.text()) as Array<{
        type?: string;
        webSocketDebuggerUrl?: string;
      }>;
      const target = targets.find(
        (candidate) =>
          candidate.type === "page" && candidate.webSocketDebuggerUrl,
      );
      if (!target?.webSocketDebuggerUrl) {
        throw new Error("CDP target list has no page WebSocket endpoint");
      }
      socketUrl = target.webSocketDebuggerUrl;
    }

    const socket = this.webSocket(socketUrl);
    if (socket.readyState !== 1) {
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => {
          cleanup();
          reject(new Error("CDP connection timed out"));
        }, this.defaultTimeoutMs);
        const cleanup = (): void => {
          clearTimeout(timer);
          socket.onopen = undefined;
          socket.onerror = undefined;
        };
        socket.onopen = () => {
          cleanup();
          resolve();
        };
        socket.onerror = (error) => {
          cleanup();
          reject(new Error(`CDP connection failed: ${errorMessage(error)}`));
        };
      });
    }
    this.socket = socket;
    return socket;
  }

  private async send(
    method: string,
    params?: Record<string, unknown>,
  ): Promise<unknown> {
    const socket = await this.connect();
    const id = ++this.nextId;
    return new Promise<unknown>((resolve, reject) => {
      const timer = setTimeout(() => {
        socket.onmessage = undefined;
        reject(new Error(`CDP ${method} timed out`));
      }, this.defaultTimeoutMs);
      socket.onmessage = (event) => {
        const message = JSON.parse(event.data) as {
          id: number;
          result?: unknown;
          error?: { message?: string };
        };
        if (message.id !== id) return;
        clearTimeout(timer);
        socket.onmessage = undefined;
        if (message.error) {
          reject(new Error(message.error.message ?? `CDP ${method} failed`));
        } else {
          resolve(message.result);
        }
      };
      const payload: CdpMessage = { id, method, params };
      socket.send(JSON.stringify(payload));
    });
  }

  private async evaluate(expression: string): Promise<unknown> {
    const result = await this.send("Runtime.evaluate", {
      expression,
      returnByValue: true,
      awaitPromise: true,
    });
    const record = asRecord(result);
    if (record?.exceptionDetails) {
      throw new Error("CDP evaluation failed in the page");
    }
    return asRecord(record?.result)?.value;
  }

  async navigate(
    url: string,
    options?: BrowserOperationOptions,
  ): Promise<void> {
    void options;
    const result = asRecord(await this.send("Page.navigate", { url }));
    if (typeof result?.errorText === "string" && result.errorText) {
      throw new Error(result.errorText);
    }
    try {
      const landed = await this.evaluate("window.location.href");
      if (typeof landed === "string" && /^https?:\/\//i.test(landed)) {
        const verdict = await validatePublicHttpUrlAsync(landed);
        if (!verdict.ok) {
          await this.send("Page.navigate", { url: "about:blank" }).catch(
            () => undefined,
          );
          throw new Error(
            `Redirect to blocked URL rejected: ${verdict.reason}`,
          );
        }
      }
    } catch (err) {
      if (
        err instanceof Error &&
        err.message.startsWith("Redirect to blocked URL rejected:")
      ) {
        throw err;
      }
    }
  }

  async click(
    selector: string,
    options?: BrowserOperationOptions,
  ): Promise<void> {
    void options;
    const literal = JSON.stringify(selector);
    await this.evaluate(
      `(() => { const element = document.querySelector(${literal}); if (!element) throw new Error('element not found: ' + ${literal}); element.click(); return true; })()`,
    );
  }

  async type(
    selector: string,
    text: string,
    options?: BrowserOperationOptions,
  ): Promise<void> {
    void options;
    const selectorLiteral = JSON.stringify(selector);
    const textLiteral = JSON.stringify(text);
    await this.evaluate(
      `(() => { const element = document.querySelector(${selectorLiteral}); if (!element) throw new Error('element not found: ' + ${selectorLiteral}); element.value = ${textLiteral}; element.dispatchEvent(new Event('input', { bubbles: true })); element.dispatchEvent(new Event('change', { bubbles: true })); return true; })()`,
    );
  }

  async screenshot(): Promise<string> {
    const result = asRecord(await this.send("Page.captureScreenshot"));
    if (typeof result?.data !== "string") {
      throw new Error("CDP screenshot response had no data");
    }
    return result.data;
  }

  async close(): Promise<void> {
    const socket = this.socket;
    this.socket = undefined;
    if (socket) socket.close();
  }
}

export function createBrowserAdapter(
  settings: BrowserSettings = readBrowserSettings(),
  deps: BrowserAdapterDeps = {},
): BrowserAdapter {
  const fetchImpl = deps.fetch ?? globalThis.fetch;
  switch (settings.protocol) {
    case "webdriver":
      return new WebDriverAdapter(
        "webdriver",
        settings.webdriverUrl,
        settings.capabilities,
        settings.timeoutMs,
        fetchImpl,
      );
    case "remote":
      if (!settings.remoteUrl) {
        throw new Error("CHAMP_REMOTE_BROWSER_URL is required for remote");
      }
      return new WebDriverAdapter(
        "remote",
        settings.remoteUrl,
        settings.capabilities,
        settings.timeoutMs,
        fetchImpl,
      );
    case "cdp": {
      if (!settings.cdpUrl) {
        throw new Error("CHAMP_CDP_URL is required for cdp");
      }
      const webSocket =
        deps.webSocket ??
        ((url: string): CdpSocket => {
          const Ctor = (
            globalThis as unknown as {
              WebSocket?: new (socketUrl: string) => CdpSocket;
            }
          ).WebSocket;
          if (!Ctor) {
            throw new Error(
              "CDP adapter requires a WebSocket implementation (Node 22+ global WebSocket)",
            );
          }
          return new Ctor(url);
        });
      return new CdpAdapter(
        settings.cdpUrl,
        settings.timeoutMs,
        fetchImpl,
        webSocket,
      );
    }
    case "playwright": {
      const importPlaywright =
        deps.importPlaywright ??
        (async (): Promise<unknown> => {
          const moduleName: string = PLAYWRIGHT_MODULE;
          return import(moduleName);
        });
      return new PlaywrightAdapter(
        settings.playwrightBrowser,
        importPlaywright,
        deps.lookupDns,
        deps.pinnedRequest,
      );
    }
  }
}
