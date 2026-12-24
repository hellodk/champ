/** Header + model chip updates driven by providerStatus webview messages. */

export interface ProviderStatusSnapshot {
  state: string;
  providerName?: string;
  modelName?: string;
  errorMessage?: string;
  available?: unknown[];
}

export interface ProviderStatusControllerDeps {
  headerSubtitle: HTMLElement;
  headerLeft: HTMLElement;
  modelChip: HTMLButtonElement;
  modelPickerBtn: HTMLButtonElement;
  getModelAutoMode: () => boolean;
  postMessage: (msg: unknown) => void;
}

export interface ProviderStatusController {
  update: (ps: ProviderStatusSnapshot) => void;
}

export function createProviderStatusController(
  deps: ProviderStatusControllerDeps,
): ProviderStatusController {
  let retryBtn: HTMLButtonElement | null = null;

  const removeRetry = () => {
    if (retryBtn) {
      retryBtn.remove();
      retryBtn = null;
    }
  };

  return {
    update(ps) {
      const { headerSubtitle, headerLeft, modelChip, modelPickerBtn } = deps;
      const modelAutoMode = deps.getModelAutoMode();

      if (ps.state === "loading") {
        headerSubtitle.textContent = "loading…";
        headerSubtitle.classList.remove("error");
        removeRetry();
        if (modelChip.textContent === "…" || !modelChip.textContent) {
          modelChip.textContent = "…";
        }
        modelChip.style.display = "";
      } else if (ps.state === "error") {
        headerSubtitle.textContent = `error: ${ps.errorMessage || "provider not ready"}`;
        headerSubtitle.classList.add("error");
        modelChip.textContent = "!";
        modelChip.style.display = "";
        if (!retryBtn) {
          retryBtn = document.createElement("button");
          retryBtn.className = "header-retry-btn";
          retryBtn.title = "Retry provider connection";
          retryBtn.textContent = "↻ retry";
          retryBtn.addEventListener("click", () => {
            headerSubtitle.textContent = "retrying…";
            headerSubtitle.classList.remove("error");
            removeRetry();
            deps.postMessage({ type: "reloadProvider" });
          });
          headerLeft.appendChild(retryBtn);
        }
      } else {
        const label =
          ps.providerName && ps.modelName
            ? `${ps.providerName}: ${ps.modelName}`
            : ps.providerName || "ready";
        headerSubtitle.textContent = label;
        headerSubtitle.classList.remove("error");
        removeRetry();
        if (modelAutoMode) {
          modelChip.textContent = "Auto";
        } else {
          modelChip.textContent = ps.modelName || ps.providerName || "model";
        }
        modelChip.style.display = "";
      }

      if (modelAutoMode) {
        modelPickerBtn.textContent = "Auto ▾";
      } else {
        const activeLabel =
          ps.providerName && ps.modelName
            ? ps.modelName
            : ps.providerName || "Auto";
        modelPickerBtn.textContent = `${activeLabel} ▾`;
      }
      modelPickerBtn.style.display = "";
    },
  };
}
