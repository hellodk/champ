/**
 * Shared SSRF guard for tools that navigate to LLM-supplied URLs.
 *
 * Single source of truth for "may this process talk to this URL?".
 * Blocks non-http(s) schemes, loopback hosts (*.localhost, localhost),
 * mDNS names (*.local) and private/link-local IP literals, so neither
 * the browser tool nor fetch_url can be pointed at internal services,
 * cloud metadata endpoints, or the local filesystem.
 */

import * as dns from "dns/promises";
import * as net from "net";

export type UrlGuardResult =
  | { ok: true; url: string }
  | { ok: false; reason: string };

const PRIVATE_MSG =
  "Fetching internal/private network addresses is not allowed";

/** Matches exact blocked IPv4 literals AND hostnames that embed one as a prefix (e.g. 127.0.0.1.nip.io). */
function ipv4RangeLabel(host: string): string | null {
  if (/^127(\.|$)/.test(host)) return "an IPv4 loopback address (127.0.0.0/8)";
  if (/^10(\.|$)/.test(host)) return "a private IPv4 address (10.0.0.0/8)";
  if (/^192\.168(\.|$)/.test(host))
    return "a private IPv4 address (192.168.0.0/16)";
  if (/^169\.254(\.|$)/.test(host))
    return "a link-local IPv4 address (169.254.0.0/16)";
  if (/^172\.(1[6-9]|2\d|3[01])(\.|$)/.test(host))
    return "a private IPv4 address (172.16.0.0/12)";
  if (/^100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])(\.|$)/.test(host))
    return "a shared/CGNAT IPv4 address (100.64.0.0/10)";
  if (/^0(\.|$)/.test(host)) return "an unspecified IPv4 address (0.0.0.0/8)";
  if (/^(22[4-9]|23\d)(\.|$)/.test(host))
    return "a multicast IPv4 address (224.0.0.0/4)";
  if (/^(24\d|25[0-5])(\.|$)/.test(host))
    return "a reserved IPv4 address (240.0.0.0/4)";
  return null;
}

function ipv6RangeLabel(host: string): string | null {
  const bare = host.startsWith("[") ? host.slice(1, -1) : host;
  if (!bare.includes(":")) return null;

  const lower = bare.toLowerCase();

  // IPv4-mapped (::ffff:...) and IPv4-compatible (::...) tails fall back to IPv4 rules.
  const lastGroup = lower.split(":").pop() ?? "";
  if (lastGroup.includes(".")) {
    const label = ipv4RangeLabel(lastGroup);
    return label ? `${label}, embedded in IPv6 "${host}"` : null;
  }
  const mappedHex =
    /^(?:::ffff:|(?:0{1,4}:){5}ffff:|::|(?:0{1,4}:){6})([0-9a-f]{1,4}):([0-9a-f]{1,4})$/.exec(
      lower,
    );
  if (mappedHex) {
    const hi = parseInt(mappedHex[1], 16);
    const lo = parseInt(mappedHex[2], 16);
    const dotted = `${(hi >> 8) & 0xff}.${hi & 0xff}.${(lo >> 8) & 0xff}.${lo & 0xff}`;
    const label = ipv4RangeLabel(dotted);
    return label ? `${label}, embedded in IPv6 "${host}"` : null;
  }

  if (lower === "::1" || lower === "::")
    return "an IPv6 loopback address (::1)";

  const firstGroup = (lower.split(":")[0] ?? "").padStart(4, "0");
  if (/^f[cd]/.test(firstGroup))
    return "a unique-local IPv6 address (fc00::/7)";
  if (/^fe[89ab]/.test(firstGroup))
    return "a link-local IPv6 address (fe80::/10)";
  if (/^ff/.test(firstGroup)) return "a multicast IPv6 address (ff00::/8)";

  return null;
}

