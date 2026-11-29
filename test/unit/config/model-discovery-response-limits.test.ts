import { describe, it, expect, vi } from "vitest";
import {
  MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES,
  discoverModels,
  testEndpoint,
} from "@/config/model-discovery";
import type { Endpoint } from "@/config/provider-model";

const endpoint: Endpoint = {
  id: "ollama-1",
  name: "Ollama",
  provider: "ollama",
  baseUrl: "http://ollama.example.com:11434",
  credential: null,
  enabled: true,
  isDefault: true,
  models: [],
};

function depsWithBody(body: string) {
  return {
    fetch: vi.fn(async () => new Response(body, { status: 200 })),
    now: () => "2026-11-29T00:00:00.000Z",
  };
}

describe("provider discovery response caps", () => {
  it("rejects an oversized model-discovery response", async () => {
    const body = "x".repeat(MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES + 1);
    const result = await discoverModels(
      endpoint,
      undefined,
      depsWithBody(body),
    );

    expect(result).toEqual([]);
  });

  it("reports an oversized endpoint-probe response", async () => {
    const body = "x".repeat(MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES + 1);
    const result = await testEndpoint(endpoint, undefined, depsWithBody(body));

    expect(result.ok).toBe(false);
    expect(result.error).toContain("exceeds the provider response limit");
  });
});
