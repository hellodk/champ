/**
 * MR-2 helpers: feature flag, binary probe, RpcAgentAdapter lifecycle.
 */
import * as vscode from "vscode";
import { probeChampBinary, resolveChampBinary } from "./resolve-champ-binary";
import { ChampRpcProcess } from "./champ-rpc-process";
import { RpcAgentAdapter } from "../agent/rpc-agent-adapter";
import type { ChatAgentHost } from "../agent/chat-agent-host";
import type { ChatViewProvider } from "../ui/chat-view-provider";
import type { AgentController } from "../agent/agent-controller";
import type { LLMMessage } from "../providers/types";
import {
  parseOptionalPermissionProfile,
  type PermissionProfile,
} from "../policy/profiles";

let rustChatAgent: RpcAgentAdapter | undefined;

export function getRustChatAgent(): RpcAgentAdapter | undefined {
  return rustChatAgent;
}

export function setRustChatAgent(agent: RpcAgentAdapter | undefined): void {
  rustChatAgent = agent;
}

/** Copy the active RPC transcript into the TS session controller for persistence. */
export function mirrorRustHistoryToController(
  controller: AgentController,
): void {
  if (!rustChatAgent) return;
  controller.setHistory(rustChatAgent.getHistory());
}

export async function activateRustExtensionSession(
  sessionId: string,
  controller: AgentController,
): Promise<LLMMessage[]> {
  if (!rustChatAgent) return controller.getHistory();
  const history = await rustChatAgent.activateExtensionSession(
    sessionId,
    controller.getHistory(),
  );
  controller.setHistory(history);
  return history;
}

export function chatHistoryForUi(
  controllerHistory: LLMMessage[],
): LLMMessage[] {
  if (isExperimentalRustAgentEnabled() && rustChatAgent) {
    return rustChatAgent.getHistory();
  }
  return controllerHistory;
}

export function assignChatTurnAgent(
  provider: ChatViewProvider | undefined,
  agent: ChatAgentHost,
): void {
  if (isExperimentalRustAgentEnabled()) return;
  provider?.setAgent(agent);
}

export function isExperimentalRustAgentEnabled(): boolean {
  return (
    vscode.workspace
      .getConfiguration("champ")
      .get<boolean>("experimental.rustAgent") ?? false
  );
}

function permissionProfileFlag(profile: PermissionProfile | undefined): string {
  if (profile === "read-only") return "read-only";
  if (profile === "autonomous") return "autonomous";
  return "supervised";
}

export async function createRustChatAgentIfEnabled(
  extensionUri: vscode.Uri,
  workspaceRoot: string,
): Promise<{
  agent?: ChatAgentHost;
  process?: ChampRpcProcess;
  error?: string;
}> {
  if (!isExperimentalRustAgentEnabled()) return {};

  const binary = resolveChampBinary(extensionUri.fsPath);
  if (!binary) {
    return {
      error:
        "champ.experimental.rustAgent is on but no native champ binary was found (reinstall the VSIX, set CHAMP_BIN, or build cli-rs/target/release/champ).",
    };
  }

  const probe = await probeChampBinary(binary);
  if (!probe.ok) {
    return {
      error: `Native champ failed health check: ${probe.error ?? "unknown"}`,
    };
  }

  const permissionProfile = parseOptionalPermissionProfile(
    vscode.workspace.getConfiguration("champ").get("permissionProfile"),
    "champ.permissionProfile",
  );

  const rpc = new ChampRpcProcess({
    binary,
    workspaceRoot,
    permissionProfile: permissionProfileFlag(permissionProfile),
    trustWorkspace: vscode.workspace.isTrusted,
  });

  try {
    await rpc.connect();
  } catch (err) {
    rpc.dispose();
    const message = err instanceof Error ? err.message : String(err);
    return { error: `champ --rpc failed to start: ${message}` };
  }

  const agent = new RpcAgentAdapter(rpc);
  await agent.syncFromRpc();
  setRustChatAgent(agent);
  return { agent, process: rpc };
}
