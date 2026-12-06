import React from "react";
import { render } from "ink-testing-library";
import { describe, expect, it, vi } from "vitest";
import { App } from "@/tui/app";
import type { TuiRuntime } from "@/tui/runtime";

function runtime(overrides: Partial<TuiRuntime> = {}): TuiRuntime {
  return {
    header: {
      version: "test",
      model: "test-model",
      workspace: "/repo",
      sessionId: "sess_1",
    },
    initialEndpoints: [],
    initialScreen: "providers",
    submit: vi.fn(async () => ({ text: "", aborted: false })),
    abort: vi.fn(),
    refreshEndpoints: vi.fn(async () => []),
    addEndpoint: vi.fn(async () => "Added"),
    updateEndpoint: vi.fn(async () => "Updated"),
    selectModel: vi.fn(async () => "ok"),
    testEndpoint: vi.fn(async () => "ok"),
    validate: vi.fn(async () => []),
    doctor: vi.fn(async () => ({ healthy: true, lines: [] })),
    exportRedacted: vi.fn(async () => "{}"),
    exit: vi.fn(),
    ...overrides,
  };
}

async function waitForProviders(
  view: ReturnType<typeof render>,
): Promise<void> {
  await vi.waitFor(() => {
    expect(view.lastFrame()).toContain("Endpoints");
  });
  await new Promise((resolve) => setTimeout(resolve, 40));
}

describe("TUI 4-step onboarding view", () => {
  it("walks through local detection, separate verification, model facts, and security profile", async () => {
    const completeOnboarding = vi.fn(async () => ({
      endpointId: "ep_local1",
      message: "Configured Ollama (qwen3-coder) with read-only profile",
    }));
    const detectLocalEndpoints = vi.fn(async () => [
      {
        provider: "ollama" as const,
        label: "Ollama",
        baseUrl: "http://localhost:11434",
        models: [
          {
            id: "qwen3-coder",
            contextWindow: 32768,
            capabilitySet: { tools: "yes" as const },
          },
        ],
      },
    ]);
    const verifyOnboardingConnection = vi.fn(async () => ({
      verification: {
        connectivity: "reachable" as const,
        authentication: "not_required" as const,
        discovery: { status: "ok" as const, count: 1 },
        inference: "passed" as const,
        toolCalling: "passed" as const,
        readiness: "ready" as const,
      },
      models: [
        {
          id: "qwen3-coder",
          contextWindow: 32768,
          capabilitySet: { tools: "yes" as const },
        },
      ],
    }));

    const rt = runtime({
      detectLocalEndpoints,
      verifyOnboardingConnection,
      completeOnboarding,
      refreshEndpoints: vi.fn(async () => [
        {
          id: "ep_local1",
          name: "Ollama",
          provider: "ollama",
          baseUrl: "http://localhost:11434",
          hasCredential: false,
          models: ["qwen3-coder"],
        },
      ]),
    });

    const view = render(<App runtime={rt} />);
    await waitForProviders(view);

    // Open 4-step onboarding with W
    view.stdin.write("w");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("Step 1 of 4 — Inference source");
    });

    // Detect local endpoints with D
    view.stdin.write("d");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain(
        "http://localhost:11434 (Ollama, 1 models)",
      );
    });

    // Pick detected endpoint 1 -> lands on Step 2
    view.stdin.write("1");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("Step 2 of 4 — Connect provider");
    });
    await new Promise((resolve) => setTimeout(resolve, 30));

    // Run separate verification with Ctrl+T
    view.stdin.write("\u0014");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("✓ reachable");
      expect(frame).toContain("✓ not required");
      expect(frame).toContain("✓ 1 model(s) found");
      expect(frame).toContain("✓ responded");
      expect(frame).toContain("✓ supported");
    });

    // Continue to Step 3 (Model selection)
    view.stdin.write("\t"); // focus -> next
    await new Promise((resolve) => setTimeout(resolve, 20));
    view.stdin.write("\r");
    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Step 3 of 4 — Model selection");
      expect(frame).toContain("qwen3-coder");
      expect(frame).toContain("32k (reported)");
    });

    // Continue to Step 4 (Security & execution)
    await new Promise((resolve) => setTimeout(resolve, 30));
    view.stdin.write("\r");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("Step 4 of 4 — Security & execution");
    });
    await new Promise((resolve) => setTimeout(resolve, 30));

    // Select Read-only (Down arrow) + toggle indexing (I) + finish (Enter)
    view.stdin.write("\u001b[B");
    await new Promise((resolve) => setTimeout(resolve, 20));
    view.stdin.write("i");
    await new Promise((resolve) => setTimeout(resolve, 20));
    view.stdin.write("\r");

    await vi.waitFor(() => {
      const frame = view.lastFrame() ?? "";
      expect(frame).toContain("Champ is ready");
      expect(frame).toContain("✓ Inference test passed");
      expect(frame).toContain("✓ Permission profile: read-only");
    });

    expect(completeOnboarding).toHaveBeenCalledWith(
      expect.objectContaining({
        provider: "ollama",
        model: "qwen3-coder",
        permissionProfile: "read-only",
        enableIndexing: true,
      }),
    );

    // Press 1 to Start chat
    view.stdin.write("1");
    await vi.waitFor(() => {
      expect(view.lastFrame()).toContain("type a message");
    });
    view.unmount();
  });
});
