import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const ROOT = path.resolve(__dirname, "../../..");

/** champ-mainjs-budget: raise only with explicit waiver in TS_SUNSET plan PR (V.3 = 1500) */
const MAIN_JS_LINE_BUDGET = 1500;

describe("webview source/build parity and ownership", () => {
  it("keeps webview-ui/static/main.js under line budget (W-VERIFY V.2)", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    const lines = mainJs.split("\n").length;
    expect(lines).toBeLessThanOrEqual(MAIN_JS_LINE_BUDGET);
  });

  it("keeps static assets byte-identical to webview-ui/dist", () => {
    for (const file of ["main.js", "main.css", "workflow.css"]) {
      const src = readFileSync(
        path.join(ROOT, "webview-ui/static", file),
        "utf8",
      );
      const dist = readFileSync(
        path.join(ROOT, "webview-ui/dist", file),
        "utf8",
      );
      expect(dist, `webview-ui/dist/${file} diverged from static/`).toBe(src);
    }
  });

  it("delegates bash run buttons from main.js to ChampPanels instead of duplicating logic", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("createMessageCodeCopy");
    expect(mainJs).not.toContain("data-champ-run-btn");
    expect(mainJs).not.toContain("window.ChampPanels?.injectRunButtons");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("injectRunButtons");
    expect(componentsJs).toContain("handleTerminalChunk");
    expect(componentsJs).toContain("data-champ-run-btn");
    const listenerSrc = readFileSync(
      path.join(ROOT, "webview-ui/src/chat-extension-message-listener.ts"),
      "utf8",
    );
    expect(listenerSrc).toContain('case "terminalOutputChunk"');
  });

  it("delegates onboarding from main.js to ChampPanels.mountOnboarding", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("window.ChampPanels?.mountOnboarding");
    expect(mainJs).not.toContain("function renderOnboardingPanel");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("mountOnboarding");
    expect(componentsJs).toContain("Step 1 of 4");
  });

  it("delegates chat composer, tool activity cards and message editor to typed Preact components", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("mountChatComposer");
    expect(mainJs).toContain("createChatMessageStream");
    expect(mainJs).toContain("mountSkillDropdown");
    expect(mainJs).not.toContain("function appendToolCallCard");
    expect(mainJs).not.toContain("el('div', { class: 'tool-card' })");
    expect(mainJs).not.toContain("el('textarea', { class: 'msg-edit-input' })");
    expect(mainJs).not.toContain("el('div', { class: 'skill-row' })");
    expect(mainJs).not.toContain("el('div', { class: 'empty-state' })");
    const indexTsx = readFileSync(
      path.join(ROOT, "webview-ui/src/index.tsx"),
      "utf8",
    );
    expect(indexTsx).toContain("mountChatComposer");
    expect(indexTsx).toContain("ToolActivityCard");
    expect(indexTsx).toContain("mountSkillDropdown");
    expect(indexTsx).toContain("mountEmptyState");
  });

  it("delegates markdown rendering from main.js to ChampPanels.renderMarkdown", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("window.ChampPanels?.renderMarkdown");
    expect(mainJs).not.toContain("function renderMarkdown");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("renderMarkdown");
    expect(componentsJs).toContain("highlightPendingBlocks");
  });

  it("delegates extension postMessage routing from main.js to ChampPanels.installExtensionMessageListener", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain(
      "window.ChampPanels.installExtensionMessageListener",
    );
    expect(mainJs).not.toContain("case 'streamStart':");
    expect(mainJs).not.toContain("case 'streamDelta':");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    const listenerSrc = readFileSync(
      path.join(ROOT, "webview-ui/src/chat-extension-message-listener.ts"),
      "utf8",
    );
    expect(listenerSrc).toContain("routeExtensionMessage");
    expect(listenerSrc).toContain('case "streamStart"');
    expect(componentsJs).toContain('"streamStart"');
  });

  it("delegates edit diff/summary and response extras from main.js to ChampPanels", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("window.ChampPanels?.initChatSearch");
    expect(mainJs).not.toContain("function splitHunks");
    expect(mainJs).not.toContain("function getSuggestedFollowUps");

    const listenerSrc = readFileSync(
      path.join(ROOT, "webview-ui/src/chat-extension-message-listener.ts"),
      "utf8",
    );
    expect(listenerSrc).toContain("appendFileEditDiffCard");
    expect(listenerSrc).toContain("appendEditSummaryPanel");
    expect(listenerSrc).toContain("injectRegenerateButton");
    expect(listenerSrc).toContain("injectFollowUps");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("appendFileEditDiffCard");
    expect(componentsJs).toContain("initChatSearch");
  });

  it("delegates chat message stream from main.js to ChampPanels.createChatMessageStream", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("window.ChampPanels.createChatMessageStream");
    expect(mainJs).not.toContain("function appendMessage(");
    expect(mainJs).not.toContain("function appendStreamDelta(");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("createChatMessageStream");
    expect(componentsJs).toContain("appendStreamDelta");
  });

  it("delegates mode/model pickers from main.js to ChampPanels.mountComposerModeModelPickers", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("mountChatInputArea");
    expect(mainJs).not.toContain("function renderModeList");
    expect(mainJs).not.toContain("function renderModelList");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("mountComposerModeModelPickers");
    expect(componentsJs).toContain("mode-picker-popup");
  });

  it("delegates operational status and provider chrome from main.js to ChampPanels", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("mountChatInputArea");
    expect(mainJs).toContain(
      "window.ChampPanels?.createProviderStatusController",
    );
    expect(mainJs).not.toContain("function renderOperationalStatus");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("mountOperationalStatusPanel");
    expect(componentsJs).toContain("createProviderStatusController");
    expect(componentsJs).toContain("op-status-badges");
  });

  it("delegates workflow strip and chat metrics from main.js to ChampPanels", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("mountChatInputArea");
    expect(mainJs).not.toContain("function renderWorkflowStrip");
    expect(mainJs).not.toContain("function renderMetrics");
    expect(mainJs).not.toContain("function renderSessionTokenCounter");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("mountWorkflowStripPanel");
    expect(componentsJs).toContain("workflow-strip-header");
    expect(componentsJs).toContain("mountMetricsFooter");
    expect(componentsJs).toContain("mountSessionTokenCounter");
  });

  it("delegates activity log from main.js to ChampPanels.mountActivityLogPanel", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("window.ChampPanels?.mountActivityLogPanel");
    expect(mainJs).not.toContain("function renderActivityLog");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("mountActivityLogPanel");
    expect(componentsJs).toContain("activity-header");
  });

  it("delegates session tab bar from main.js to ChampPanels.mountSessionTabBar", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("mountChatSessionTabBar");
    expect(mainJs).not.toContain("function renderSessionList");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("mountSessionTabBar");
    expect(componentsJs).toContain("trash-strip");
  });

  it("delegates settings, mcp, add-model, and approval panels from main.js to ChampPanels", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("window.ChampPanels?.mountSettingsPanel");
    expect(mainJs).toContain("window.ChampPanels?.mountMcpPanel");
    expect(mainJs).toContain("window.ChampPanels?.mountAddModelDialogue");
    expect(mainJs).toContain("showApprovalDialog");
    expect(mainJs).not.toContain("function showApprovalDialog(");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("mountSettingsPanel");
    expect(componentsJs).toContain("mountMcpPanel");
    expect(componentsJs).toContain("mountAddModelDialogue");
    expect(componentsJs).toContain("mountApprovalDialog");
  });

  it("delegates DOM helpers and skill autocomplete from main.js to ChampPanels", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("mountChatInputArea");
    expect(mainJs).not.toContain("createSkillAutocomplete");
    expect(mainJs).not.toContain("function handleSkillInput(");
    expect(mainJs).not.toContain("function el(tag");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("createSkillAutocomplete");
    expect(componentsJs).toContain("skillAutocompleteRequest");
  });

  it("delegates shell header, action bar, messages scroll, and attachments from main.js to ChampPanels", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("mountChatShellHeader");
    expect(mainJs).toContain("mountChatActionBar");
    expect(mainJs).toContain("mountChatMessagesScroll");
    expect(mainJs).toContain("createChatFileAttachments");
    expect(mainJs).not.toContain("function updateMemoryBadge(");
    expect(mainJs).not.toContain("function actionBtn(");
    expect(mainJs).not.toContain("drag-over");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("mountChatShellHeader");
    expect(componentsJs).toContain("mountChatActionBar");
    expect(componentsJs).toContain("createChatFileAttachments");
    expect(componentsJs).toContain("bindChatBoxDragDrop");
  });

  it("delegates composer send/history from main.js to ChampPanels.createComposerInputController", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("createComposerInputController");
    expect(mainJs).not.toContain("function sendCurrentInput(");
    expect(mainJs).not.toContain("function saveInputHistory(");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("createComposerInputController");
    expect(componentsJs).toContain("userMessage");
  });

  it("delegates composer textarea, tour, at-hint, and code copy from main.js to ChampPanels", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("bindComposerTextarea");
    expect(mainJs).toContain("createTourHintController");
    expect(mainJs).toContain("createMessageCodeCopy");
    expect(mainJs).not.toContain("textarea.addEventListener('keydown'");
    expect(mainJs).not.toContain("function injectCopyButton(");
    expect(mainJs).not.toContain("champ-tour-shown");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("bindComposerTextarea");
    expect(componentsJs).toContain("createAtHintPopover");
    expect(componentsJs).toContain("createTourHintController");
    expect(componentsJs).toContain("createMessageCodeCopy");
  });

  it("delegates input area layout and session tab bar from main.js to ChampPanels", () => {
    const mainJs = readFileSync(
      path.join(ROOT, "webview-ui/static/main.js"),
      "utf8",
    );
    expect(mainJs).toContain("mountChatInputArea");
    expect(mainJs).toContain("mountChatSessionTabBar");
    expect(mainJs).toContain("createAddModelDialogueController");
    expect(mainJs).toContain("bindComposerPrimaryButton");
    expect(mainJs).not.toContain("class: 'bottom-bar'");

    const componentsJs = readFileSync(
      path.join(ROOT, "webview-ui/dist/components.js"),
      "utf8",
    );
    expect(componentsJs).toContain("mountChatInputArea");
    expect(componentsJs).toContain("mountChatSessionTabBar");
  });
});
