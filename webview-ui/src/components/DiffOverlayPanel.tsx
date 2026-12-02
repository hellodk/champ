// webview-ui/src/components/DiffOverlayPanel.tsx
import { signal, computed } from "@preact/signals";
import { splitHunks, type WebviewHunk } from "../utils/diff";
import type { EditSummaryMessage, EditSummary } from "../types";

export interface DiffConflictState {
  reason: string;
  detectedAt: string;
}

export const editsSignal = signal<EditSummary[]>([]);
const isVisibleSignal = computed(() => editsSignal.value.length > 0);

/** Index of the file currently shown in the main content area. */
const selectedFileIndexSignal = signal<number>(0);

/** Host-confirmed batch id; hunk state must never outlive its batch. */
export const currentBatchId = signal<string>("");
export const hunkResolutions = signal<
  Map<string, "pending" | "accepted" | "rejected">
>(new Map());
export const hunkErrors = signal<Map<string, string>>(new Map());
export const conflictsSignal = signal<Map<string, DiffConflictState>>(
  new Map(),
);

const STORAGE_KEY = "champ-diff-review-state";

interface PersistedWebviewDiffState {
  batchId: string;
  edits: EditSummary[];
  resolutions: Array<[string, "accepted" | "rejected"]>;
  conflicts: Array<[string, DiffConflictState]>;
}

function saveReviewState(): void {
  try {
    if (typeof window.sessionStorage === "undefined") return;
    if (editsSignal.value.length === 0) {
      window.sessionStorage.removeItem(STORAGE_KEY);
      return;
    }
    const settledResolutions: Array<[string, "accepted" | "rejected"]> = [];
    for (const [k, v] of hunkResolutions.value.entries()) {
      if (v === "accepted" || v === "rejected") {
        settledResolutions.push([k, v]);
      }
    }
    const payload: PersistedWebviewDiffState = {
      batchId: currentBatchId.value,
      edits: editsSignal.value,
      resolutions: settledResolutions,
      conflicts: [...conflictsSignal.value.entries()],
    };
    window.sessionStorage.setItem(STORAGE_KEY, JSON.stringify(payload));
  } catch {
    // Ignore storage quota / sandbox failures
  }
}

function restoreReviewState(): void {
  try {
    if (typeof window.sessionStorage === "undefined") return;
    const raw = window.sessionStorage.getItem(STORAGE_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw) as Partial<PersistedWebviewDiffState>;
    if (!Array.isArray(parsed.edits) || parsed.edits.length === 0) return;
    currentBatchId.value = parsed.batchId ?? "";
    editsSignal.value = parsed.edits;
    if (Array.isArray(parsed.resolutions)) {
      hunkResolutions.value = new Map(parsed.resolutions);
    }
    if (Array.isArray(parsed.conflicts)) {
      conflictsSignal.value = new Map(parsed.conflicts);
    }
  } catch {
    // Ignore corrupt persisted state
  }
}

restoreReviewState();

export function hunkStateKey(
  batchId: string,
  filePath: string,
  hunkIndex: number,
): string {
  return `${batchId}\u0000${filePath}\u0000${hunkIndex}`;
}

let legacyBatchCounter = 0;

window.addEventListener("champ:editSummary", (e: Event) => {
  const msg = (e as CustomEvent<EditSummaryMessage & { batchId?: string }>)
    .detail;
  if (Array.isArray(msg.edits)) {
    // A new batch invalidates every previous accept/reject decision, even
    // when it targets the same file.
    currentBatchId.value = msg.batchId ?? `legacy-${++legacyBatchCounter}`;
    hunkResolutions.value = new Map();
    conflictsSignal.value = new Map();
    hunkErrors.value = new Map();
    editsSignal.value = msg.edits;
    selectedFileIndexSignal.value = 0; // reset to first file on new batch
    saveReviewState();
  }
});

