import { describe, expect, it } from "vitest";
import { render } from "ink-testing-library";
import { ModelsScreen } from "@/tui/screens/models";
import { AgentsScreen } from "@/tui/screens/agents";
import { paletteFor } from "@/tui/theme";

describe("Models and Agents information hierarchy (#340)", () => {
  const palette = paletteFor("dark", {});
  it("shows routing and readable model/provider names without opaque endpoint IDs", () => {
    const view = render(
      <ModelsScreen
        palette={palette}
        onboarding={{ open: false } as never}
        endpoints={[
          {
            id: "endpoint-internal-77",
            name: "Local Ollama",
            provider: "ollama",
            baseUrl: "http://localhost:11434",
            hasCredential: false,
            models: ["qwen3:8b"],
          },
        ]}
        selectedEndpointId="endpoint-internal-77"
        selectedModel="qwen3:8b"
        routing={{ mode: "local", reason: "selected local endpoint" } as never}
        cursor={0}
        modelPicker={{ open: false, filter: "", cursor: 0 }}
        filteredModels={[]}
        modelDetailsInspect={false}
        setup={{
          name: "",
          provider: "",
          baseUrl: "",
          credentialId: "",
          apiKey: "",
          model: "",
          open: false,
          saving: false,
        }}
        editingEndpointId={null}
        setupField="name"
        setupCursor={0}
        columns={80}
      />,
    );
    const frame = view.lastFrame() ?? "";
    expect(frame).toContain("Active model");
    expect(frame).toContain("Routing");
    expect(frame).toContain("Local Ollama");
    expect(frame).not.toContain("endpoint-internal-77");
    view.unmount();
  });
  it("hides internal task/session/run IDs in default summaries but retains them in explicit details", () => {
    const task = {
      id: "task-internal-41",
      sessionId: "session-internal-42",
      label: "Build release",
      status: "running",
      createdAt: "2026-12-13T00:00:00Z",
    } as never;
    const defaultView = render(
      <AgentsScreen
        palette={palette}
        panelRows={[{ kind: "turn", task }]}
        taskCursor={0}
        taskDetailOpen={false}
        sessionExecutions={{ "session-internal-42": "running" }}
        teamRuns={[]}
        columns={80}
      />,
    );
    expect(defaultView.lastFrame() ?? "").toContain("Build release");
    expect(defaultView.lastFrame() ?? "").not.toContain("task-internal-41");
    defaultView.unmount();
    const detailView = render(
      <AgentsScreen
        palette={palette}
        panelRows={[{ kind: "turn", task }]}
        taskCursor={0}
        taskDetailOpen={true}
        sessionExecutions={{}}
        teamRuns={[]}
        columns={80}
      />,
    );
    expect(detailView.lastFrame() ?? "").toContain("task-internal-41");
    detailView.unmount();
  });
});
