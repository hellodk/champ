/**
 * TDD: `champ setup` hardening — verify the saved endpoint and let the
 * operator assign tasks, without leaking credentials.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import type { KeyringBackend } from "@/config/credential-store";
import { ChainCredentialStore } from "@/config/credential-store";
import { EndpointRegistry } from "@/config/endpoint-registry";
import { discoverModels, testEndpoint } from "@/config/model-discovery";
import { EndpointRepository } from "@/config/provider-repository";
import {
  formatVerificationLine,
  runSetup,
  type SetupPrompts,
} from "@/cli/setup";

const keyring = (): KeyringBackend => {
  const map = new Map<string, string>();
  return {
    isAvailable: () => true,
    unavailableReason: () => undefined,
    get: async (id) => map.get(id),
    set: async (id, secret) => {
      map.set(id, secret);
    },
    delete: async (id) => {
      map.delete(id);
    },
  };
};

describe("cli setup hardening", () => {
  const dirs: string[] = [];
  afterEach(() => {
    vi.restoreAllMocks();
    for (const dir of dirs.splice(0)) {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  const harness = () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "champ-setup-harden-"));
    dirs.push(home);
    const registry = new EndpointRegistry({
      repository: new EndpointRepository({ homeDir: home }),
      credentials: new ChainCredentialStore({ keyring: keyring(), env: {} }),
      discovery: { discoverModels, testEndpoint },
      now: () => "2026-11-23T05:00:00.000Z",
      fetch: (async () =>
        new Response(JSON.stringify({ data: [{ id: "m1" }] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })) as typeof fetch,
    });
    const lines: string[] = [];
    return { registry, lines };
  };

  it("verifies the saved endpoint and assigns selected tasks", async () => {
    const { registry, lines } = harness();
    const pickTasks = vi.fn(async () => ["coding", "chat"] as const);
    const prompts: SetupPrompts = {
      choose: async () => "vllm",
      input: vi
        .fn()
        .mockResolvedValueOnce("http://localhost:8000/v1")
        .mockResolvedValueOnce("Local vLLM"),
      secret: async () => undefined,
      confirm: async () => true,
      pickModel: async () => "m1",
      pickTasks,
    };

    const result = await runSetup({
      registry,
      prompts,
      writeLine: (line) => lines.push(line),
      probeFetch: (async () =>
        new Response(JSON.stringify({ data: [{ id: "m1" }] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })) as typeof fetch,
    });

    expect(result.saved).toBe(true);
    expect(result.verified).toBe(true);
    expect(
      lines.some((line) => /^Verification: connectivity\+auth ok\b/.test(line)),
    ).toBe(true);
    expect(lines.some((line) => /^Verification: ok\b/.test(line))).toBe(false);
    expect(pickTasks).toHaveBeenCalledTimes(1);

    if (!result.endpointId) throw new Error("missing endpoint id");
    expect((await registry.resolveAssignment("coding"))?.endpoint.id).toBe(
      result.endpointId,
    );
    expect((await registry.resolveAssignment("chat"))?.endpoint.id).toBe(
      result.endpointId,
    );
    expect((await registry.resolveAssignment("completion"))?.endpoint.id).toBe(
      result.endpointId,
    );
  });

  it("detects an existing stored key for the selected provider", async () => {
    const { registry } = harness();
    const authFetch = (async (_url: RequestInfo | URL, init?: RequestInit) => {
      const headers = (init?.headers ?? {}) as Record<string, string>;
      if (!headers.Authorization) {
        return new Response("unauthorized", { status: 401 });
      }
      return new Response(JSON.stringify({ data: [{ id: "m1" }] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }) as typeof fetch;
    const prompts: SetupPrompts = {
      choose: async () => "openai",
      input: vi
        .fn()
        .mockResolvedValueOnce("https://api.openai.com/v1")
        .mockResolvedValueOnce("gpt-4o")
        .mockResolvedValueOnce("OpenAI primary"),
      secret: async () => "sk-existing",
      confirm: async () => true,
      pickModel: async () => "m1",
    };

    const first = await runSetup({
      registry,
      prompts,
      writeLine: () => {},
      probeFetch: authFetch,
    });
    expect(first.saved).toBe(true);
    expect(await registry.hasStoredCredentialForProvider("openai")).toBe(true);
  });

  it("labels connectivity-only verification explicitly", () => {
    const line = formatVerificationLine({
      ok: true,
      mode: "connectivity+auth",
      statusCode: 200,
      detail: "reachable (use --inference to test generation)",
    });

    expect(line).toMatch(/^Verification: connectivity\+auth ok\b/);
    expect(line).not.toMatch(/^Verification: ok\b/);
  });

  it("labels inference verification as inference", () => {
    const line = formatVerificationLine({
      ok: true,
      mode: "inference",
      statusCode: 200,
      detail: "inference ok (m1)",
    });

    expect(line).toMatch(/^Verification: inference ok\b/);
    expect(line).toContain("inference ok (m1)");
  });

  it("runs connection, discovery, inference, optional tool-calling, and reports readiness", async () => {
    const { registry, lines } = harness();
    const prompts: SetupPrompts = {
      choose: async () => "vllm",
      input: vi
        .fn()
        .mockResolvedValueOnce("http://localhost:8000/v1")
        .mockResolvedValueOnce("Local vLLM"),
      secret: async () => undefined,
      confirm: async () => true,
      pickModel: async () => "m1",
      confirmToolProbe: async () => true,
    };

    const result = await runSetup({
      registry,
      prompts,
      writeLine: (line) => lines.push(line),
      probeFetch: (async (url: RequestInfo | URL, init?: RequestInit) => {
        if (String(url).endsWith("/chat/completions")) {
          const parsedBody = init?.body
            ? (JSON.parse(String(init.body)) as { tools?: unknown[] })
            : {};
          if (Array.isArray(parsedBody.tools) && parsedBody.tools.length > 0) {
            return new Response(
              JSON.stringify({
                choices: [
                  {
                    message: {
                      tool_calls: [
                        {
                          id: "call_1",
                          type: "function",
                          function: { name: "ping_tool", arguments: "{}" },
                        },
                      ],
                    },
                  },
                ],
              }),
              { status: 200, headers: { "content-type": "application/json" } },
            );
          }
          return new Response(
            JSON.stringify({ choices: [{ message: { content: "ok" } }] }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response(JSON.stringify({ data: [{ id: "m1" }] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }) as typeof fetch,
    });

    expect(result.saved).toBe(true);
    expect(result.verified).toBe(true);
    expect(result.verification).toMatchObject({
      connectivityOk: true,
      authOk: true,
      connectionOk: true,
      discoveryOk: true,
      inferenceOk: true,
      inferenceTested: true,
      toolCalling: "passed",
      readiness: "ready",
    });
    expect(lines.some((l) => l.startsWith("Verification: inference ok"))).toBe(
      true,
    );
    expect(
      lines.some((l) => l.startsWith("Verification: tool-calling ok")),
    ).toBe(true);
    expect(lines.some((l) => l.startsWith("Readiness: ready"))).toBe(true);
  });

  it("marks readiness partial and verified=false when connectivity succeeds but inference fails", async () => {
    const home = fs.mkdtempSync(
      path.join(os.tmpdir(), "champ-setup-inf-fail-"),
    );
    dirs.push(home);
    const registryFetch = (async (url: RequestInfo | URL) => {
      if (String(url).endsWith("/chat/completions")) {
        return new Response(JSON.stringify({ error: "model load failed" }), {
          status: 507,
        });
      }
      return new Response(JSON.stringify({ data: [{ id: "m1" }] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }) as typeof fetch;
    const registry = new EndpointRegistry({
      repository: new EndpointRepository({ homeDir: home }),
      credentials: new ChainCredentialStore({ keyring: keyring(), env: {} }),
      discovery: { discoverModels, testEndpoint },
      now: () => "2026-11-23T05:00:00.000Z",
      fetch: registryFetch,
    });
    const lines: string[] = [];

    const result = await runSetup({
      registry,
      prompts: {
        choose: async () => "vllm",
        input: vi
          .fn()
          .mockResolvedValueOnce("http://localhost:8000/v1")
          .mockResolvedValueOnce("oMLX"),
        secret: async () => undefined,
        confirm: async () => true,
        pickModel: async () => "m1",
      },
      writeLine: (line) => lines.push(line),
      probeFetch: registryFetch,
    });

    expect(result.saved).toBe(true);
    expect(result.verified).toBe(false);
    expect(result.verification).toMatchObject({
      connectivityOk: true,
      authOk: true,
      connectionOk: true,
      discoveryOk: true,
      inferenceOk: false,
      inferenceTested: true,
      toolCalling: "skipped",
      readiness: "partial",
    });
    expect(lines.some((l) => l.startsWith("Readiness: partial"))).toBe(true);
  });

  it("distinguishes connectivity from auth failure on HTTP 401", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "champ-setup-401-"));
    dirs.push(home);
    const registryFetch = (async () =>
      new Response(JSON.stringify({ error: "invalid api key" }), {
        status: 401,
      })) as typeof fetch;
    const registry = new EndpointRegistry({
      repository: new EndpointRepository({ homeDir: home }),
      credentials: new ChainCredentialStore({ keyring: keyring(), env: {} }),
      discovery: { discoverModels, testEndpoint },
      now: () => "2026-11-23T05:00:00.000Z",
      fetch: registryFetch,
    });
    const lines: string[] = [];

    const result = await runSetup({
      registry,
      prompts: {
        choose: async () => "vllm",
        input: vi
          .fn()
          .mockResolvedValueOnce("http://localhost:8000/v1")
          .mockResolvedValueOnce("manual-m1")
          .mockResolvedValueOnce("Protected vLLM"),
        secret: async () => "sk-wrong",
        confirm: async () => true,
        pickModel: async () => undefined,
      },
      writeLine: (line) => lines.push(line),
      probeFetch: registryFetch,
    });

    expect(result.saved).toBe(true);
    expect(result.verified).toBe(false);
    expect(result.verification).toMatchObject({
      connectivityOk: true,
      authOk: false,
      connectionOk: false,
      discoveryOk: false,
      discovery: "manual",
      discoveredCount: 0,
      inferenceOk: false,
      inferenceTested: false,
      toolCalling: "skipped",
      readiness: "not_ready",
    });
    expect(lines.some((l) => l.includes("connectivity=pass, auth=fail"))).toBe(
      true,
    );
  });

  it("reports connectivityOk=false and readiness=not_ready when endpoint is unreachable", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "champ-setup-offline-"));
    dirs.push(home);
    const offlineFetch = (async () => {
      throw new Error("ECONNREFUSED");
    }) as typeof fetch;
    const registry = new EndpointRegistry({
      repository: new EndpointRepository({ homeDir: home }),
      credentials: new ChainCredentialStore({ keyring: keyring(), env: {} }),
      discovery: { discoverModels, testEndpoint },
      now: () => "2026-11-23T05:00:00.000Z",
      fetch: offlineFetch,
    });

    const result = await runSetup({
      registry,
      prompts: {
        choose: async () => "ollama",
        input: vi
          .fn()
          .mockResolvedValueOnce("http://localhost:11434")
          .mockResolvedValueOnce("qwen3:8b")
          .mockResolvedValueOnce("Offline Ollama"),
        secret: async () => undefined,
        confirm: async () => true,
        pickModel: async () => undefined,
      },
      writeLine: () => {},
      probeFetch: offlineFetch,
    });

    expect(result.saved).toBe(true);
    expect(result.verified).toBe(false);
    expect(result.verification).toMatchObject({
      connectivityOk: false,
      authOk: false,
      connectionOk: false,
      discoveryOk: false,
      discovery: "manual",
      inferenceOk: false,
      inferenceTested: false,
      toolCalling: "skipped",
      readiness: "not_ready",
    });
  });

  it("reports toolCalling truthfully for unknown, unsupported, and error probe responses", async () => {
    const runProbeCase = async (
      toolResponse: Response | Error,
      expectedStatus: "unknown" | "unsupported" | "error",
    ) => {
      const home = fs.mkdtempSync(
        path.join(os.tmpdir(), `champ-setup-tool-${expectedStatus}-`),
      );
      dirs.push(home);
      const customFetch = (async (
        url: RequestInfo | URL,
        init?: RequestInit,
      ) => {
        if (String(url).endsWith("/chat/completions")) {
          const parsedBody = init?.body
            ? (JSON.parse(String(init.body)) as { tools?: unknown[] })
            : {};
          if (Array.isArray(parsedBody.tools) && parsedBody.tools.length > 0) {
            if (toolResponse instanceof Error) throw toolResponse;
            return toolResponse;
          }
          return new Response(
            JSON.stringify({ choices: [{ message: { content: "ok" } }] }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response(JSON.stringify({ data: [{ id: "m1" }] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }) as typeof fetch;

      const registry = new EndpointRegistry({
        repository: new EndpointRepository({ homeDir: home }),
        credentials: new ChainCredentialStore({ keyring: keyring(), env: {} }),
        discovery: { discoverModels, testEndpoint },
        now: () => "2026-11-23T05:00:00.000Z",
        fetch: customFetch,
      });

      const result = await runSetup({
        registry,
        prompts: {
          choose: async () => "vllm",
          input: vi
            .fn()
            .mockResolvedValueOnce("http://localhost:8000/v1")
            .mockResolvedValueOnce("Local vLLM"),
          secret: async () => undefined,
          confirm: async () => true,
          pickModel: async () => "m1",
          confirmToolProbe: async () => true,
        },
        writeLine: () => {},
        probeFetch: customFetch,
      });

      expect(result.verification?.inferenceOk).toBe(true);
      expect(result.verification?.toolCalling).toBe(expectedStatus);
      expect(result.verification?.readiness).toBe("ready");
    };

    await runProbeCase(
      new Response(
        JSON.stringify({ choices: [{ message: { content: "ok" } }] }),
        { status: 200, headers: { "content-type": "application/json" } },
      ),
      "unknown",
    );
    await runProbeCase(
      new Response(JSON.stringify({ error: "tool calling is not supported" }), {
        status: 400,
        headers: { "content-type": "application/json" },
      }),
      "unsupported",
    );
    await runProbeCase(
      new Response(JSON.stringify({ error: "internal server error" }), {
        status: 500,
        headers: { "content-type": "application/json" },
      }),
      "error",
    );
  });

  it("runs the full 4-step CLI onboarding flow when source and security prompts are provided", async () => {
    const { registry, lines } = harness();
    const persisted: Array<{
      permissionProfile: string;
      indexingEnabled: boolean;
    }> = [];
    const prompts: SetupPrompts = {
      chooseSource: async (_hasExisting, detectLocal) => {
        const found = await detectLocal();
        expect(found[0]?.baseUrl).toBe("http://localhost:11434");
        return { source: "local", detectedEndpoint: found[0] };
      },
      choose: async () => "ollama",
      input: vi
        .fn()
        .mockResolvedValueOnce("http://localhost:11434")
        .mockResolvedValueOnce("Local Ollama"),
      secret: async () => undefined,
      confirm: async () => true,
      pickModel: async () => "qwen3-coder",
      chooseSecurityProfile: async () => "supervised",
      toggleSemanticIndexing: async () => true,
    };

    const result = await runSetup({
      registry,
      prompts,
      writeLine: (line) => lines.push(line),
      probeFetch: (async (url: RequestInfo | URL) => {
        if (String(url).endsWith("/api/tags")) {
          return new Response(
            JSON.stringify({
              models: [{ name: "qwen3-coder", model: "qwen3-coder" }],
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        if (String(url).endsWith("/api/generate")) {
          return new Response(JSON.stringify({ response: "ok" }), {
            status: 200,
            headers: { "content-type": "application/json" },
          });
        }
        return new Response("not found", { status: 404 });
      }) as typeof fetch,
      persistSecuritySettings: async (settings) => {
        persisted.push(settings);
      },
    });

    expect(result.saved).toBe(true);
    expect(result.permissionProfile).toBe("supervised");
    expect(result.indexingEnabled).toBe(true);
    expect(result.verificationDetail).toMatchObject({
      connectivity: "reachable",
      authentication: "not_required",
      discovery: { status: "ok", count: 1 },
      inference: "passed",
      readiness: "ready",
    });
    expect(persisted).toEqual([
      { permissionProfile: "supervised", indexingEnabled: true },
    ]);
  });
});