window.addEventListener("champ:diffConflict", (e: Event) => {
  const msg = (
    e as CustomEvent<{
      filePath?: string;
      reason?: string;
      detectedAt?: string;
    }>
  ).detail;
  if (!msg?.filePath) return;
  const next = new Map(conflictsSignal.value);
  next.set(msg.filePath, {
    reason:
      msg.reason ??
      "Underlying file changed after the agent produced this diff.",
    detectedAt: msg.detectedAt ?? new Date().toISOString(),
  });
  conflictsSignal.value = next;
  saveReviewState();
});

window.addEventListener("champ:hunkResolutionResult", (e: Event) => {
  const msg = (
    e as CustomEvent<{
      filePath: string;
      line: number;
      hunkIndex?: number;
      batchId?: string;
      status: "accepted" | "rejected" | "failed";
      reason?: string;
    }>
  ).detail;
  if (!msg || typeof msg.filePath !== "string") return;
  const batchId = msg.batchId ?? currentBatchId.value;
  if (batchId !== currentBatchId.value) return;

  let resolvedIndex = msg.hunkIndex;
  if (resolvedIndex === undefined) {
    const edit = editsSignal.value.find((item) => item.path === msg.filePath);
    if (edit) {
      const matched = splitHunks(edit.oldContent, edit.newContent).find(
        (h) => h.newDocStartLine === msg.line,
      );
      resolvedIndex = matched?.index;
    }
  }
  if (resolvedIndex === undefined) return;

  const key = hunkStateKey(batchId, msg.filePath, resolvedIndex);
  const nextRes = new Map(hunkResolutions.value);
  const nextErr = new Map(hunkErrors.value);
  if (msg.status === "accepted" || msg.status === "rejected") {
    nextRes.set(key, msg.status);
    nextErr.delete(key);
  } else {
    nextRes.delete(key);
    nextErr.set(key, msg.reason ?? "Host failed to apply hunk");
  }
  hunkResolutions.value = nextRes;
  hunkErrors.value = nextErr;
  saveReviewState();
});

function getVsCode(): { postMessage: (msg: unknown) => void } {
  if (
    typeof (window as unknown as { vscode?: unknown }).vscode !== "undefined"
  ) {
    return (
      window as unknown as { vscode: { postMessage: (msg: unknown) => void } }
    ).vscode;
  }
  return (
    window as unknown as {
      acquireVsCodeApi: () => { postMessage: (msg: unknown) => void };
    }
  ).acquireVsCodeApi();
}

/** Extract the filename (basename) from an absolute or relative path. */
function basename(p: string): string {
  return p.split(/[\\/]/).pop() ?? p;
}

/** Extract the directory portion for display in the navigator tooltip. */
function dirname(p: string): string {
  const parts = p.split(/[\\/]/);
  parts.pop();
  return parts.join("/") || ".";
}

function removeEditAndClearConflict(filePath: string): void {
  editsSignal.value = editsSignal.value.filter((e) => e.path !== filePath);
  if (conflictsSignal.value.has(filePath)) {
    const next = new Map(conflictsSignal.value);
    next.delete(filePath);
    conflictsSignal.value = next;
  }
  if (selectedFileIndexSignal.value >= editsSignal.value.length) {
    selectedFileIndexSignal.value = Math.max(0, editsSignal.value.length - 1);
  }
  saveReviewState();
}

function resolveFileStatus(
  edit: EditSummary,
  hunkCount: number,
): "pending" | "accepted" | "rejected" | "conflicting" {
  if (conflictsSignal.value.has(edit.path)) return "conflicting";
  if (hunkCount === 0) return "pending";
  let accepted = 0;
  let rejected = 0;
  for (let i = 0; i < hunkCount; i++) {
    const res = hunkResolutions.value.get(
      hunkStateKey(currentBatchId.value, edit.path, i),
    );
    if (res === "accepted") accepted++;
    else if (res === "rejected") rejected++;
  }
  if (accepted === hunkCount) return "accepted";
  if (rejected === hunkCount) return "rejected";
  return "pending";
}

