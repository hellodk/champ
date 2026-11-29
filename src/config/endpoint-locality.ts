/**
 * Endpoint locality helpers shared by configuration diagnostics.
 * Kept free of runtime dependencies so both CLI and extension can use it.
 */

const LOCAL_PROVIDER_KINDS = new Set(["ollama", "llamacpp", "llama.cpp"]);

/** True for loopback, link-local hostnames and RFC1918 addresses. */
export function isLocalEndpoint(baseUrl: string | undefined): boolean {
  if (!baseUrl) return false;
  try {
    const url = new URL(baseUrl);
    const host = url.hostname.toLowerCase().replace(/^\[|\]$/g, "");
    if (host === "localhost" || host === "::1" || host.endsWith(".local")) {
      return true;
    }
    if (/^127\./.test(host)) return true;
    const octets = host.split(".").map(Number);
    return (
      octets.length === 4 &&
      octets.every((n) => Number.isInteger(n) && n >= 0 && n <= 255) &&
      (octets[0] === 10 ||
        (octets[0] === 172 && octets[1] >= 16 && octets[1] <= 31) ||
        (octets[0] === 192 && octets[1] === 168))
    );
  } catch {
    return false;
  }
}

/** True when the endpoint is local by provider kind or URL. */
export function isLocalEndpointConfig(
  provider: string,
  baseUrl: string | undefined,
): boolean {
  return (
    LOCAL_PROVIDER_KINDS.has(provider.toLowerCase()) || isLocalEndpoint(baseUrl)
  );
}
