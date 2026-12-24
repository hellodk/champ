import { render } from "preact";
import { useEffect, useState } from "preact/hooks";

/** Subset of host snapshot shape (avoids bundling execution-backend). */
export interface OperationalStatusSnapshot {
  provider: { state: string; name?: string; detail?: string };
  model: { id: string; provider: string; isFailover?: boolean };
  routing: { mode: string; reason?: string };
  context: {
    usedTokens?: number;
    limitTokens?: number;
    remainingTokens?: number;
    compactionState?: string;
    compactions?: number;
  };
  index: { state: string; detail?: string; filesIndexed?: number };
  execution: { isolated: boolean; label: string };
  permissions: { profile: string; yoloMode?: boolean };
  budget: {
    consumedTokens: number;
    remainingTokens?: number | null;
    consumedUsd: number;
    remainingUsd?: number | null;
    limitLabel?: string;
  };
  task: {
    state: string;
    startedAt?: number;
    elapsedMs?: number;
    iteration?: number;
    maxIterations?: number;
    currentTool?: string;
  };
}

type Tone = "ok" | "warn" | "err" | "info" | "muted";

function formatElapsed(ms: number | undefined): string {
  if (!ms || ms < 0) return "0.0s";
  return `${(ms / 1000).toFixed(1)}s`;
}

function Badge({
  label,
  value,
  tone,
  title,
}: {
  label: string;
  value: string;
  tone: Tone;
  title?: string;
}): JSX.Element {
  return (
    <span
      class={`op-badge op-tone-${tone}`}
      title={title || `${label}: ${value}`}
    >
      <span class="op-badge-key">{label}</span>
      <span class="op-badge-val">{value}</span>
    </span>
  );
}

function computeCopy(st: OperationalStatusSnapshot, now: number) {
  const provTone: Tone =
    st.provider.state === "connected"
      ? "ok"
      : st.provider.state === "loading"
        ? "muted"
        : "err";
  const provText =
    st.provider.state === "connected"
      ? `Connected (${st.provider.name || "ready"})`
      : st.provider.state === "auth_error"
        ? `Auth error${st.provider.detail ? `: ${st.provider.detail.slice(0, 40)}` : ""}`
        : st.provider.state === "loading"
          ? "Loading…"
          : `Unavailable${st.provider.detail ? `: ${st.provider.detail.slice(0, 40)}` : ""}`;

  const execTone: Tone = st.execution.isolated ? "ok" : "warn";
  const execShort = st.execution.isolated ? "OS-isolated" : "Non-isolated";

  const idxTone: Tone =
    st.index.state === "ready"
      ? "ok"
      : st.index.state === "indexing"
        ? "info"
        : st.index.state === "persistence_failed"
          ? "err"
          : "muted";
  const idxText =
    st.index.state === "ready"
      ? `Ready${st.index.filesIndexed != null ? ` (${st.index.filesIndexed} files)` : ""}`
      : st.index.state === "indexing"
        ? "Indexing…"
        : st.index.state === "persistence_failed"
          ? "Persistence failed"
          : "Unavailable";

  const permText =
    st.permissions.profile + (st.permissions.yoloMode ? " (YOLO)" : "");
  const permTone: Tone =
    st.permissions.profile === "autonomous"
      ? "warn"
      : st.permissions.profile === "read-only"
        ? "info"
        : "muted";

  const ctxUsed = st.context.usedTokens || 0;
  const ctxLim = st.context.limitTokens || 0;
  const ctxRem = st.context.remainingTokens || 0;
  const ctxSummary =
    ctxLim > 0
      ? `${ctxUsed.toLocaleString()}/${ctxLim.toLocaleString()} (${ctxRem.toLocaleString()} left)`
      : `${ctxUsed.toLocaleString()} used`;
  const compactText =
    st.context.compactionState === "compacting"
      ? " · compacting…"
      : (st.context.compactions ?? 0) > 0
        ? ` · compacted ×${st.context.compactions}`
        : "";

  const liveElapsedMs =
    (st.task.state === "running" || st.task.state === "cancelling") &&
    st.task.startedAt
      ? now - st.task.startedAt
      : st.task.elapsedMs || 0;
  const taskTone: Tone =
    st.task.state === "running"
      ? "info"
      : st.task.state === "cancelling"
        ? "warn"
        : st.task.state === "cancelled"
          ? "err"
          : "muted";
  const taskShort =
    st.task.state === "idle"
      ? "Idle"
      : st.task.state === "cancelling"
        ? `Cancelling… (${formatElapsed(liveElapsedMs)})`
        : st.task.state === "cancelled"
          ? `Cancelled (${formatElapsed(liveElapsedMs)})`
          : `Step ${st.task.iteration}/${st.task.maxIterations}${
              st.task.currentTool ? ` · ${st.task.currentTool}` : ""
            } · ${formatElapsed(liveElapsedMs)}`;

  const budgetTok =
    st.budget.remainingTokens != null
      ? `${st.budget.consumedTokens.toLocaleString()} / ${st.budget.remainingTokens.toLocaleString()} left`
      : `${st.budget.consumedTokens.toLocaleString()} tok`;
  const budgetUsd =
    st.budget.remainingUsd != null
      ? `$${st.budget.consumedUsd.toFixed(4)} / $${st.budget.remainingUsd.toFixed(4)} left`
      : `$${st.budget.consumedUsd.toFixed(4)}`;

  return {
    provTone,
    provText,
    execTone,
    execShort,
    idxTone,
    idxText,
    permText,
    permTone,
    ctxSummary,
    compactText,
    taskTone,
    taskShort,
    budgetTok,
    budgetUsd,
    taskRunning: st.task.state === "running" || st.task.state === "cancelling",
  };
}