function HunkRow({
  edit,
  hunk,
  isConflicting,
}: {
  edit: EditSummary;
  hunk: WebviewHunk;
  isConflicting: boolean;
}): JSX.Element {
  const key = hunkStateKey(currentBatchId.value, edit.path, hunk.index);
  const resolution = hunkResolutions.value.get(key);
  const errorMessage = hunkErrors.value.get(key);

  function sendResolution(type: "acceptHunkAtLine" | "rejectHunkAtLine"): void {
    const nextRes = new Map(hunkResolutions.value);
    nextRes.set(key, "pending");
    hunkResolutions.value = nextRes;

    const nextErr = new Map(hunkErrors.value);
    nextErr.delete(key);
    hunkErrors.value = nextErr;

    getVsCode().postMessage({
      type,
      filePath: edit.path,
      line: hunk.newDocStartLine,
      hunkIndex: hunk.index,
      batchId: currentBatchId.value,
    });
  }

  function handleAccept(): void {
    sendResolution("acceptHunkAtLine");
  }

  function handleReject(): void {
    sendResolution("rejectHunkAtLine");
  }

  return (
    <div
      class={`hunk-row${resolution ? ` hunk-${resolution}` : ""}${isConflicting ? " hunk-conflicting" : ""}`}
      style="margin: 4px 0; padding: 4px 8px; background: var(--vscode-editor-background); border-left: 3px solid var(--vscode-focusBorder);"
    >
      <div style="display:flex; gap:6px; margin-bottom:4px; align-items:center;">
        <span style="font-size:11px; color:var(--vscode-descriptionForeground);">
          Hunk {hunk.index + 1}
        </span>
        {isConflicting && (
          <span style="font-size:11px; color:var(--vscode-editorWarning-foreground); font-weight:600;">
            Conflicting
          </span>
        )}
        {!resolution && (
          <>
            <button
              onClick={handleAccept}
              disabled={isConflicting}
              title={
                isConflicting
                  ? "Resolve file conflict before applying individual hunks"
                  : "Accept hunk"
              }
              style="font-size:11px; padding:1px 6px; cursor:pointer;"
            >
              Accept
            </button>
            <button
              onClick={handleReject}
              disabled={isConflicting}
              title={
                isConflicting
                  ? "Resolve file conflict before reverting individual hunks"
                  : "Reject hunk"
              }
              style="font-size:11px; padding:1px 6px; cursor:pointer;"
            >
              Reject
            </button>
          </>
        )}
        {resolution === "pending" && (
          <span style="font-size:11px; color:var(--vscode-descriptionForeground);">
            Applying…
          </span>
        )}
        {resolution === "accepted" && (
          <span style="font-size:11px; color:var(--vscode-terminal-ansiGreen);">
            Accepted
          </span>
        )}
        {resolution === "rejected" && (
          <span style="font-size:11px; color:var(--vscode-editorError-foreground);">
            Rejected
          </span>
        )}
      </div>
      {errorMessage && (
        <div style="font-size:11px; color:var(--vscode-editorError-foreground); margin-bottom:4px;">
          {errorMessage}
        </div>
      )}
      <pre style="margin:0; font-size:11px; overflow-x:auto;">
        {hunk.removedLines.map((l, i) => (
          <div
            key={`del-${i}`}
            style="color:var(--vscode-gitDecoration-deletedResourceForeground);"
          >
            - {l}
          </div>
        ))}
        {hunk.addedLines.map((l, i) => (
          <div
            key={`add-${i}`}
            style="color:var(--vscode-gitDecoration-addedResourceForeground);"
          >
            + {l}
          </div>
        ))}
      </pre>
    </div>
  );
}

