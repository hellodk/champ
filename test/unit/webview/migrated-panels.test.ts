import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");
const COMPONENTS_JS = path.join(ROOT, "webview-ui/dist/components.js");

interface ChampPanelsApi {
  mountSettingsPanel: (c: HTMLElement, p?: Record<string, unknown>) => void;
  mountMcpPanel: (c: HTMLElement, p?: Record<string, unknown>) => void;
  mountAddModelDialogue: (c: HTMLElement, p?: Record<string, unknown>) => void;
  mountApprovalDialog: (c: HTMLElement, p: Record<string, unknown>) => void;
}

let cachedPanels: ChampPanelsApi | null = null;

function loadChampPanels(): ChampPanelsApi {
  if (cachedPanels) return cachedPanels;
  const source = readFileSync(COMPONENTS_JS, "utf8");
  cachedPanels = new Function(
    `${source}\nreturn window.ChampPanels;`,
  )() as ChampPanelsApi;
  return cachedPanels;
}

const flush = () => new Promise((r) => setTimeout(r, 20));

describe("migrated Preact panels (Settings, MCP, AddModel, Approval)", () => {
  let posted: unknown[];
  let container: HTMLElement;

  beforeEach(() => {
    posted = [];
    (globalThis as unknown as { vscode: unknown }).vscode = {
      postMessage: (msg: unknown) => posted.push(msg),
      getState: () => ({}),
      setState: () => {},
    };
    container = document.createElement("div");
    document.body.appendChild(container);
  });

  afterEach(() => {
    container.remove();
    delete (globalThis as unknown as { vscode?: unknown }).vscode;
  });

  it("SettingsPanel saves provider/model and toggles YOLO mode", () => {
    const { mountSettingsPanel } = loadChampPanels();
    const onSaved = vi.fn();
    const onYoloChange = vi.fn();
    mountSettingsPanel(container, {
      providerStatus: { providerName: "openai", modelName: "gpt-4o" },
      yoloMode: false,
      autocompleteEnabled: true,
      onSaved,
      onYoloChange,
    });

    const saveBtn = container.querySelector(
      ".settings-save-btn",
    ) as HTMLButtonElement;
    expect(saveBtn).not.toBeNull();
    saveBtn.click();
    expect(posted).toContainEqual({
      type: "saveSettings",
      provider: "openai",
      model: "gpt-4o",
    });
    expect(onSaved).toHaveBeenCalledTimes(1);

    const toggles = container.querySelectorAll(".settings-toggle");
    (toggles[0] as HTMLButtonElement).click();
    expect(posted).toContainEqual({ type: "setYoloMode", enabled: true });
    expect(onYoloChange).toHaveBeenCalledWith(true);
  });

  it("McpPanel renders empty state and adds a stdio server", async () => {
    const { mountMcpPanel } = loadChampPanels();
    mountMcpPanel(container, { servers: [] });
    expect(container.textContent).toContain("No MCP servers configured.");

    const addBtn = container.querySelector(".mcp-add-btn") as HTMLButtonElement;
    addBtn.click();
    await flush();

    const nameInput = container.querySelector(
      "#mcp-form-name",
    ) as HTMLInputElement;
    const cmdInput = container.querySelector(
      ".mcp-form-cmd",
    ) as HTMLInputElement;
    nameInput.value = "github";
    nameInput.dispatchEvent(new Event("input", { bubbles: true }));
    cmdInput.value = "npx @modelcontextprotocol/server-github";
    cmdInput.dispatchEvent(new Event("input", { bubbles: true }));
    await flush();

    const saveBtn = container.querySelector(
      ".mcp-form-save",
    ) as HTMLButtonElement;
    saveBtn.click();
    await flush();

    expect(posted).toContainEqual({
      type: "mcpConfigSave",
      server: {
        name: "github",
        transport: "stdio",
        command: "npx @modelcontextprotocol/server-github",
      },
      action: "add",
    });
  });

  it("AddModelDialogue discovers models and saves selected model", async () => {
    const { mountAddModelDialogue } = loadChampPanels();
    const onSaved = vi.fn();
    const onClose = vi.fn();
    mountAddModelDialogue(container, { onSaved, onClose });
    await flush();

    const connectBtn = container.querySelector(
      ".amd-btn-primary",
    ) as HTMLButtonElement;
    connectBtn.click();
    await flush();
    expect(posted).toContainEqual({
      type: "discoverModels",
      provider: "ollama",
      baseUrl: "http://localhost:11434",
    });

    window.dispatchEvent(
      new MessageEvent("message", {
        data: {
          type: "discoveredModels",
          models: [{ name: "llama3.2:latest", size: "2.0 GB" }],
        },
      }),
    );
    await flush();

    const modelRow = container.querySelector(
      ".amd-model-row",
    ) as HTMLButtonElement;
    expect(modelRow).not.toBeNull();
    modelRow.click();
    await flush();

    const addBtn = container.querySelector(
      ".amd-btn-primary",
    ) as HTMLButtonElement;
    addBtn.click();
    await flush();

    expect(posted).toContainEqual({
      type: "saveSettings",
      provider: "ollama",
      model: "llama3.2:latest",
      baseUrl: "http://localhost:11434",
    });
    expect(onSaved).toHaveBeenCalledWith({
      provider: "ollama",
      model: "llama3.2:latest",
      baseUrl: "http://localhost:11434",
    });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("ApprovalDialog renders preview and posts approvalResponse + cancelRequest", () => {
    const { mountApprovalDialog } = loadChampPanels();
    const onDenyStop = vi.fn();
    mountApprovalDialog(container, {
      id: "req-1",
      description: "Run shell command",
      preview: {
        type: "command",
        content: "rm -rf /tmp/foo",
        warning: "Destructive command",
      },
      onDenyStop,
    });

    expect(container.textContent).toContain("Run shell command");
    expect(container.textContent).toContain("Destructive command");
    expect(container.querySelector(".approval-preview-cmd")?.textContent).toBe(
      "rm -rf /tmp/foo",
    );

    const denyStopBtn = container.querySelector(
      ".approval-deny-stop",
    ) as HTMLButtonElement;
    denyStopBtn.click();

    expect(posted).toContainEqual({
      type: "approvalResponse",
      id: "req-1",
      approved: false,
    });
    expect(posted).toContainEqual({ type: "cancelRequest" });
    expect(onDenyStop).toHaveBeenCalledTimes(1);
  });
});
