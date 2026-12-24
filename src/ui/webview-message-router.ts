/**
 * Routes WebviewToExtensionMessage dispatch for ChatViewProvider (W-WV W.1).
 */
import * as vscode from "vscode";
import * as path from "path";
import * as os from "os";
import { upsertConfigValueInYaml } from "../config/yaml-writer";
import {
  detectKnownLocalEndpoints,
  verifyProviderConnection,
} from "../config/onboarding-flow";
import {
  collectCurrentSettingValues as collectRegistrySettingValues,
  persistRegistrySetting as persistRegistrySettingBridge,
} from "./webview-settings-bridge";
import { getSettingDefinition } from "../config/settings-registry";
import type { AgentController } from "../agent/agent-controller";
import type {
  EditRecord,
  EditReviewTracker,
} from "../agent/edit-review-tracker";
import type { OperationalStatusSnapshot } from "../observability/operational-status";
import {
  createError,
  createConversationHistory,
  createOperationalStatus,
  type ExtensionToWebviewMessage,
  type WebviewToExtensionMessage,
  isUserMessage,
  isSetMode,
  isNewChat,
  isCancelRequest,
  isRequestHistory,
  isApprovalResponse,
  isSkillAutocompleteRequest,
  isOpenSettingsRequest,
  isShowHelpRequest,
  isSetModelRequest,
  isFirstRunSelectRequest,
  isFirstRunDismissRequest,
  isAttachFileRequest,
  isOpenFilePickerRequest,
  isSwitchSessionRequest,
  isNewSessionRequest,
  isDeleteSessionRequest,
  isRenameSessionRequest,
  isOpenGeneratedFileRequest,
  isReloadMcpServerRequest,
  isMcpConfigSaveRequest,
  isRevertEditRequest,
  isAcceptAllEditsRequest,
  isRevertAllEditsRequest,
  isSetYoloModeRequest,
  isSetAutocompleteRequest,
  isOpenWorkflowRunRequest,
  isRerunWorkflowRequest,
  isRunMultiAgentRequest,
  isRunTeamRequest,
  isOpenConfigFileRequest,
  isRescanModelsRequest,
  isDetectLocalEndpointsRequest,
  isVerifyOnboardingProviderRequest,
  isCompleteOnboardingRequest,
  isResetToAutoRequest,
  isFetchMcpMarketplaceRequest,
  isMcpMarketplaceInstallRequest,
  isAcceptHunkAtLineRequest,
  isRejectHunkAtLineRequest,
  isFocusTeamAgentRequest,
  isRunInTerminalRequest,
  isOpenMemoryBankRequest,
  isMemoryDeleteRequest,
  isMemoryPinRequest,
  isMemoryAddRequest,
  isEditUserMessage,
  isRegenerateResponseRequest,
  isSaveSettingsRequest,
  isUpdateSettingRequest,
  isDiscoverModelsRequest,
  isCopyToClipboardRequest,
  isReloadProviderRequest,
  isForceApplyDiffRequest,
  isDismissConflictingDiffRequest,
  isOpenDiffEditorRequest,
} from "./messages";

function formatDiscoveredBytes(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  if (bytes >= 1e6) return `${(bytes / 1e6).toFixed(0)} MB`;
  return `${bytes} B`;
}

type OperationalPatch = Partial<{
  [K in keyof OperationalStatusSnapshot]: Partial<OperationalStatusSnapshot[K]>;
}>;

