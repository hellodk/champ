import { useEffect, useState } from "preact/hooks";
export interface ComposerAttachment { filename: string; previewUrl?: string }
export interface ChatComposerProps { placeholder?: string; onRemoveAttachment?: (index: number) => void }
export interface ChatComposerParts { textarea: HTMLTextAreaElement; attachChips: HTMLDivElement }
export function ChatComposer({ placeholder = "Ask Champ anything... (@ for context, / for commands, paste image)", onRemoveAttachment }: ChatComposerProps): JSX.Element {
  const [attachments, setAttachments] = useState<ComposerAttachment[]>([]);
  useEffect(() => {
    const update = (event: Event) => { const files = (event as CustomEvent<ComposerAttachment[]>).detail; setAttachments(Array.isArray(files) ? files : []); };
    window.addEventListener("champ:attachmentsUpdated", update);
    return () => window.removeEventListener("champ:attachmentsUpdated", update);
  }, []);
  return <div class="chat-composer-content" data-testid="chat-composer">
    <div class="attach-chips">{attachments.map((file, index) => <span class="attach-chip" key={`${file.filename}:${index}`}>
      {file.previewUrl ? <img src={file.previewUrl} alt={file.filename} /> : null}
      <span>{file.filename}</span><button type="button" class="attach-chip-remove" title="Remove" onClick={() => onRemoveAttachment?.(index)}>×</button>
    </span>)}</div>
    <textarea data-champ-composer="true" placeholder={placeholder} />
  </div>;
}
