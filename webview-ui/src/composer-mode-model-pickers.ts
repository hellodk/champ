/** Mode + model picker DOM for the chat composer (extracted from main.js). */

import type { ProviderStatusSnapshot } from "./provider-status-controller";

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
    else if (k === "hidden") {
      if (v) node.setAttribute("hidden", "true");
    } else node.setAttribute(k, String(v));
  }
  for (const c of children) {
    node.append(typeof c === "string" ? document.createTextNode(c) : c);
  }
  return node;
}

function codicon(name: string): HTMLSpanElement {
  const span = document.createElement("span");
  span.className = `codicon codicon-${name}`;
  return span;
}

const MODE_ICONS: Record<string, string> = {
  agent: "circuit-board",
  ask: "comment-discussion",
  manual: "shield",
  plan: "list-unordered",
  composer: "multiple-windows",
};

const MODE_DESCS: Record<string, string> = {
  agent: "Autonomous — reads & edits files, runs commands",
  ask: "Read-only — answers questions, never edits files",
  manual: "Step-by-step — asks approval before every action",
  plan: "Plan only — researches and proposes, no file changes",
  composer: "Multi-file — edits multiple files with diff review",
};

const MODES = ["agent", "ask", "manual", "plan", "composer"] as const;

export interface AvailableModel {
  label?: string;
  providerName?: string;
  modelName?: string;
  unavailable?: string;
}

export interface ComposerPickersDeps {
  getMode: () => string;
  setMode: (mode: string) => void;
  getProviderStatus: () => ProviderStatusSnapshot & {
    available?: AvailableModel[];
  };
  getModelChip: () => HTMLButtonElement;
  onAfterModeChange: () => void;
  onAddLocalModel: () => void;
  postMessage: (msg: unknown) => void;
}

export interface ComposerPickersParts {
  modePickerBtn: HTMLButtonElement;
  modelPickerBtn: HTMLButtonElement;
  modePickerPopup: HTMLDivElement;
  modelPickerPopup: HTMLDivElement;
}

export interface ComposerPickersHandle {
  parts: ComposerPickersParts;
  getModelAutoMode: () => boolean;
  openModelPickerFromHeader: () => void;
  setPickerLabelsAfterSave: (model: string) => void;
  syncModeButton: (mode: string) => void;
}

function modeLabel(mode: string): HTMLSpanElement {
  const span = el("span", { class: "mode-btn-label" });
  span.append(
    codicon(MODE_ICONS[mode] || "circuit-board"),
    document.createTextNode(
      ` ${mode.charAt(0).toUpperCase() + mode.slice(1)} ▾`,
    ),
  );
  return span as HTMLSpanElement;
}