function OperationalStatusPanel({
  status,
  detailsOpen,
  onToggleDetails,
  tick,
}: {
  status: OperationalStatusSnapshot | null;
  detailsOpen: boolean;
  onToggleDetails: () => void;
  tick: number;
}): JSX.Element {
  void tick;
  const now = Date.now();

  if (!status) {
    return (
      <div class="op-status-panel" id="operational-status-panel">
        <div class="op-status-summary">
          <Badge label="Status" value="Initializing…" tone="muted" />
        </div>
        <div class="op-status-grid" hidden />
      </div>
    );
  }

  const c = computeCopy(status, now);
  const rows: [string, string, Tone][] = [
    ["Provider", c.provText, c.provTone],
    [
      "Model",
      `${status.model.provider}: ${status.model.id}${
        status.model.isFailover ? " (failover)" : ""
      }`,
      "muted",
    ],
    [
      "Routing",
      `${status.routing.mode}${
        status.routing.reason ? ` — ${status.routing.reason}` : ""
      }`,
      "muted",
    ],
    [
      "Context",
      `${c.ctxSummary}${c.compactText}`,
      status.context.compactionState === "compacting" ? "info" : "muted",
    ],
    [
      "Index",
      `${c.idxText}${
        status.index.detail && status.index.state !== "ready"
          ? ` — ${status.index.detail}`
          : ""
      }`,
      c.idxTone,
    ],
    ["Execution", status.execution.label, c.execTone],
    ["Permissions", c.permText, c.permTone],
    [
      "Budget",
      `${c.budgetTok} (${c.budgetUsd})${
        status.budget.limitLabel ? ` · caps: ${status.budget.limitLabel}` : ""
      }`,
      "muted",
    ],
    ["Task", c.taskShort, c.taskTone],
  ];

  return (
    <div class="op-status-panel" id="operational-status-panel">
      <div class="op-status-summary">
        <div class="op-status-badges">
          <Badge
            label="Provider"
            value={
              status.provider.state === "connected"
                ? status.provider.name || "Connected"
                : status.provider.state
            }
            tone={c.provTone}
            title={c.provText}
          />
          <Badge
            label="Model"
            value={`${status.model.id}${status.model.isFailover ? " (failover)" : ""}`}
            tone="muted"
            title={`${status.model.provider}/${status.model.id}`}
          />
          <Badge
            label="Exec"
            value={c.execShort}
            tone={c.execTone}
            title={status.execution.label}
          />
          <Badge label="Perm" value={c.permText} tone={c.permTone} />
          <Badge
            label="Index"
            value={status.index.state}
            tone={c.idxTone}
            title={status.index.detail || c.idxText}
          />
          <Badge label="Task" value={c.taskShort} tone={c.taskTone} />
        </div>
        <button
          type="button"
          class="op-status-toggle"
          title="Show/hide full operational status table"
          aria-expanded={detailsOpen}
          onClick={onToggleDetails}
        >
          {detailsOpen ? "Details ▴" : "Details ▾"}
        </button>
      </div>
      <div class="op-status-grid" hidden={detailsOpen ? undefined : true}>
        {rows.map(([k, v, tone]) => (
          <div class="op-grid-row" key={k}>
            <span class="op-grid-key">{k}</span>
            <span class={`op-grid-val op-text-${tone}`}>{v}</span>
          </div>
        ))}
      </div>
    </div>
  );
}

function PanelWithTimer(props: {
  status: OperationalStatusSnapshot | null;
  detailsOpen: boolean;
  onToggleDetails: () => void;
}): JSX.Element {
  const [tick, setTick] = useStateTick(props.status);

  return <OperationalStatusPanel {...props} tick={tick} />;
}

function useStateTick(status: OperationalStatusSnapshot | null): number {
  const [tick, setTick] = useState(0);
  useEffect(() => {
    if (
      !status ||
      (status.task.state !== "running" && status.task.state !== "cancelling")
    ) {
      return;
    }
    const id = setInterval(() => setTick((t) => t + 1), 500);
    return () => clearInterval(id);
  }, [status?.task.state, status?.task.startedAt]);
  return tick;
}

export interface OperationalStatusPanelHandle {
  update: (status: OperationalStatusSnapshot | null) => void;
  setDetailsOpen: (open: boolean) => void;
}

export interface OperationalStatusPanelCallbacks {
  getDetailsOpen: () => boolean;
  setDetailsOpen: (open: boolean) => void;
}

export function mountOperationalStatusPanel(
  container: HTMLElement,
  callbacks: OperationalStatusPanelCallbacks,
): OperationalStatusPanelHandle {
  const model = { status: null as OperationalStatusSnapshot | null };

  const paint = () => {
    render(
      <PanelWithTimer
        status={model.status}
        detailsOpen={callbacks.getDetailsOpen()}
        onToggleDetails={() => {
          callbacks.setDetailsOpen(!callbacks.getDetailsOpen());
          paint();
        }}
      />,
      container,
    );
  };

  paint();

  return {
    update(status) {
      model.status = status;
      paint();
    },
    setDetailsOpen(open) {
      callbacks.setDetailsOpen(open);
      paint();
    },
  };
}
