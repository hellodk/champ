import { describe, expect, it, vi } from "vitest";
import {
  KNOWN_LOCAL_ENDPOINTS,
  detectKnownLocalEndpoints,
  formatModelFactLine,
  verifyProviderConnection,
} from "@/config/onboarding-flow";

describe("shared 4-step onboarding flow", () => {
  it("detects only known localhost endpoints on explicit invocation", async () => {
    const requestedUrls: string[] = [];
    const fetchStub = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      requestedUrls.push(url);
      if (url === "http://localhost:11434/api/tags") {
        return new Response(
          JSON.stringify({
            models: [
              {
                name: "qwen3-coder",
                model: "qwen3-coder",
                context_length: 32768,
                capabilities: ["tools"],
              },
            ],
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      throw new Error("ECONNREFUSED");
    }) as typeof fetch;

    const detected = await detectKnownLocalEndpoints({
      fetch: fetchStub,
      now: () => "2026-12-06T00:00:00.000Z",
    });

    expect(requestedUrls).toHaveLength(KNOWN_LOCAL_ENDPOINTS.length);
    expect(requestedUrls.every((u) => u.startsWith("http://localhost:"))).toBe(
      true,
    );
    expect(detected).toHaveLength(1);
    expect(detected[0]).toMatchObject({
      provider: "ollama",
      baseUrl: "http://localhost:11434",
    });
    expect(detected[0].models[0].id).toBe("qwen3-coder");
  });

  it("reports separate connectivity, auth, discovery, inference, and tool-calling results truthfully", async () => {
    // Reachable server returning 401 -> connectivity reachable, auth failed, not_ready
    const authFailFetch = vi.fn(
      async () => new Response("unauthorized", { status: 401 }),
    ) as typeof fetch;
    const authFail = await verifyProviderConnection(
      {
        provider: "openai",
        baseUrl: "https://api.openai.com/v1",
        apiKey: "sk-bad",
        runToolProbe: true,
      },
      { fetch: authFailFetch, now: () => "2026-12-06T00:00:00.000Z" },
    );
    expect(authFail.verification).toMatchObject({
      connectivity: "reachable",
      authentication: "failed",
      discovery: { status: "none", count: 0 },
      inference: "not_run",
      toolCalling: "skipped",
      readiness: "not_ready",
    });

    // Connectivity + discovery ok, inference 507 fails -> readiness partial (never ready!)
    const infFailFetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith("/v1/models")) {
        return new Response(JSON.stringify({ data: [{ id: "gemma-4" }] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(JSON.stringify({ error: "oom" }), { status: 507 });
    }) as typeof fetch;
    const infFail = await verifyProviderConnection(
      {
        provider: "vllm",
        baseUrl: "http://localhost:8000/v1",
        runToolProbe: true,
      },
      { fetch: infFailFetch, now: () => "2026-12-06T00:00:00.000Z" },
    );
    expect(infFail.verification).toMatchObject({
      connectivity: "reachable",
      authentication: "not_required",
      discovery: { status: "ok", count: 1 },
      inference: "failed",
      toolCalling: "skipped",
      readiness: "partial",
    });
  });

  it("formats known model facts and labels missing facts as unknown", () => {
    expect(
      formatModelFactLine(
        {
          id: "qwen3-coder",
          contextWindow: 32768,
          capabilitySet: { tools: "yes" },
        },
        "Ollama",
      ),
    ).toBe(
      "provider: Ollama  context: 32k (reported)  tools: supported  status: available",
    );
    expect(formatModelFactLine({ id: "qwen2.5-coder" }, "Ollama")).toBe(
      "provider: Ollama  context: unknown  tools: unknown  status: available",
    );
  });
});
