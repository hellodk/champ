import { render } from "preact";
import { useEffect, useState } from "preact/hooks";
import { filterSessions, type SearchableSession } from "@champ/session/search";

export interface SessionTab {
  id: string;
  label?: string;
  state?: string;
  preview?: string;
  lastActivityAt?: number;
}

function asSearchable(sessions: SessionTab[]): SearchableSession[] {
  return sessions.map((s) => ({
    id: s.id,
    label: s.label || "New chat",
    preview: s.preview,
    updatedAt: String(s.lastActivityAt ?? ""),
  }));
}

export interface SessionTabBarCallbacks {
  onSwitchSession: (sessionId: string) => void;
  onDeleteSession: (sessionId: string) => void;
  onNewSession: () => void;
  onRestoreDeleted: (label: string) => void;
}

type TrashEntry = { id: string; label: string; deletedAt: number };

const TRASH_TTL_MS = 10 * 60 * 1000;

export interface SessionTabBarProps extends SessionTabBarCallbacks {
  sessions: SessionTab[];
  activeSessionId: string | null;
  recentlyDeleted: TrashEntry[];
  onDismissTrash: () => void;
  onRestoreTrash: (label: string, deletedAt: number) => void;
  onSoftDelete: (sessionId: string, label: string) => void;
  menuOpenNonce?: number;
}

function formatTabLabel(label: string | undefined): string {
  const text = label || "New chat";
  return text.slice(0, 22) + (text.length > 22 ? "…" : "");
}

function sessionDot(state: string | undefined): JSX.Element | null {
  if (state === "running") {
    return <span class="session-dot session-dot-running" title="Running" />;
  }
  if (state === "errored") {
    return <span class="session-dot session-dot-error" title="Error" />;
  }
  if (state === "aborted") {
    return <span class="session-dot session-dot-aborted" title="Aborted" />;
  }
  return null;
}

export function SessionTabBar({
  sessions,
  activeSessionId,
  recentlyDeleted,
  onSwitchSession,
  onNewSession,
  onDismissTrash,
  onRestoreTrash,
  onSoftDelete,
  onRestoreDeleted,
  menuOpenNonce = 0,
}: SessionTabBarProps): JSX.Element {
  const [overflowOpen, setOverflowOpen] = useState(false);
  const [sessionFilter, setSessionFilter] = useState("");

  useEffect(() => {
    if (menuOpenNonce > 0) setOverflowOpen(true);
  }, [menuOpenNonce]);

  useEffect(() => {
    if (!overflowOpen) return;
    const close = () => setOverflowOpen(false);
    document.addEventListener("click", close);
    return () => document.removeEventListener("click", close);
  }, [overflowOpen]);

  const now = Date.now();
  const trashEntries = recentlyDeleted.filter(
    (e) => now - e.deletedAt < TRASH_TTL_MS,
  );

  const filtered = filterSessions(asSearchable(sessions), sessionFilter);

  return (
    <>
      <div class="tab-container">
        {sessions.map((s) => {
          const isActive = s.id === activeSessionId;
          return (
            <div
              key={s.id}
              class={`tab${isActive ? " active" : ""}`}
              onClick={() => {
                if (!isActive) onSwitchSession(s.id);
              }}
            >
              {sessionDot(s.state)}
              <span class="tab-label">{formatTabLabel(s.label)}</span>
              <button
                type="button"
                class="tab-close"
                title="Close"
                onClick={(ev) => {
                  ev.stopPropagation();
                  onSoftDelete(s.id, s.label || "New chat");
                }}
              >
                ×
              </button>
            </div>
          );
        })}
      </div>
      <button
        type="button"
        class="tab-add"
        title="New chat"
        onClick={() => onNewSession()}
      >
        <span class="codicon codicon-add" />
      </button>
      <button
        type="button"
        class="tab-overflow"
        title="All sessions"
        onClick={(ev) => {
          ev.stopPropagation();
          setOverflowOpen((open) => !open);
        }}
      >
        <span class="codicon codicon-list-unordered" />
      </button>
      <div
        class="tab-overflow-menu"
        hidden={overflowOpen ? undefined : true}
        onClick={(ev) => ev.stopPropagation()}
      >
        <input
          class="session-search-input"
          type="search"
          placeholder="Filter sessions…"
          value={sessionFilter}
          onInput={(ev) =>
            setSessionFilter((ev.target as HTMLInputElement).value)
          }
        />
        <div class="session-search-results">
          {filtered.length === 0 ? (
            <div class="overflow-item">No sessions match</div>
          ) : (
            filtered.map((s) => {
              const isActive = s.id === activeSessionId;
              return (
                <div
                  key={s.id}
                  class={`overflow-item${isActive ? " active" : ""}`}
                  onClick={() => {
                    setOverflowOpen(false);
                    if (!isActive) onSwitchSession(s.id);
                  }}
                >
                  <span>{s.label || "New chat"}</span>
                </div>
              );
            })
          )}
        </div>
      </div>
      <div
        class="trash-strip"
        hidden={trashEntries.length === 0 ? true : undefined}
      >
        <div class="trash-label-row">
          <div class="trash-label">Recently deleted</div>
          <button
            type="button"
            class="trash-dismiss"
            title="Dismiss"
            onClick={onDismissTrash}
          >
            ×
          </button>
        </div>
        {trashEntries.map((entry) => (
          <div key={`${entry.id}-${entry.deletedAt}`} class="trash-row">
            <span class="trash-name">
              {(entry.label || "New chat").slice(0, 28)}
            </span>
            <button
              type="button"
              class="trash-restore"
              onClick={() => {
                onRestoreDeleted(entry.label);
                onRestoreTrash(entry.label, entry.deletedAt);
              }}
            >
              Restore
            </button>
          </div>
        ))}
      </div>
    </>
  );
}