function FileSection({ edit }: { edit: EditSummary }): JSX.Element {
  const hunks = splitHunks(edit.oldContent, edit.newContent);
  const conflict = conflictsSignal.value.get(edit.path);
  const fileStatus = resolveFileStatus(edit, hunks.length);

  function handleRevertFile(): void {
    getVsCode().postMessage({
      type: "revertEdit",
      path: edit.path,
      restoreContent: edit.oldContent,
    });
    removeEditAndClearConflict(edit.path);
  }

  function handleOpenDiff(): void {
    getVsCode().postMessage({
      type: "openDiffEditorRequest",
      filePath: edit.path,
    });
  }

  function handleKeepMyFile(): void {
    getVsCode().postMessage({
      type: "dismissConflictingDiff",
      filePath: edit.path,
    });
    removeEditAndClearConflict(edit.path);
  }

  function handleForceApply(): void {
    getVsCode().postMessage({
      type: "forceApplyDiff",
      filePath: edit.path,
    });
    removeEditAndClearConflict(edit.path);
  }

  return (
    <div style="margin-bottom:12px;">
      <div
        style="display:flex; justify-content:space-between; align-items:center;
               padding:4px 8px; background:var(--vscode-sideBarSectionHeader-background); gap:8px;"
      >
        <div style="display:flex; align-items:center; gap:8px; min-width:0;">
          <span style="font-size:12px; font-weight:600; font-family:monospace;">
            {edit.path}
          </span>
          <span
            class={`diff-status-badge diff-status-${fileStatus}`}
            style="font-size:10px; padding:1px 6px; border-radius:999px; border:1px solid var(--vscode-panel-border); text-transform:uppercase;"
          >
            {fileStatus}
          </span>
        </div>
        <button
          onClick={handleRevertFile}
          style="font-size:11px; padding:1px 6px; cursor:pointer;"
        >
          Revert File
        </button>
      </div>
      {conflict && (
        <div
          class="diff-conflict-banner"
          style="margin:6px 0; padding:8px; border-left:3px solid var(--vscode-editorWarning-foreground); background:var(--vscode-inputValidation-warningBackground, rgba(217,119,6,0.12)); font-size:11px; display:flex; flex-direction:column; gap:6px;"
        >
          <div>
            <strong>Conflict detected:</strong> {conflict.reason}
          </div>
          <div style="display:flex; gap:6px; flex-wrap:wrap;">
            <button
              onClick={handleOpenDiff}
              style="font-size:11px; padding:2px 8px; cursor:pointer;"
            >
              Open Diff
            </button>
            <button
              onClick={handleKeepMyFile}
              style="font-size:11px; padding:2px 8px; cursor:pointer;"
            >
              Keep My File
            </button>
            <button
              onClick={handleForceApply}
              style="font-size:11px; padding:2px 8px; cursor:pointer;"
            >
              Force Apply
            </button>
          </div>
        </div>
      )}
      {hunks.map((hunk) => (
        <HunkRow
          key={`${edit.path}:${hunk.index}`}
          edit={edit}
          hunk={hunk}
          isConflicting={Boolean(conflict)}
        />
      ))}
    </div>
  );
}

/**
 * Vertical file list shown on the left side of the panel.
 * Clicking a file name scrolls the right pane to that file's diff.
 */
function FileNavigator({ edits }: { edits: EditSummary[] }): JSX.Element {
  const selectedIdx = selectedFileIndexSignal.value;

  return (
    <div
      style="width:180px; min-width:140px; max-width:220px; overflow-y:auto;
             border-right:1px solid var(--vscode-panel-border);
             background:var(--vscode-sideBar-background); flex-shrink:0;"
    >
      <div
        style="padding:4px 8px; font-size:11px; font-weight:600;
               color:var(--vscode-descriptionForeground);
               border-bottom:1px solid var(--vscode-panel-border);
               text-transform:uppercase; letter-spacing:0.05em;"
      >
        Files changed ({edits.length})
      </div>
      {edits.map((edit, idx) => {
        const isSelected = idx === selectedIdx;
        const name = basename(edit.path);
        const dir = dirname(edit.path);
        const hunkCount = splitHunks(edit.oldContent, edit.newContent).length;
        const fileStatus = resolveFileStatus(edit, hunkCount);
        return (
          <div
            key={edit.path}
            title={edit.path}
            onClick={() => {
              selectedFileIndexSignal.value = idx;
            }}
            style={[
              "padding:5px 8px",
              "cursor:pointer",
              "border-left:3px solid " +
                (isSelected ? "var(--vscode-focusBorder)" : "transparent"),
              "background:" +
                (isSelected
                  ? "var(--vscode-list-activeSelectionBackground)"
                  : "transparent"),
              "color:" +
                (isSelected
                  ? "var(--vscode-list-activeSelectionForeground)"
                  : "var(--vscode-foreground)"),
            ].join(";")}
          >
            <div style="font-size:12px; font-family:monospace; white-space:nowrap; overflow:hidden; text-overflow:ellipsis;">
              {name}
            </div>
            <div style="font-size:10px; opacity:0.6; white-space:nowrap; overflow:hidden; text-overflow:ellipsis;">
              {dir}
            </div>
            <div style="font-size:10px; margin-top:2px; color:var(--vscode-gitDecoration-modifiedResourceForeground); display:flex; justify-content:space-between;">
              <span>
                {hunkCount} hunk{hunkCount !== 1 ? "s" : ""}
              </span>
              <span>{fileStatus}</span>
            </div>
          </div>
        );
      })}
    </div>
  );
}

