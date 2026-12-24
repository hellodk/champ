import { render } from "preact";

export interface WorkflowRunProgress {
  current: number;
  total: number;
}

export interface WorkflowRun {
  id: string;
  name: string;
  status: string;
  mode?: string;
  progress?: WorkflowRunProgress;
  endTime?: number;
  filesChanged?: number;
}

const STATUS_ICON_MAP: Record<string, string> = {
  running: "⟳",
  "awaiting-approval": "⏸",
  completed: "✓",
  failed: "✗",
  stopped: "■",
};

const STATUS_COLOR_MAP: Record<string, string> = {
  running: "var(--vscode-testing-iconPassed,#73c991)",
  "awaiting-approval": "var(--vscode-charts-orange,#f5a623)",
  completed: "var(--vscode-testing-iconPassed,#73c991)",
  failed: "var(--vscode-testing-iconFailed,#f14c4c)",
  stopped: "var(--vscode-descriptionForeground)",
};

function getVsCode(): { postMessage: (msg: unknown) => void } {
  const win = window as unknown as {
    vscode?: { postMessage: (msg: unknown) => void };
    acquireVsCodeApi?: () => { postMessage: (msg: unknown) => void };
  };
  if (typeof win.vscode !== "undefined") return win.vscode;
  if (typeof win.acquireVsCodeApi === "function") return win.acquireVsCodeApi();
  return { postMessage: () => {} };
}

function formatRunMeta(run: WorkflowRun): string {
  if (run.status === "running" && run.progress) {
    return `step ${run.progress.current}/${run.progress.total} · ${run.mode ?? ""}`;
  }
  const ago = run.endTime
    ? Date.now() - run.endTime < 60000
      ? "just now"
      : `${Math.round((Date.now() - run.endTime) / 60000)}m ago`
    : "just now";
  const fileStr =
    (run.filesChanged ?? 0) > 0
      ? `${run.filesChanged} file${run.filesChanged !== 1 ? "s" : ""} · `
      : "";
  return fileStr + ago;
}

export interface WorkflowStripPanelProps {
  runs: WorkflowRun[];
}

function WorkflowStripPanel({ runs }: WorkflowStripPanelProps): JSX.Element {
  const vs = getVsCode();
  const visible = runs.length > 0;
  const top = runs.slice(0, 5);

  return (
    <div class="workflow-strip" hidden={visible ? undefined : true}>
      <div class="workflow-strip-header">
        <span>WORKFLOWS</span>
        <button
          type="button"
          class="workflow-new-btn"
          title="New workflow"
          onClick={() => vs.postMessage({ type: "runMultiAgent" })}
        >
          ⚡ New
        </button>
        <button
          type="button"
          class="workflow-new-btn"
          title="Run agent team"
          onClick={() => vs.postMessage({ type: "runTeam" })}
        >
          👥 Teams
        </button>
      </div>
      <div class="workflow-strip-body">
        {top.map((run) => {
          const pct =
            run.status === "running" && run.progress
              ? Math.round(
                  (run.progress.current / Math.max(run.progress.total, 1)) *
                    100,
                )
              : 0;
          const icon = STATUS_ICON_MAP[run.status] ?? "○";
          const color = STATUS_COLOR_MAP[run.status] ?? "inherit";
          const name =
            run.name.length > 35 ? `${run.name.slice(0, 35)}…` : run.name;
          return (
            <div class="workflow-strip-row" key={run.id}>
              <span class="workflow-strip-icon" style={{ color }}>
                {icon}
              </span>
              <div class="workflow-strip-info">
                <div class="workflow-strip-name">{name}</div>
                {run.status === "running" && run.progress ? (
                  <div class="workflow-strip-progress">
                    <div
                      class="workflow-strip-progress-fill"
                      style={{ width: `${pct}%` }}
                    />
                  </div>
                ) : null}
                <div class="workflow-strip-meta">{formatRunMeta(run)}</div>
              </div>
              <div class="workflow-strip-actions">
                <button
                  type="button"
                  class="workflow-strip-btn"
                  title="Open run"
                  onClick={(e) => {
                    e.stopPropagation();
                    vs.postMessage({
                      type: "openWorkflowRun",
                      runId: run.id,
                    });
                  }}
                >
                  ↗
                </button>
                <button
                  type="button"
                  class="workflow-strip-btn"
                  title="Re-run"
                  onClick={(e) => {
                    e.stopPropagation();
                    vs.postMessage({
                      type: "rerunWorkflow",
                      runId: run.id,
                    });
                  }}
                >
                  ↺
                </button>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

export interface WorkflowStripPanelHandle {
  updateRuns: (runs: WorkflowRun[]) => void;
}

export function mountWorkflowStripPanel(
  container: HTMLElement,
): WorkflowStripPanelHandle {
  const model = { runs: [] as WorkflowRun[] };
  const paint = () => {
    render(<WorkflowStripPanel runs={model.runs} />, container);
  };
  paint();
  return {
    updateRuns(runs: WorkflowRun[]) {
      model.runs = runs ?? [];
      paint();
    },
  };
}