export type SessionTabBarHandle = {
  updateSessions: (
    sessions: SessionTab[],
    activeSessionId: string | null,
  ) => void;
  deleteActiveSession: () => void;
  getActiveSessionId: () => string | null;
  openSessionMenu: () => void;
};

const MAX_TRASH = 5;

export function mountSessionTabBar(
  container: HTMLElement,
  callbacks: SessionTabBarCallbacks,
): SessionTabBarHandle {
  const model = {
    sessions: [] as SessionTab[],
    activeSessionId: null as string | null,
    recentlyDeleted: [] as TrashEntry[],
    menuOpenNonce: 0,
  };

  const paint = () => {
    render(
      <SessionTabBar
        sessions={model.sessions}
        activeSessionId={model.activeSessionId}
        recentlyDeleted={model.recentlyDeleted}
        menuOpenNonce={model.menuOpenNonce}
        onDismissTrash={() => {
          model.recentlyDeleted = [];
          paint();
        }}
        onRestoreTrash={(_label, deletedAt) => {
          model.recentlyDeleted = model.recentlyDeleted.filter(
            (e) => e.deletedAt !== deletedAt,
          );
          paint();
        }}
        onSoftDelete={(id, label) => {
          model.recentlyDeleted = [
            { id, label, deletedAt: Date.now() },
            ...model.recentlyDeleted.filter((e) => e.id !== id),
          ].slice(0, MAX_TRASH);
          callbacks.onDeleteSession(id);
          paint();
        }}
        {...callbacks}
      />,
      container,
    );
  };

  paint();

  return {
    updateSessions(sessions, activeSessionId) {
      model.sessions = sessions;
      model.activeSessionId = activeSessionId;
      paint();
    },
    deleteActiveSession() {
      if (!model.activeSessionId) return;
      const active = model.sessions.find((s) => s.id === model.activeSessionId);
      const label = active?.label || "New chat";
      const id = model.activeSessionId;
      model.recentlyDeleted = [
        { id, label, deletedAt: Date.now() },
        ...model.recentlyDeleted.filter((e) => e.id !== id),
      ].slice(0, MAX_TRASH);
      callbacks.onDeleteSession(id);
      paint();
    },
    getActiveSessionId: () => model.activeSessionId,
    openSessionMenu() {
      model.menuOpenNonce += 1;
      paint();
    },
  };
}
