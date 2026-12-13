import { useEffect, useRef } from "preact/hooks";
export interface MessageEditorProps { value: string; onConfirm: (value: string) => void; onCancel: () => void }
export function MessageEditor({ value, onConfirm, onCancel }: MessageEditorProps): JSX.Element {
  const input = useRef<HTMLTextAreaElement>(null);
  const finished = useRef(false);
  useEffect(() => { if (input.current) { input.current.focus(); input.current.selectionStart = input.current.selectionEnd = input.current.value.length; } }, []);
  const confirm = () => { if (finished.current) return; const next = input.current?.value.trim() ?? ""; if (!next) return; finished.current = true; onConfirm(next); };
  const cancel = () => { if (finished.current) return; finished.current = true; onCancel(); };
  return <div class="msg-edit-editor" data-testid="message-editor">
    <textarea ref={input} class="msg-edit-input" defaultValue={value} onKeyDown={event => { if ((event.ctrlKey || event.metaKey) && event.key === "Enter") { event.preventDefault(); confirm(); } else if (event.key === "Escape") { event.preventDefault(); cancel(); } }} />
    <div class="msg-edit-btns"><button type="button" class="msg-edit-confirm" onClick={confirm}>Update</button><button type="button" class="msg-edit-cancel" onClick={cancel}>Cancel</button></div>
  </div>;
}
