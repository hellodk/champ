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
  { ok: true; url: string } | { ok: false; reason: string };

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

/**
 * Expand an IPv6 literal (with optional `::` compression and optional dotted-quad tail)
 * into eight 16-bit hextets. Returns null if the input is not a valid IPv6 literal.
 */
function parseIpv6Hextets(raw: string): number[] | null {
  const bare =
    raw.startsWith("[") && raw.endsWith("]") ? raw.slice(1, -1) : raw;
  // Strip optional zone id (e.g. fe80::1%eth0)
  const noZone = bare.split("%")[0] ?? "";
  if (!noZone.includes(":")) return null;

  let normalized = noZone.toLowerCase();
  // Convert embedded dotted-quad IPv4 tail (e.g. ::ffff:192.0.2.128 or 64:ff9b::169.254.169.254)
  const lastColon = normalized.lastIndexOf(":");
  const tail = normalized.slice(lastColon + 1);
  if (tail.includes(".")) {
    const parts = tail.split(".");
    if (parts.length !== 4) return null;
    const octets = parts.map((p) => (/^\d{1,3}$/.test(p) ? Number(p) : NaN));
    if (octets.some((o) => Number.isNaN(o) || o < 0 || o > 255)) return null;
    const hi = ((octets[0] << 8) | octets[1]).toString(16);
    const lo = ((octets[2] << 8) | octets[3]).toString(16);
    normalized = `${normalized.slice(0, lastColon + 1)}${hi}:${lo}`;
  }

  const halves = normalized.split("::");
  if (halves.length > 2) return null;

  const parseGroups = (part: string): number[] | null => {
    if (part === "") return [];
    const groups = part.split(":");
    const out: number[] = [];
    for (const g of groups) {
      if (!/^[0-9a-f]{1,4}$/.test(g)) return null;
      out.push(parseInt(g, 16));
    }
    return out;
  };

  const left = parseGroups(halves[0] ?? "");
  if (!left) return null;
  if (halves.length === 1) {
    return left.length === 8 ? left : null;
  }
  const right = parseGroups(halves[1] ?? "");
  if (!right) return null;
  const missing = 8 - (left.length + right.length);
  if (missing < 1) return null;
  return [...left, ...new Array<number>(missing).fill(0), ...right];
}

function hextetsToIpv4(hi: number, lo: number): string {
  return `${(hi >> 8) & 0xff}.${hi & 0xff}.${(lo >> 8) & 0xff}.${lo & 0xff}`;
}

function ipv6RangeLabel(host: string): string | null {
  const bare =
    host.startsWith("[") && host.endsWith("]") ? host.slice(1, -1) : host;
  if (!bare.includes(":")) return null;

  const h = parseIpv6Hextets(bare);
  if (!h) {
    // Fallback for malformed IPv6-like strings
    const lower = bare.toLowerCase();
    if (lower === "::1" || lower === "::")
      return "an IPv6 loopback address (::1)";
    return null;
  }

  const allZeroPrefix6 =
    h[0] === 0 && h[1] === 0 && h[2] === 0 && h[3] === 0 && h[4] === 0;

  // Unspecified (::) and loopback (::1)
  if (
    allZeroPrefix6 &&
    h[5] === 0 &&
    h[6] === 0 &&
    (h[7] === 0 || h[7] === 1)
  ) {
    return "an IPv6 loopback address (::1)";
  }

  // IPv4-mapped (::ffff:0:0/96) and IPv4-compatible (::/96)
  if (allZeroPrefix6 && (h[5] === 0xffff || h[5] === 0)) {
    const dotted = hextetsToIpv4(h[6], h[7]);
    const label = ipv4RangeLabel(dotted);
    return label ? `${label}, embedded in IPv6 "${host}"` : null;
  }

  // NAT64 well-known prefix (64:ff9b::/96, RFC 6052)
  if (
    h[0] === 0x0064 &&
    h[1] === 0xff9b &&
    h[2] === 0 &&
    h[3] === 0 &&
    h[4] === 0 &&
    h[5] === 0
  ) {
    const dotted = hextetsToIpv4(h[6], h[7]);
    const label = ipv4RangeLabel(dotted);
    return label
      ? `a NAT64-translated ${label} (64:ff9b::/96)`
      : "a NAT64 well-known translation address (64:ff9b::/96)";
  }

  // NAT64 local-use prefix (64:ff9b:1::/48, RFC 8215)
  if (h[0] === 0x0064 && h[1] === 0xff9b && h[2] === 0x0001) {
    return "a NAT64 local-use translation address (64:ff9b:1::/48)";
  }

  // 6to4 transition prefix (2002::/16, RFC 3056) — embeds IPv4 in h[1]:h[2]
  if (h[0] === 0x2002) {
    const dotted = hextetsToIpv4(h[1], h[2]);
    const label = ipv4RangeLabel(dotted);
    if (label) {
      return `a 6to4-embedded ${label} (2002::/16)`;
    }
  }

  // Teredo tunneling (2001:0000::/32, RFC 4380) — embeds XOR-obfuscated IPv4 in h[6]:h[7]
  if (h[0] === 0x2001 && h[1] === 0x0000) {
    return "a Teredo tunneling IPv6 address (2001::/32)";
  }

  // Discard-only (100::/64), documentation (2001:db8::/32), benchmarking (2001:2::/48)
  if (h[0] === 0x0100 && h[1] === 0 && h[2] === 0 && h[3] === 0) {
    return "a discard-only IPv6 address (100::/64)";
  }
  if (h[0] === 0x2001 && h[1] === 0x0db8) {
    return "a documentation IPv6 address (2001:db8::/32)";
  }
  if (h[0] === 0x2001 && h[1] === 0x0002 && h[2] === 0) {
    return "a benchmarking IPv6 address (2001:2::/48)";
  }

  // Unique-local (fc00::/7)
  if ((h[0] & 0xfe00) === 0xfc00)
    return "a unique-local IPv6 address (fc00::/7)";
  // Link-local (fe80::/10)
  if ((h[0] & 0xffc0) === 0xfe80)
    return "a link-local IPv6 address (fe80::/10)";
  // Deprecated site-local (fec0::/10)
  if ((h[0] & 0xffc0) === 0xfec0)
    return "a site-local IPv6 address (fec0::/10)";
  // Multicast (ff00::/8)
  if ((h[0] & 0xff00) === 0xff00) return "a multicast IPv6 address (ff00::/8)";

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