export function DiffOverlayPanel(): JSX.Element | null {
  if (!isVisibleSignal.value) return null;

  const edits = editsSignal.value;
  const selectedIdx = selectedFileIndexSignal.value;
  const selectedEdit = edits[selectedIdx] ?? edits[0];
  const hasConflicts = edits.some((e) => conflictsSignal.value.has(e.path));

  function handleAcceptAll(): void {
    getVsCode().postMessage({ type: "acceptAllEdits" });
    editsSignal.value = [];
    hunkResolutions.value = new Map();
    conflictsSignal.value = new Map();
    saveReviewState();
  }

  function handleRejectAll(): void {
    const allEdits = edits.map((e) => ({
      path: e.path,
      restoreContent: e.oldContent,
    }));
    getVsCode().postMessage({ type: "revertAllEdits", edits: allEdits });
    editsSignal.value = [];
    hunkResolutions.value = new Map();
    conflictsSignal.value = new Map();
    saveReviewState();
  }

  return (
    <div
      style="position:fixed; bottom:0; left:0; right:0; max-height:50vh;
             background:var(--vscode-sideBar-background);
             border-top:1px solid var(--vscode-panel-border);
             z-index:50; box-shadow:0 -4px 12px rgba(0,0,0,0.3);
             display:flex; flex-direction:column;"
    >
      {/* Header bar */}
      <div
        style="display:flex; justify-content:space-between; align-items:center;
               padding:6px 12px; background:var(--vscode-titleBar-activeBackground);
               flex-shrink:0;"
      >
        <span style="font-weight:600; font-size:13px;">
          Champ Edits ({edits.length} file{edits.length !== 1 ? "s" : ""})
          {hasConflicts ? " — Conflicts require attention" : ""}
        </span>
        <div style="display:flex; gap:8px;">
          <button
            onClick={handleAcceptAll}
            disabled={hasConflicts}
            title={
              hasConflicts
                ? "Resolve conflicting files individually first"
                : "Accept all edits"
            }
            style="padding:3px 10px; cursor:pointer; background:var(--vscode-button-background); color:var(--vscode-button-foreground); border:none; border-radius:2px;"
          >
            Accept All
          </button>
          <button
            onClick={handleRejectAll}
            disabled={hasConflicts}
            title={
              hasConflicts
                ? "Resolve conflicting files individually first"
                : "Reject all edits"
            }
            style="padding:3px 10px; cursor:pointer;"
          >
            Reject All
          </button>
        </div>
      </div>

      {/* Body: navigator + diff content side by side */}
      <div style="display:flex; flex:1; min-height:0; overflow:hidden;">
        <FileNavigator edits={edits} />
        <div style="flex:1; overflow-y:auto; padding:8px 12px;">
          {selectedEdit && (
            <FileSection key={selectedEdit.path} edit={selectedEdit} />
          )}
        </div>
      </div>
    </div>
  );
}
