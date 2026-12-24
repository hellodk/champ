/**
 * Inline file-edit diff cards and turn-end edit summary panel (W-WV W.1).
 */
import { splitHunks } from "./utils/diff";
import type { EditSummaryMessage } from "./types";

type ElAttrs = Record<string, string | boolean | undefined>;

function el(
  tag: string,
  attrs: ElAttrs = {},
  children: (string | Node)[] = [],
): HTMLElement {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === false) continue;
    if (k === "class") node.className = String(v);
    else if (k === "disabled" && v === true)
      node.setAttribute("disabled", "disabled");
    else node.setAttribute(k, String(v));
  }
  for (const c of children) {
    node.append(typeof c === "string" ? document.createTextNode(c) : c);
  }
  return node;
}

export interface FileEditDiffMessage {
  type: "fileEditDiff";
  path: string;
  oldContent: string;
  newContent: string;
}

export function appendFileEditDiffCard(
  messagesWrapper: HTMLElement,
  msg: FileEditDiffMessage,
): void {
  const diffCard = el("div", { class: "edit-diff-card" });
  const header = el("div", { class: "edit-diff-header" });
  header.append(
    el("span", { class: "edit-diff-path" }, [msg.path]),
    el("span", { class: "edit-diff-badge" }, ["edited"]),
  );
  const body = el("div", { class: "edit-diff-body" });
  const hunks = splitHunks(msg.oldContent, msg.newContent);
  if (hunks.length === 0) {
    body.appendChild(
      el("div", { style: "opacity:.5;font-size:11px;padding:2px 4px" }, [
        "No changes detected",
      ]),
    );
  } else {
    hunks.slice(0, 3).forEach((hunk) => {
      hunk.oldLines.forEach((l) => {
        body.appendChild(el("div", { class: "diff-line del" }, [`- ${l}`]));
      });
      hunk.newLines.forEach((l) => {
        body.appendChild(el("div", { class: "diff-line add" }, [`+ ${l}`]));
      });
    });
    if (hunks.length > 3) {
      body.appendChild(
        el("div", { style: "opacity:.5;font-size:10px;padding:2px 4px" }, [
          `… ${hunks.length - 3} more hunk(s) — see Review panel below`,
        ]),
      );
    }
  }
  diffCard.append(header, body);
  messagesWrapper.appendChild(diffCard);
  messagesWrapper.scrollTop = messagesWrapper.scrollHeight;
}

export function appendEditSummaryPanel(
  messagesWrapper: HTMLElement,
  msg: EditSummaryMessage,
  postMessage: (msg: unknown) => void,
): void {
  if (!msg.edits || msg.edits.length === 0) return;

  const panel = el("div", { class: "edit-summary-panel" });
  panel.appendChild(
    el("div", { class: "edit-summary-title" }, [
      `📝 Review ${msg.edits.length} file change${msg.edits.length !== 1 ? "s" : ""}`,
    ]),
  );

  const perFileRevertBtns: HTMLButtonElement[] = [];

  const bulkRow = el("div", { class: "edit-summary-bulk-row" });
  const acceptAllBtn = el("button", { class: "edit-accept-all-btn" }, [
    "✓ Accept All",
  ]) as HTMLButtonElement;
  acceptAllBtn.title = "Keep all agent file changes";
  const rejectAllBtn = el("button", { class: "edit-reject-all-btn" }, [
    "↩ Reject All",
  ]) as HTMLButtonElement;
  rejectAllBtn.title = "Revert all agent file changes at once";

  acceptAllBtn.addEventListener("click", () => {
    postMessage({ type: "acceptAllEdits" });
    acceptAllBtn.textContent = "✓ Accepted";
    acceptAllBtn.disabled = true;
    rejectAllBtn.disabled = true;
    perFileRevertBtns.forEach((btn) => {
      btn.disabled = true;
      btn.textContent = "✓ Accepted";
    });
    panel.style.opacity = "0.5";
  });

  rejectAllBtn.addEventListener("click", () => {
    const allEdits = msg.edits.map((e) => ({
      path: e.path,
      restoreContent: e.oldContent,
    }));
    postMessage({ type: "revertAllEdits", edits: allEdits });
    rejectAllBtn.textContent = "✓ Reverted All";
    rejectAllBtn.disabled = true;
    acceptAllBtn.disabled = true;
    perFileRevertBtns.forEach((btn) => {
      btn.disabled = true;
      btn.textContent = "✓ Reverted";
    });
    panel.style.opacity = "0.5";
  });

  bulkRow.append(acceptAllBtn, rejectAllBtn);
  panel.appendChild(bulkRow);

  for (const edit of msg.edits) {
    const fileSection = el("div", { class: "edit-summary-file" });
    const fileHeader = el("div", { class: "edit-summary-file-header" });
    const rejectBtn = el("button", { class: "edit-reject-btn" }, [
      "↩ Revert",
    ]) as HTMLButtonElement;
    perFileRevertBtns.push(rejectBtn);
    rejectBtn.title =
      "Revert this file to its state before the agent edited it";
    rejectBtn.addEventListener("click", () => {
      postMessage({
        type: "revertEdit",
        path: edit.path,
        restoreContent: edit.oldContent,
      });
      rejectBtn.textContent = "✓ Reverted";
      rejectBtn.disabled = true;
      fileSection.style.opacity = "0.5";
    });
    fileHeader.append(
      el("span", { class: "edit-diff-path" }, [edit.path]),
      rejectBtn,
    );
    const hunksEl = el("div", { class: "edit-summary-hunks" });
    splitHunks(edit.oldContent, edit.newContent).forEach((hunk) => {
      const hunkEl = el("div", { class: "hunk" });
      hunk.oldLines.forEach((l) => {
        hunkEl.appendChild(el("span", { class: "diff-line del" }, [`- ${l}`]));
      });
      hunk.newLines.forEach((l) => {
        hunkEl.appendChild(el("span", { class: "diff-line add" }, [`+ ${l}`]));
      });
      hunksEl.appendChild(hunkEl);
    });
    fileSection.append(fileHeader, hunksEl);
    panel.appendChild(fileSection);
  }

  messagesWrapper.appendChild(panel);
  messagesWrapper.scrollTop = messagesWrapper.scrollHeight;
  window.dispatchEvent(new CustomEvent("champ:editSummary", { detail: msg }));
}
