import { render } from "preact";

export interface ActivityLogEntry {
  toolName: string;
  success: boolean | null;
  time: string;
}

export interface ActivityLogPanelProps {
  entries: ActivityLogEntry[];
  hidden: boolean;
  onClear: () => void;
}

function statusIcon(success: boolean | null): string {
  if (success === false) return "✗";
  if (success === true) return "✓";
  return "⋯";
}

export function ActivityLogPanel({
  entries,
  hidden,
  onClear,
}: ActivityLogPanelProps): JSX.Element {
  return (
    <div class="activity-panel" hidden={hidden ? true : undefined}>
      {entries.length === 0 ? (
        <div class="activity-empty">No tool calls this session.</div>
      ) : (
        <>
          <div class="activity-header">
            <span>
              {entries.length} tool call{entries.length !== 1 ? "s" : ""} this
              session
            </span>
            <button
              type="button"
              class="activity-clear"
              title="Clear"
              onClick={onClear}
            >
              Clear
            </button>
          </div>
          {[...entries].reverse().map((entry, i) => (
            <div
              key={`${entry.time}-${entry.toolName}-${i}`}
              class={`activity-row ${entry.success === false ? "activity-row-err" : ""}`}
            >
              <span class="activity-icon">{statusIcon(entry.success)}</span>
              <span class="activity-tool">{entry.toolName}</span>
              <span class="activity-time">{entry.time}</span>
            </div>
          ))}
        </>
      )}
    </div>
  );
}

export interface ActivityLogPanelHandle {
  pushEntry: (toolName: string) => void;
  markResult: (toolName: string, success: boolean) => void;
  clear: () => void;
  toggle: () => void;
}

export function mountActivityLogPanel(
  container: HTMLElement,
): ActivityLogPanelHandle {
  const model = {
    entries: [] as ActivityLogEntry[],
    hidden: true,
  };

  const paint = () => {
    render(
      <ActivityLogPanel
        entries={model.entries}
        hidden={model.hidden}
        onClear={() => {
          model.entries = [];
          paint();
        }}
      />,
      container,
    );
  };

  paint();

  return {
    pushEntry(toolName: string) {
      model.entries.push({
        toolName,
        success: null,
        time: new Date().toLocaleTimeString(),
      });
      paint();
    },
    markResult(toolName: string, success: boolean) {
      for (let i = model.entries.length - 1; i >= 0; i--) {
        const e = model.entries[i];
        if (e.toolName === toolName && e.success === null) {
          e.success = success;
          break;
        }
      }
      paint();
    },
    clear() {
      model.entries = [];
      paint();
    },
    toggle() {
      model.hidden = !model.hidden;
      paint();
    },
  };
}
