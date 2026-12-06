import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";
import {
  SETTINGS_CATEGORIES,
  SETTINGS_REGISTRY,
  serializeSettingsRegistry,
} from "../../../src/config/settings-registry";
import { createSettingsRegistry } from "../../../src/ui/messages";

const ROOT = path.resolve(__dirname, "../../..");
const COMPONENTS_JS = path.join(ROOT, "webview-ui/dist/components.js");

let cachedPanels: {
  mountOnboarding: (
    container: HTMLElement,
    props?: { onDismiss?: () => void; onComplete?: () => void },
  ) => void;
} | null = null;

function loadChampPanels(): {
  mountOnboarding: (
    container: HTMLElement,
    props?: { onDismiss?: () => void; onComplete?: () => void },
  ) => void;
} {
  if (cachedPanels) return cachedPanels;
  const source = readFileSync(COMPONENTS_JS, "utf8");
  cachedPanels = new Function(`${source}\nreturn window.ChampPanels;`)() as {
    mountOnboarding: (
      container: HTMLElement,
      props?: { onDismiss?: () => void; onComplete?: () => void },
    ) => void;
  };
  return cachedPanels;
}

describe("OnboardingPanel (4-step Preact wizard)", () => {
  let container: HTMLElement;
  let posted: unknown[];

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    posted = [];
    (
      window as unknown as { vscode?: { postMessage: (m: unknown) => void } }
    ).vscode = {
      postMessage: (m: unknown) => posted.push(m),
    };
  });

  afterEach(() => {
    container.innerHTML = "";
    container.remove();
    delete (window as unknown as { vscode?: unknown }).vscode;
  });

  afterAll(async () => {
    // Allow any module-level initialization timers in components.js to settle
    // before jsdom tears down global window.
    await new Promise((resolve) => setTimeout(resolve, 100));
  });

  function clickButton(label: string): void {
    const btn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes(label),
    );
    expect(btn, `Expected button containing "${label}"`).toBeDefined();
    btn!.click();
  }

  async function flush(): Promise<void> {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }

  it("walks through all 4 steps and posts completeOnboarding on finish", async () => {
    const { mountOnboarding } = loadChampPanels();
    const onComplete = vi.fn();
    mountOnboarding(container, { onComplete });
    await flush();

    // Step 1: Inference source
    expect(container.textContent).toContain("Step 1 of 4 — Inference source");
    expect(container.textContent).toContain("Local inference");
    expect(container.textContent).toContain("Cloud provider");
    clickButton("Next");
    await flush();

    // Step 2: Connect provider + verification snapshot
    expect(container.textContent).toContain("Step 2 of 4 — Connect provider");
    clickButton("Verify Connection");
    expect(posted).toContainEqual(
      expect.objectContaining({
        type: "verifyOnboardingProvider",
        provider: "ollama",
      }),
    );

    window.dispatchEvent(
      new CustomEvent("champ:onboardingVerification", {
        detail: {
          verification: {
            connectivity: "reachable",
            authentication: "not_required",
            discovery: { status: "ok", count: 1 },
            inference: "passed",
            toolCalling: "unknown",
            readiness: "ready",
          },
          models: [{ id: "llama3.1:8b" }],
        },
      }),
    );
    await flush();
    expect(container.textContent).toContain("Connectivity: reachable");
    expect(container.textContent).toContain("Readiness: ready");

    clickButton("Next");
    await flush();

    // Step 3: Model selection with truthful capability facts
    expect(container.textContent).toContain("Step 3 of 4 — Model selection");
    expect(container.textContent).toContain("llama3.1:8b");
    expect(container.textContent).toContain(
      "context: unknown · tools: unknown",
    );

    clickButton("Next");
    await flush();

    // Step 4: Security & execution
    expect(container.textContent).toContain(
      "Step 4 of 4 — Security & execution",
    );
    expect(container.textContent).toContain("Supervised (recommended)");
    expect(container.textContent).toContain("Read-only");
    expect(container.textContent).toContain("Autonomous");

    clickButton("Save");
    expect(posted).toContainEqual(
      expect.objectContaining({
        type: "completeOnboarding",
        provider: "ollama",
        model: "llama3.1:8b",
        permissionProfile: "supervised",
        enableIndexing: false,
      }),
    );
    expect(onComplete).toHaveBeenCalledTimes(1);
  });

  it("posts firstRunDismissRequest and invokes onDismiss when skipped", async () => {
    const { mountOnboarding } = loadChampPanels();
    const onDismiss = vi.fn();
    mountOnboarding(container, { onDismiss });
    await flush();

    clickButton("Skip");
    expect(posted).toContainEqual({ type: "firstRunDismissRequest" });
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });
});

describe("SETTINGS_REGISTRY webview bridge", () => {
  it("serializes all registry entries without non-JSON validation functions", () => {
    const serialized = serializeSettingsRegistry();
    expect(serialized.length).toBe(SETTINGS_REGISTRY.length);
    for (const item of serialized) {
      expect(typeof item.control).toBe("string");
      expect("validation" in item).toBe(false);
    }

    const msg = createSettingsRegistry({ provider: "ollama" });
    expect(msg.type).toBe("settingsRegistry");
    expect(msg.categories).toEqual(SETTINGS_CATEGORIES);
    expect(msg.settings.length).toBe(SETTINGS_REGISTRY.length);
    expect(msg.values).toEqual({ provider: "ollama" });
  });
});