export interface WebviewMessageRouterHost {
  agent: AgentController;
  extensionUri: vscode.Uri;
  operationalStatus: OperationalStatusSnapshot;
  postMessage(msg: ExtensionToWebviewMessage): void;
  apiKeyResolver?: (providerId: string) => Promise<string | undefined>;
  apiKeySaver?: (providerId: string, apiKey: string) => Promise<void>;
  pendingAttachments: Array<{
    filename: string;
    content: string;
    mimeType: string;
    isImage: boolean;
    imageData?: string;
  }>;
  pendingApprovals: Map<string, (approved: boolean) => void>;
  editTracker: EditReviewTracker;
  editRecordsByPath: Map<string, EditRecord>;
  diffOverlayController:
    import("./diff-overlay-controller").DiffOverlayController | null;
  memoryBank?: import("../memory/memory-bank").MemoryBank;
  webviewReadyCallback?: () => void;
  handleUserMessage(text: string): Promise<void>;
  handleNewChat(): void;
  handleCancel(): void;
  handleSkillAutocompleteRequest(prefix: string): void;
  persistProviderSettings(
    providerId: string,
    model: string,
    baseUrl?: string,
  ): Promise<void>;
  updateOperationalStatus(patch: OperationalPatch): void;
  broadcastSettingsRegistry(
    overrides?: Record<string, string | boolean | number>,
  ): void;
  syncPermissionsToStatus(yoloOverride?: boolean): void;
  revertFileEdit(path: string, restoreContent: string): Promise<void>;
  resolveOverlayHunk(
    msg: {
      filePath: string;
      line: number;
      hunkIndex?: number;
      batchId?: string;
    },
    action: "accept" | "reject",
  ): Promise<void>;
  handleRunInTerminal(command: string, executionId: string): Promise<void>;
  broadcastMemoryBadge(): void;
}