export function mountComposerModeModelPickers(
  deps: ComposerPickersDeps,
): ComposerPickersHandle {
  let modelAutoMode = true;
  let modeTooltipShown = sessionStorage.getItem("champ-mode-tip") === "true";

  const modePickerBtn = el("button", { class: "mode-picker-btn" });
  modePickerBtn.append(modeLabel(deps.getMode()));
  const modePickerPopup = el("div", {
    class: "mode-picker-popup",
    hidden: true,
  });

  const modelPickerBtn = el(
    "button",
    {
      class: "model-picker-btn",
      title: "Switch model",
    },
    ["Auto"],
  );
  const modelPickerPopup = el("div", {
    class: "model-picker-popup",
    hidden: true,
  });
  const modelSearchInput = el("input", {
    type: "text",
    class: "model-search",
    placeholder: "Search models",
  }) as HTMLInputElement;
  const modelListEl = el("div", { class: "model-list" });
  modelPickerPopup.append(modelSearchInput, modelListEl);

  const renderModeList = () => {
    modePickerPopup.innerHTML = "";
    const current = deps.getMode();
    for (const m of MODES) {
      const row = el("div", {
        class: `mode-row${m === current ? " active" : ""}`,
      });
      const icon = el("span", { class: "mode-icon" });
      icon.append(codicon(MODE_ICONS[m] || "circuit-board"));
      const textCol = el("div", { class: "mode-text" });
      textCol.append(
        el("span", { class: "mode-name" }, [
          m.charAt(0).toUpperCase() + m.slice(1),
        ]),
        el("span", { class: "mode-desc" }, [MODE_DESCS[m] || ""]),
      );
      if (m === current) {
        row.append(icon, textCol, el("span", { class: "mode-check" }, ["✓"]));
      } else {
        row.append(icon, textCol);
      }
      row.addEventListener("click", () => {
        deps.setMode(m);
        deps.postMessage({ type: "setMode", mode: m });
        modePickerBtn.textContent = "";
        modePickerBtn.append(modeLabel(m));
        modePickerPopup.setAttribute("hidden", "true");
        deps.onAfterModeChange();
      });
      modePickerPopup.append(row);
    }
    modePickerPopup.append(
      el("div", { class: "picker-hint" }, ["Ctrl+Shift+M to toggle"]),
    );
  };

  const renderModelList = (filter: string) => {
    modelListEl.innerHTML = "";
    const ps = deps.getProviderStatus();
    const available = ps.available || [];
    const modelChip = deps.getModelChip();

    const autoRow = el("div", {
      class: `model-row auto-row${modelAutoMode ? " active" : ""}`,
    });
    const autoIcon = codicon("sparkle");
    autoIcon.style.marginRight = "6px";
    const autoParts = [
      autoIcon,
      el("span", { class: "model-name" }, ["Auto"]),
      el("span", { class: "model-tag" }, ["best model per task"]),
    ];
    if (modelAutoMode) {
      autoRow.append(...autoParts, el("span", { class: "model-check" }, ["✓"]));
    } else {
      autoRow.append(...autoParts);
    }
    autoRow.addEventListener("click", () => {
      modelAutoMode = true;
      modelPickerBtn.textContent = "Auto ▾";
      modelChip.textContent = "Auto";
      modelPickerPopup.setAttribute("hidden", "true");
      deps.postMessage({ type: "resetToAutoRequest" });
    });
    modelListEl.append(autoRow);

    const query = filter.toLowerCase();
    const filtered = query
      ? available.filter(
          (m) =>
            (m.label || "").toLowerCase().includes(query) ||
            (m.providerName || "").toLowerCase().includes(query) ||
            (m.modelName || "").toLowerCase().includes(query),
        )
      : available;

    const reachable = filtered.filter(
      (m) => !m.unavailable && !(m.label || "").startsWith("[offline]"),
    );
    const needsKey = filtered.filter((m) => !!m.unavailable);
    const offline = filtered.filter(
      (m) => !m.unavailable && (m.label || "").startsWith("[offline]"),
    );

    const groups: Record<string, AvailableModel[]> = {};
    for (const m of reachable) {
      const key = m.providerName || "unknown";
      if (!groups[key]) groups[key] = [];
      groups[key].push(m);
    }

    for (const [providerName, models] of Object.entries(groups)) {
      modelListEl.append(
        el("div", { class: "model-group-header" }, [providerName]),
      );
      for (const m of models) {
        const row = el("div", { class: "model-row" });
        const isActive =
          !modelAutoMode &&
          m.providerName === ps.providerName &&
          m.modelName === ps.modelName;
        if (isActive) row.classList.add("active");
        const capMatch = (m.label || "").match(/\)(.*)/);
        const capText = capMatch ? capMatch[1].trim() : "autodetected";
        const nameEl = el("span", { class: "model-name" }, [
          m.modelName || m.providerName || "",
        ]);
        const tagEl = el("span", { class: "model-tag" }, [
          capText || "autodetected",
        ]);
        if (isActive) {
          row.append(
            nameEl,
            tagEl,
            el("span", { class: "model-check" }, ["✓"]),
          );
        } else {
          row.append(nameEl, tagEl);
        }
        row.addEventListener("click", () => {
          modelAutoMode = false;
          deps.postMessage({
            type: "setModelRequest",
            providerName: m.providerName,
            modelName: m.modelName,
          });
          modelPickerBtn.textContent = `${m.modelName || m.providerName} ▾`;
          modelChip.textContent = m.modelName || m.providerName || "model";
          modelPickerPopup.setAttribute("hidden", "true");
        });
        modelListEl.append(row);
      }
    }

    if (needsKey.length > 0) {
      modelListEl.append(
        el("div", { class: "model-group-header offline" }, ["Needs API key"]),
      );
      const keyGroups: Record<string, AvailableModel[]> = {};
      for (const m of needsKey) {
        const k = m.providerName || "unknown";
        if (!keyGroups[k]) keyGroups[k] = [];
        keyGroups[k].push(m);
      }
      for (const [pName, pModels] of Object.entries(keyGroups)) {
        const row = el("div", { class: "model-row offline" });
        row.style.cursor = "pointer";
        row.title = pModels[0].unavailable || "API key required";
        row.append(
          el("span", { class: "model-name", style: "opacity:0.5;" }, [pName]),
          el("span", { class: "model-tag", style: "opacity:0.5;" }, [
            "⚙ Set API key to enable",
          ]),
        );
        row.addEventListener("click", () => {
          modelPickerPopup.setAttribute("hidden", "true");
          deps.postMessage({
            type: "setModelRequest",
            providerName: pName,
            modelName: pModels[0].modelName,
          });
        });
        modelListEl.append(row);
      }
    }

    if (offline.length > 0) {
      modelListEl.append(
        el("div", { class: "model-group-header offline" }, ["Offline"]),
      );
      for (const m of offline) {
        const row = el("div", { class: "model-row offline" });
        row.append(
          el("span", { class: "model-name" }, [
            m.modelName || m.providerName || "",
          ]),
          el("span", { class: "model-tag" }, [
            `${m.providerName} — unreachable`,
          ]),
        );
        modelListEl.append(row);
      }
    }

    if (
      reachable.length === 0 &&
      needsKey.length === 0 &&
      offline.length === 0
    ) {
      modelListEl.append(
        el("div", { class: "model-empty" }, ["Scanning providers..."]),
      );
    }

    const footer = el("div", { class: "model-footer" });
    const addBtn = el("div", { class: "model-add" }, ["+ Configure providers"]);
    addBtn.addEventListener("click", () => {
      deps.postMessage({ type: "openConfigFile" });
      modelPickerPopup.setAttribute("hidden", "true");
    });
    const rescanBtn = el("div", { class: "model-add" }, ["↻ Re-scan models"]);
    rescanBtn.addEventListener("click", () => {
      deps.postMessage({ type: "rescanModels" });
      modelPickerPopup.setAttribute("hidden", "true");
    });
    footer.append(addBtn, rescanBtn);
    modelListEl.append(footer);

    const addLocalBtn = document.createElement("button");
    addLocalBtn.className = "add-local-model-row";
    addLocalBtn.innerHTML =
      '<svg width="13" height="13" viewBox="0 0 13 13" fill="none"><line x1="6.5" y1="1" x2="6.5" y2="12" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><line x1="1" y1="6.5" x2="12" y2="6.5" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg> Add local model…';
    addLocalBtn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      modelPickerPopup.setAttribute("hidden", "true");
      deps.onAddLocalModel();
    });
    modelListEl.append(addLocalBtn);
  };

  const openModelPicker = () => {
    modePickerPopup.setAttribute("hidden", "true");
    if (modelPickerPopup.hasAttribute("hidden")) {
      modelPickerPopup.removeAttribute("hidden");
      modelSearchInput.value = "";
      renderModelList("");
      modelSearchInput.focus();
      modelPickerPopup.scrollIntoView({ behavior: "smooth", block: "nearest" });
    } else {
      modelPickerPopup.setAttribute("hidden", "true");
    }
  };

  modePickerBtn.addEventListener("click", (ev) => {
    ev.stopPropagation();
    modelPickerPopup.setAttribute("hidden", "true");
    if (modePickerPopup.hasAttribute("hidden")) {
      renderModeList();
      if (!modeTooltipShown) {
        modeTooltipShown = true;
        sessionStorage.setItem("champ-mode-tip", "true");
        const tip = el("div", { class: "mode-tip" }, [
          "Ask = read-only safe   Plan/Manual = supervised   Agent/Composer = edits files",
        ]);
        modePickerPopup.insertBefore(tip, modePickerPopup.firstChild);
      }
      modePickerPopup.removeAttribute("hidden");
    } else {
      modePickerPopup.setAttribute("hidden", "true");
    }
  });
  document.addEventListener("click", () =>
    modePickerPopup.setAttribute("hidden", "true"),
  );
  modePickerPopup.addEventListener("click", (ev) => ev.stopPropagation());

  modelPickerBtn.addEventListener("click", (ev) => {
    ev.stopPropagation();
    modePickerPopup.setAttribute("hidden", "true");
    if (modelPickerPopup.hasAttribute("hidden")) {
      modelPickerPopup.removeAttribute("hidden");
      modelSearchInput.value = "";
      renderModelList("");
      modelSearchInput.focus();
    } else {
      modelPickerPopup.setAttribute("hidden", "true");
    }
  });
  document.addEventListener("click", () =>
    modelPickerPopup.setAttribute("hidden", "true"),
  );
  modelPickerPopup.addEventListener("click", (ev) => ev.stopPropagation());
  modelSearchInput.addEventListener("input", () =>
    renderModelList(modelSearchInput.value),
  );

  return {
    parts: {
      modePickerBtn: modePickerBtn as HTMLButtonElement,
      modelPickerBtn: modelPickerBtn as HTMLButtonElement,
      modePickerPopup: modePickerPopup as HTMLDivElement,
      modelPickerPopup: modelPickerPopup as HTMLDivElement,
    },
    getModelAutoMode: () => modelAutoMode,
    openModelPickerFromHeader: openModelPicker,
    setPickerLabelsAfterSave(model: string) {
      modelPickerBtn.textContent = `${model} ▾`;
      deps.getModelChip().textContent = model;
    },
    syncModeButton(mode: string) {
      modePickerBtn.textContent = "";
      modePickerBtn.append(modeLabel(mode));
    },
  };
}