export function validatePublicHttpUrl(raw: string): UrlGuardResult {
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    return { ok: false, reason: `Invalid URL "${raw}"` };
  }

  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return {
      ok: false,
      reason: `Only http:// and https:// URLs are allowed (got "${parsed.protocol}")`,
    };
  }

  const hostname = parsed.hostname.toLowerCase();
  if (!hostname) {
    return { ok: false, reason: `${PRIVATE_MSG}: URL has no hostname` };
  }

  if (hostname === "localhost" || hostname.endsWith(".localhost")) {
    return {
      ok: false,
      reason: `${PRIVATE_MSG}: "${hostname}" is a loopback (localhost) address`,
    };
  }

  if (hostname.endsWith(".local")) {
    return {
      ok: false,
      reason: `${PRIVATE_MSG}: "${hostname}" uses the reserved ".local" mDNS suffix`,
    };
  }

  const ipv4Label = ipv4RangeLabel(hostname);
  if (ipv4Label) {
    return {
      ok: false,
      reason: `${PRIVATE_MSG}: "${hostname}" is ${ipv4Label}`,
    };
  }

  const ipv6Label = ipv6RangeLabel(parsed.hostname);
  if (ipv6Label) {
    return {
      ok: false,
      reason: `${PRIVATE_MSG}: "${parsed.hostname}" is ${ipv6Label}`,
    };
  }

  return { ok: true, url: raw };
}

export type UrlResolveResult =
  | {
      ok: true;
      url: string;
      hostname: string;
      addresses: Array<{ address: string; family: number }>;
    }
  | { ok: false; reason: string };

const DEFAULT_DNS_TIMEOUT_MS = 5_000;

export async function resolvePublicHttpUrl(
  raw: string,
  options?: {
    lookupFn?: (
      hostname: string,
    ) => Promise<Array<{ address: string; family: number }>>;
    timeoutMs?: number;
  },
): Promise<UrlResolveResult> {
  const syncResult = validatePublicHttpUrl(raw);
  if (!syncResult.ok) return syncResult;

  try {
    const parsed = new URL(raw);
    const hostname = parsed.hostname;
    const bare = hostname.startsWith("[") ? hostname.slice(1, -1) : hostname;
    const ipFamily = net.isIP(bare);

    // If hostname is already an IP literal, the sync validation already verified its ranges
    if (ipFamily) {
      return {
        ok: true,
        url: raw,
        hostname: hostname.toLowerCase(),
        addresses: [{ address: bare, family: ipFamily }],
      };
    }

    const lookupFn =
      options?.lookupFn ??
      (async (host: string) => {
        const records = await dns.lookup(host, { all: true });
        return records;
      });
    const timeoutMs = options?.timeoutMs ?? DEFAULT_DNS_TIMEOUT_MS;

    const addresses = await Promise.race([
      lookupFn(hostname),
      new Promise<never>((_resolve, reject) =>
        setTimeout(
          () => reject(new Error(`DNS lookup timed out after ${timeoutMs}ms`)),
          timeoutMs,
        ),
      ),
    ]);
    if (addresses.length === 0) {
      return {
        ok: false,
        reason: `Could not resolve hostname "${raw}": no addresses returned`,
      };
    }

    for (const record of addresses) {
      if (record.family === 4) {
        const label = ipv4RangeLabel(record.address);
        if (label) {
          return {
            ok: false,
            reason: `${PRIVATE_MSG}: "${hostname}" resolves to ${record.address} which is ${label}`,
          };
        }
      } else if (record.family === 6) {
        const label = ipv6RangeLabel(record.address);
        if (label) {
          return {
            ok: false,
            reason: `${PRIVATE_MSG}: "${hostname}" resolves to ${record.address} which is ${label}`,
          };
        }
      } else {
        return {
          ok: false,
          reason: `${PRIVATE_MSG}: "${hostname}" resolved to unsupported address family ${record.family}`,
        };
      }
    }

    return {
      ok: true,
      url: raw,
      hostname: hostname.toLowerCase(),
      addresses,
    };
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    return {
      ok: false,
      reason: `Could not resolve hostname "${raw}": ${message}`,
    };
  }
}

export async function validatePublicHttpUrlAsync(
  raw: string,
  options?: {
    lookupFn?: (
      hostname: string,
    ) => Promise<Array<{ address: string; family: number }>>;
  },
): Promise<UrlGuardResult> {
  const resolved = await resolvePublicHttpUrl(raw, options);
  if (!resolved.ok) return resolved;
  return { ok: true, url: resolved.url };
}
