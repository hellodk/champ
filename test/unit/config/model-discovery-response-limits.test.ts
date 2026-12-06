import { describe, it, expect, vi } from "vitest";
import {
  MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES,
  discoverModels,
  testEndpoint,
  testToolCalling,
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

  it("rejects oversized tool-calling probe responses and differentiates passed/unknown/unsupported", async () => {
    const oversized = "x".repeat(MAX_PROVIDER_DISCOVERY_RESPONSE_BYTES + 1);
    const oversizedRes = await testToolCalling(
      endpoint,
      "qwen3:8b",
      undefined,
      depsWithBody(oversized),
    );
    expect(oversizedRes.ok).toBe(false);
    expect(oversizedRes.status).toBe("error");
    expect(oversizedRes.error).toContain("exceeds the provider response limit");

    const passedRes = await testToolCalling(
      endpoint,
      "qwen3:8b",
      undefined,
      depsWithBody(
        JSON.stringify({
          message: { tool_calls: [{ function: { name: "ping_tool" } }] },
        }),
      ),
    );
    expect(passedRes.ok).toBe(true);
    expect(passedRes.supported).toBe(true);
    expect(passedRes.status).toBe("passed");

    const unknownRes = await testToolCalling(
      endpoint,
      "qwen3:8b",
      undefined,
      depsWithBody(JSON.stringify({ message: { content: "hi" } })),
    );
    expect(unknownRes.ok).toBe(false);
    expect(unknownRes.supported).toBe(false);
    expect(unknownRes.status).toBe("unknown");

    const unsupportedRes = await testToolCalling(
      endpoint,
      "qwen3:8b",
      undefined,
      {
        fetch: vi.fn(
          async () =>
            new Response(
              JSON.stringify({ error: "model does not support tools" }),
              { status: 400 },
            ),
        ),
        now: () => "2026-11-29T00:00:00.000Z",
      },
    );
    expect(unsupportedRes.ok).toBe(false);
    expect(unsupportedRes.supported).toBe(false);
    expect(unsupportedRes.status).toBe("unsupported");
  });
});
