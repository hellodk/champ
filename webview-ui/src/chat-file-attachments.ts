/**
 * File attach button, chips sync, drag-drop, and paste (W-WV W.1).
 */

import { el, codicon } from "./dom-helpers";

export interface PendingAttachment {
  filename: string;
  contentBase64?: string;
  mimeType?: string;
  previewUrl?: string;
}

export interface CreateChatFileAttachmentsDeps {
  postMessage: (msg: unknown) => void;
}

export interface ChatFileAttachmentsHandle {
  pendingFiles: PendingAttachment[];
  attachBtn: HTMLButtonElement;
  renderAttachChips: () => void;
  clearPendingFiles: () => void;
  bindChatBoxDragDrop: (chatBox: HTMLElement) => void;
  bindTextareaPaste: (textarea: HTMLTextAreaElement) => void;
}

function pushImageAttachment(
  deps: CreateChatFileAttachmentsDeps,
  pendingFiles: PendingAttachment[],
  renderAttachChips: () => void,
  file: File,
  dataUrl: string,
): void {
  const base64 = dataUrl.split(",")[1] || "";
  const filename = file.name || `paste-${Date.now()}.png`;
  pendingFiles.push({ filename, previewUrl: dataUrl });
  renderAttachChips();
  deps.postMessage({
    type: "attachFileRequest",
    filename,
    mimeType: file.type,
    contentBase64: base64,
  });
}

export function createChatFileAttachments(
  deps: CreateChatFileAttachmentsDeps,
): ChatFileAttachmentsHandle {
  const pendingFiles: PendingAttachment[] = [];

  const attachBtn = el("button", {
    class: "attach-btn",
    title: "Attach file (or paste/drop image)",
    "aria-label": "Attach file or paste image",
  }) as HTMLButtonElement;
  attachBtn.append(codicon("attach"));
  attachBtn.addEventListener("click", () =>
    deps.postMessage({ type: "openFilePickerRequest" }),
  );

  function renderAttachChips(): void {
    window.dispatchEvent(
      new CustomEvent("champ:attachmentsUpdated", {
        detail: pendingFiles.map((file) => ({
          filename: file.filename,
          previewUrl: file.previewUrl,
        })),
      }),
    );
  }

  function clearPendingFiles(): void {
    pendingFiles.length = 0;
  }

  function bindChatBoxDragDrop(chatBox: HTMLElement): void {
    chatBox.addEventListener("dragover", (ev) => {
      if (!ev.dataTransfer) return;
      const hasImage = Array.from(ev.dataTransfer.items).some(
        (i) => i.kind === "file" && i.type.startsWith("image/"),
      );
      if (!hasImage) return;
      ev.preventDefault();
      ev.dataTransfer.dropEffect = "copy";
      chatBox.classList.add("drag-over");
    });

    chatBox.addEventListener("dragleave", (ev) => {
      if (!chatBox.contains(ev.relatedTarget as Node | null)) {
        chatBox.classList.remove("drag-over");
      }
    });

    chatBox.addEventListener("drop", (ev) => {
      ev.preventDefault();
      chatBox.classList.remove("drag-over");
      const files = ev.dataTransfer ? Array.from(ev.dataTransfer.files) : [];
      for (const file of files) {
        if (!file.type.startsWith("image/")) continue;
        const reader = new FileReader();
        reader.onload = () => {
          pushImageAttachment(
            deps,
            pendingFiles,
            renderAttachChips,
            file,
            String(reader.result),
          );
        };
        reader.readAsDataURL(file);
      }
    });
  }

  function bindTextareaPaste(textarea: HTMLTextAreaElement): void {
    textarea.addEventListener("paste", (ev) => {
      const items = ev.clipboardData ? Array.from(ev.clipboardData.items) : [];
      const imageItem = items.find((i) => i.type.startsWith("image/"));
      if (!imageItem) return;
      ev.preventDefault();
      const file = imageItem.getAsFile();
      if (!file) return;
      const reader = new FileReader();
      reader.onload = () => {
        pushImageAttachment(
          deps,
          pendingFiles,
          renderAttachChips,
          file,
          String(reader.result),
        );
      };
      reader.readAsDataURL(file);
    });
  }

  return {
    pendingFiles,
    attachBtn,
    renderAttachChips,
    clearPendingFiles,
    bindChatBoxDragDrop,
    bindTextareaPaste,
  };
}