export async function routeWebviewMessage(
  host: WebviewMessageRouterHost,
  msg: WebviewToExtensionMessage,
): Promise<void> {
  try {
    if (isUserMessage(msg)) {
      await host.handleUserMessage(msg.text);
    } else if (isEditUserMessage(msg)) {
      // Truncate history back to the edited turn and resubmit.
      const history = host.agent.getHistory();
      const idx = [...history]
        .reverse()
        .findIndex(
          (m) =>
            m.role === "user" &&
            (typeof m.content === "string"
              ? m.content
              : JSON.stringify(m.content)
            ).startsWith(msg.originalText),
        );
      if (idx !== -1) {
        const truncateAt = history.length - 1 - idx;
        host.agent.truncateHistory(truncateAt);
      }
      await host.handleUserMessage(msg.newText);
    } else if (isRegenerateResponseRequest(msg)) {
      // Truncate the last assistant turn and re-run the last user message.
      const history = host.agent.getHistory();
      // Find the last user message before any trailing assistant turns.
      let lastUserIdx = -1;
      for (let i = history.length - 1; i >= 0; i--) {
        if (history[i].role === "user") {
          lastUserIdx = i;
          break;
        }
      }
      if (lastUserIdx !== -1) {
        const lastUserMsg = history[lastUserIdx];
        const lastUserText =
          typeof lastUserMsg.content === "string"
            ? lastUserMsg.content
            : JSON.stringify(lastUserMsg.content);
        // Truncate back to just before the last user turn, then resubmit.
        host.agent.truncateHistory(lastUserIdx);
        await host.handleUserMessage(lastUserText);
      }
    } else if (isDiscoverModelsRequest(msg)) {
      try {
        const isOllama = msg.provider === "ollama";
        const endpoint = isOllama
          ? `${msg.baseUrl.replace(/\/$/, "")}/api/tags`
          : `${msg.baseUrl.replace(/\/$/, "")}/v1/models`;
        // Key-required endpoints (MLX/OpenAI-compatible, vLLM) return 401
        // without a Bearer key — attach the provider's stored key so the
        // probe returns models instead of "0 models found" (#123).
        const headers: Record<string, string> = {};
        if (!isOllama && host.apiKeyResolver) {
          const key = await host.apiKeyResolver(msg.provider);
          if (key) headers.Authorization = `Bearer ${key}`;
        }
        const resp = await fetch(endpoint, {
          signal: AbortSignal.timeout(5000),
          headers,
        });
        if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
        const body = (await resp.json()) as Record<string, unknown>;
        let models: Array<{ name: string; size?: string }>;
        if (isOllama) {
          const items =
            (body.models as Array<{ name: string; size?: number }>) || [];
          models = items.map((m) => ({
            name: m.name,
            size: m.size ? formatDiscoveredBytes(m.size) : undefined,
          }));
        } else {
          const items = (body.data as Array<{ id: string }>) || [];
          models = items.map((m) => ({ name: m.id }));
        }
        host.postMessage({ type: "discoveredModels", models });
      } catch (err) {
        host.postMessage({
          type: "discoveredModels",
          models: [],
          error: err instanceof Error ? err.message : "Connection failed",
        });
      }
    } else if (isSaveSettingsRequest(msg)) {
      // Persist provider/model/baseUrl into .champ/config.yaml (the YAML-only
      // config source since #118), then reload. The legacy champ.* VS Code
      // settings were removed from package.json, so writing them here throws
      // "not a registered configuration" (#123).
      try {
        await host.persistProviderSettings(
          msg.provider,
          msg.model,
          msg.baseUrl,
        );
        await vscode.commands.executeCommand("champ.reloadProvider");
      } catch (err) {
        // A malformed config must not be replaced by generated YAML (#179).
        void vscode.window.showErrorMessage(
          `Champ: cannot save config: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    } else if (isUpdateSettingRequest(msg)) {
      try {
        const value = await persistRegistrySettingBridge(msg.key, msg.value);
        const restartRequired = Boolean(
          getSettingDefinition(msg.key)?.restartRequired,
        );
        host.postMessage({
          type: "settingUpdateResult",
          key: msg.key,
          success: true,
          value,
          restartRequired,
        });
        host.broadcastSettingsRegistry({
          ...collectRegistrySettingValues(host.operationalStatus),
          [msg.key]: value,
        });
      } catch (err) {
        const error = err instanceof Error ? err.message : String(err);
        host.postMessage({
          type: "settingUpdateResult",
          key: msg.key,
          success: false,
          error,
        });
      }
    } else if (isCopyToClipboardRequest(msg)) {
      // navigator.clipboard is blocked in VS Code webviews — route through extension host
      void vscode.env.clipboard.writeText(msg.text);
    } else if (isNewChat(msg)) {
      host.handleNewChat();
    } else if (isCancelRequest(msg)) {
      host.handleCancel();
    } else if (isSetMode(msg)) {
      // Push the mode through to the agent so it picks the right
      // tool restrictions and system prompt on the next turn.
      host.agent.setMode(msg.mode);
      host.postMessage({ type: "modeChanged", mode: msg.mode });
    } else if (isRequestHistory(msg)) {
      host.postMessage(createConversationHistory(host.agent.getHistory()));
      host.syncPermissionsToStatus();
      host.postMessage(createOperationalStatus(host.operationalStatus));
      host.broadcastSettingsRegistry();
      // The webview just resolved — re-broadcast all state so it
      // picks up provider status, session list, etc. that were
      // sent before the webview was ready.
      host.webviewReadyCallback?.();
    } else if (isApprovalResponse(msg)) {
      const resolve = host.pendingApprovals.get(msg.id);
      if (resolve) {
        host.pendingApprovals.delete(msg.id);
        resolve(msg.approved);
      }
    } else if (isSkillAutocompleteRequest(msg)) {
      host.handleSkillAutocompleteRequest(msg.prefix);
    } else if (isOpenSettingsRequest(msg)) {
      // The gear icon in the chat header. Opens .champ/config.yaml (creating
      // it if needed) — that's the primary config surface. Falls back to
      // VS Code settings if no workspace is open (generateConfig handles it).
      void vscode.commands.executeCommand("champ.generateConfig");
    } else if (isSetYoloModeRequest(msg)) {
      void vscode.workspace
        .getConfiguration("champ")
        .update("yoloMode", msg.enabled, vscode.ConfigurationTarget.Global);
      host.syncPermissionsToStatus(msg.enabled);
    } else if (isSetAutocompleteRequest(msg)) {
      void vscode.workspace
        .getConfiguration("champ")
        .update(
          "autocomplete.enabled",
          msg.enabled,
          vscode.ConfigurationTarget.Global,
        );
    } else if (isShowHelpRequest(msg)) {
      // The `?` icon in the chat header. Opens docs/USER_GUIDE.md
      // as an editor tab via a dedicated extension command.
      void vscode.commands.executeCommand("champ.showHelp");
    } else if (isSetModelRequest(msg)) {
      // The model dropdown in the bottom bar. Routes to a command
      // that surgically rewrites the active YAML config's
      // top-level `provider:` line. The file watcher then triggers
      // a fresh loadProvider().
      void vscode.commands.executeCommand(
        "champ.setActiveModel",
        msg.providerName,
        ...(msg.modelName !== undefined ? [msg.modelName] : []),
      );
    } else if (isFirstRunSelectRequest(msg)) {
      // The user picked a starter config template from the
      // onboarding panel. The extension command writes the template
      // to disk and opens it in an editor.
      void vscode.commands.executeCommand(
        "champ.firstRunSelect",
        msg.templateId,
      );
    } else if (isFirstRunDismissRequest(msg)) {
      // The user dismissed the onboarding panel without picking a
      // template. The extension command sets a globalState flag so
      // it doesn't reappear.
      void vscode.commands.executeCommand("champ.firstRunDismiss");
    } else if (isDetectLocalEndpointsRequest(msg)) {
      const endpoints = await detectKnownLocalEndpoints({
        fetch: globalThis.fetch,
        now: () => new Date().toISOString(),
      });
      host.postMessage({ type: "onboardingLocalDetected", endpoints });
    } else if (isVerifyOnboardingProviderRequest(msg)) {
      const resolvedKey =
        msg.apiKey?.trim() ||
        (host.apiKeyResolver
          ? await host.apiKeyResolver(msg.provider)
          : undefined);
      const result = await verifyProviderConnection(
        {
          provider: msg.provider,
          baseUrl: msg.baseUrl,
          apiKey: resolvedKey,
          model: msg.model,
          runToolProbe: msg.runToolProbe,
        },
        { fetch: globalThis.fetch, now: () => new Date().toISOString() },
      );
      host.postMessage({
        type: "onboardingVerification",
        verification: result.verification,
        models: result.models,
      });
    } else if (isCompleteOnboardingRequest(msg)) {
      try {
        if (msg.apiKey?.trim() && host.apiKeySaver) {
          await host.apiKeySaver(msg.provider, msg.apiKey.trim());
        }
        await host.persistProviderSettings(
          msg.provider,
          msg.model,
          msg.baseUrl,
        );
        if (msg.permissionProfile) {
          const workspaceRoot =
            vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
          const targetDir = workspaceRoot
            ? path.join(workspaceRoot, ".champ")
            : path.join(os.homedir(), ".champ");
          const cfgPath = path.join(targetDir, "config.yaml");
          const cfgUri = vscode.Uri.file(cfgPath);
          let prev: string | null = null;
          try {
            prev = new TextDecoder().decode(
              await vscode.workspace.fs.readFile(cfgUri),
            );
          } catch {
            prev = null;
          }
          const nextYaml = upsertConfigValueInYaml(
            prev,
            "agent.permissionProfile",
            msg.permissionProfile,
          );
          await vscode.workspace.fs.createDirectory(vscode.Uri.file(targetDir));
          await vscode.workspace.fs.writeFile(
            cfgUri,
            new TextEncoder().encode(nextYaml),
          );
          host.updateOperationalStatus({
            permissions: {
              profile: msg.permissionProfile,
              yoloMode: msg.permissionProfile === "autonomous",
            },
          });
        }
        await vscode.commands.executeCommand("champ.firstRunDismiss");
        await vscode.commands.executeCommand("champ.reloadProvider");
        if (msg.enableIndexing) {
          void vscode.commands.executeCommand("champ.indexWorkspace");
        }
      } catch (err) {
        void vscode.window.showErrorMessage(
          `Champ: cannot complete onboarding: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    } else if (isAttachFileRequest(msg)) {
      // Decode the base64 content and store it until the next
      // user message is sent. The enrichment happens in
      // handleUserMessage → enrichWithAttachments.
      const isImage = /^image\/(png|jpe?g|gif|webp)$/i.test(msg.mimeType ?? "");
      if (isImage) {
        host.pendingAttachments.push({
          filename: msg.filename,
          content: "",
          mimeType: msg.mimeType,
          isImage: true,
          imageData: msg.contentBase64,
        });
      } else {
        try {
          const content = Buffer.from(msg.contentBase64, "base64").toString(
            "utf-8",
          );
          host.pendingAttachments.push({
            filename: msg.filename,
            content,
            mimeType: msg.mimeType ?? "text/plain",
            isImage: false,
          });
        } catch {
          host.postMessage(
            createError(`Failed to decode attached file: ${msg.filename}`),
          );
        }
      }
    } else if (isOpenFilePickerRequest(msg)) {
      // VS Code webview CSP blocks native <input type="file">.
      // Use VS Code's showOpenDialog and read the files ourselves.
      void (async () => {
        const uris = await vscode.window.showOpenDialog({
          canSelectMany: true,
          openLabel: "Attach",
        });
        if (!uris || uris.length === 0) return;
        for (const uri of uris) {
          try {
            const data = await vscode.workspace.fs.readFile(uri);
            const filename = uri.path.split("/").pop() ?? "file";
            const ext = filename.split(".").pop()?.toLowerCase() ?? "";
            const imageMimeMap: Record<string, string> = {
              png: "image/png",
              jpg: "image/jpeg",
              jpeg: "image/jpeg",
              gif: "image/gif",
              webp: "image/webp",
            };
            const mimeType = imageMimeMap[ext] ?? "text/plain";
            const isImage = ext in imageMimeMap;
            if (isImage) {
              const imageData = Buffer.from(data).toString("base64");
              host.pendingAttachments.push({
                filename,
                content: "",
                mimeType,
                isImage: true,
                imageData,
              });
            } else {
              const content = new TextDecoder().decode(data);
              host.pendingAttachments.push({
                filename,
                content,
                mimeType,
                isImage: false,
              });
            }
            // Tell webview to show the chip.
            host.postMessage({
              type: "attachFileAdded" as never,
              filename,
            } as never);
          } catch {
            host.postMessage(createError(`Failed to read: ${uri.fsPath}`));
          }
        }
      })();
    } else if (isSwitchSessionRequest(msg)) {
      void vscode.commands.executeCommand("champ.switchSession", msg.sessionId);
    } else if (isNewSessionRequest(msg)) {
      void vscode.commands.executeCommand("champ.newSession", msg.label);
    } else if (isDeleteSessionRequest(msg)) {
      void vscode.commands.executeCommand("champ.deleteSession", msg.sessionId);
    } else if (isRenameSessionRequest(msg)) {
      void vscode.commands.executeCommand(
        "champ.renameSession",
        msg.sessionId,
        msg.newLabel,
      );
    } else if (isReloadMcpServerRequest(msg)) {
      void vscode.commands.executeCommand(
        "champ.reloadMcpServer",
        msg.serverName,
      );
    } else if (isReloadProviderRequest(msg)) {
      void vscode.commands.executeCommand("champ.reloadProvider");
    } else if (isMcpConfigSaveRequest(msg)) {
      void vscode.commands.executeCommand(
        "champ.saveMcpConfig",
        msg.server,
        msg.action,
      );
    } else if (isOpenWorkflowRunRequest(msg)) {
      void vscode.commands.executeCommand("champ.openWorkflowRun", msg.runId);
    } else if (isRerunWorkflowRequest(msg)) {
      void vscode.commands.executeCommand("champ.rerunWorkflow", msg.runId);
    } else if (isRunMultiAgentRequest(msg)) {
      void vscode.commands.executeCommand("champ.runMultiAgent");
    } else if (isRunTeamRequest(msg)) {
      void vscode.commands.executeCommand("champ.runTeam");
    } else if (isOpenConfigFileRequest(msg)) {
      void vscode.commands.executeCommand("champ.generateConfig");
    } else if (isRescanModelsRequest(msg)) {
      void vscode.commands.executeCommand("champ.rescanModels");
    } else if (isResetToAutoRequest(msg)) {
      void vscode.commands.executeCommand("champ.resetToAuto");
    } else if (isOpenGeneratedFileRequest(msg)) {
      const raw = msg.filePath;
      const workspaceRoot =
        vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? "";
      // Resolve relative paths against the workspace root.
      const resolved = path.isAbsolute(raw)
        ? raw
        : path.join(workspaceRoot, raw);
      // Prevent path traversal — only open files inside the workspace.
      const rootWithSep = workspaceRoot.endsWith(path.sep)
        ? workspaceRoot
        : workspaceRoot + path.sep;
      if (
        workspaceRoot &&
        resolved !== workspaceRoot &&
        !resolved.startsWith(rootWithSep)
      ) {
        void vscode.window.showErrorMessage(
          `Champ: cannot open file outside workspace: ${raw}`,
        );
        return;
      }
      const fileUri = vscode.Uri.file(resolved);
      void vscode.workspace.openTextDocument(fileUri).then((doc) => {
        void vscode.window.showTextDocument(doc, {
          viewColumn: vscode.ViewColumn.Beside,
          preview: true,
        });
        // Open side-by-side markdown preview for .md files.
        if (resolved.endsWith(".md")) {
          void vscode.commands.executeCommand(
            "markdown.showPreviewToSide",
            fileUri,
          );
        }
      });
    } else if (isRevertEditRequest(msg)) {
      void host.revertFileEdit(msg.path, msg.restoreContent);
    } else if (isAcceptAllEditsRequest(msg)) {
      host.diffOverlayController?.clearAll();
      host.editTracker.reset();
      host.editRecordsByPath.clear();
    } else if (isRevertAllEditsRequest(msg)) {
      for (const edit of msg.edits) {
        await host.revertFileEdit(edit.path, edit.restoreContent);
      }
      host.diffOverlayController?.clearAll();
      host.editTracker.reset();
      host.editRecordsByPath.clear();
    } else if (isForceApplyDiffRequest(msg)) {
      await host.diffOverlayController?.forceApply(msg.filePath);
    } else if (isDismissConflictingDiffRequest(msg)) {
      host.diffOverlayController?.dismissDiff(msg.filePath);
      host.editRecordsByPath.delete(msg.filePath);
    } else if (isOpenDiffEditorRequest(msg)) {
      const workspaceRoot =
        vscode.workspace.workspaceFolders?.[0]?.uri.fsPath ?? "";
      const target = path.isAbsolute(msg.filePath)
        ? msg.filePath
        : path.join(workspaceRoot, msg.filePath);
      await host.diffOverlayController?.openDiffEditor(target);
    } else if (isFetchMcpMarketplaceRequest(msg)) {
      void (async () => {
        try {
          // Read the bundled manifest from the extension package.
          // This eliminates the supply chain risk of fetching from a remote
          // URL that could be compromised — no network call, no external trust.
          const manifestUri = vscode.Uri.joinPath(
            host.extensionUri,
            "marketplace",
            "mcp-manifest.json",
          );
          const bytes = await vscode.workspace.fs.readFile(manifestUri);
          const raw = JSON.parse(new TextDecoder().decode(bytes)) as unknown;
          const { McpMarketplaceClient } =
            await import("../marketplace/mcp-marketplace-client.js");
          const entries = Array.isArray(raw)
            ? (raw as unknown[]).filter((e) =>
                McpMarketplaceClient.isValidEntry(e),
              )
            : [];
          host.postMessage({ type: "mcpMarketplaceEntries", entries });
        } catch {
          host.postMessage({ type: "mcpMarketplaceEntries", entries: [] });
        }
      })();
    } else if (isMcpMarketplaceInstallRequest(msg)) {
      void vscode.commands.executeCommand("champ.browseMcpServers", msg.entry);
    } else if (isAcceptHunkAtLineRequest(msg)) {
      void host.resolveOverlayHunk(msg, "accept");
    } else if (isRejectHunkAtLineRequest(msg)) {
      void host.resolveOverlayHunk(msg, "reject");
    } else if (isFocusTeamAgentRequest(msg)) {
      // no-op for now
    } else if (isRunInTerminalRequest(msg)) {
      void host.handleRunInTerminal(msg.command, msg.executionId);
    } else if (isOpenMemoryBankRequest(msg)) {
      void vscode.commands.executeCommand("champ.openMemoryBank");
    } else if (isMemoryDeleteRequest(msg)) {
      void host.memoryBank
        ?.delete(msg.id)
        .then(() => host.broadcastMemoryBadge());
    } else if (isMemoryPinRequest(msg)) {
      const op = msg.pinned
        ? host.memoryBank?.pin(msg.id)
        : host.memoryBank?.unpin(msg.id);
      void op?.then(() => host.broadcastMemoryBadge());
    } else if (isMemoryAddRequest(msg)) {
      void host.memoryBank
        ?.addManual(msg.text)
        .then(() => host.broadcastMemoryBadge());
    }
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    host.postMessage(createError(message));
  }
}
