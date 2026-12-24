/**
 * Add-local-model dialogue opener (W-WV W.1).
 */

export interface AddModelDialogueControllerDeps {
  mountAddModelDialogue: (
    container: HTMLElement,
    props: {
      onClose?: () => void;
      onSaved?: (payload: { model: string }) => void;
    },
  ) => void;
  setPickerLabelsAfterSave: (model: string) => void;
}

export function createAddModelDialogueController(
  deps: AddModelDialogueControllerDeps,
): { open: () => void } {
  const { mountAddModelDialogue, setPickerLabelsAfterSave } = deps;

  function open(): void {
    const host = document.createElement("div");
    document.body.appendChild(host);
    mountAddModelDialogue(host, {
      onClose: () => host.remove(),
      onSaved: ({ model }) => setPickerLabelsAfterSave(model),
    });
  }

  return { open };
}
