/**
 * Settings registry bridge for the sidebar webview (#336 / W-WV W.2).
 * YAML persistence and value collection — kept out of ChatViewProvider routing.
 */
import * as vscode from "vscode";
import * as path from "path";
import * as os from "os";
import * as nodeFs from "node:fs";
import {
  upsertConfigValueInYaml,
  readConfigValueFromYaml,
} from "../config/yaml-writer";
import {
  getSettingDefinition,
  validateSettingInput,
  SETTINGS_REGISTRY,
} from "../config/settings-registry";
import type { OperationalStatusSnapshot } from "../observability/operational-status";

export async function persistRegistrySetting(
  key: string,
  rawValue: string,
): Promise<string | boolean | number> {
  const definition = getSettingDefinition(key);
  if (!definition) throw new Error(`Unknown setting: ${key}`);
  if (definition.sensitive)
    throw new Error(
      "Sensitive settings must be changed through the credential flow",
    );
  if (definition.store !== "config.yaml")
    throw new Error(
      "Provider registry values must be changed through the Provider & Model flow",
    );
  if (definition.scope === "session")
    throw new Error("Session-scoped settings use their dedicated control");
  const validation = validateSettingInput(definition, rawValue);
  if (validation) throw new Error(validation);
  const value: string | boolean | number =
    definition.type === "boolean"
      ? rawValue === "true"
      : definition.type === "number"
        ? Number(rawValue)
        : rawValue;
  const workspace =
    definition.scope === "workspace"
      ? vscode.workspace.workspaceFolders?.[0]?.uri.fsPath
      : undefined;
  if (definition.scope === "workspace" && !workspace)
    throw new Error("Open a workspace to edit this setting");
  const directory = workspace
    ? path.join(workspace, ".champ")
    : path.join(os.homedir(), ".champ");
  const filePath = path.join(directory, "config.yaml");
  const fileUri = vscode.Uri.file(filePath);
  let previousText: string | null = null;
  try {
    previousText = new TextDecoder().decode(
      await vscode.workspace.fs.readFile(fileUri),
    );
  } catch {
    previousText = null;
  }
  const updated = upsertConfigValueInYaml(previousText, key, value);
  await vscode.workspace.fs.createDirectory(vscode.Uri.file(directory));
  await vscode.workspace.fs.writeFile(
    fileUri,
    new TextEncoder().encode(updated),
  );
  return value;
}

export function collectCurrentSettingValues(
  operationalStatus: OperationalStatusSnapshot,
): Record<string, string | boolean | number> {
  const values: Record<string, string | boolean | number> = {};
  const globalPath = path.join(os.homedir(), ".champ", "config.yaml");
  let globalText: string | null = null;
  try {
    globalText = nodeFs.readFileSync(globalPath, "utf-8");
  } catch {
    globalText = null;
  }
  let workspaceText: string | null = null;
  const workspaceRoot = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  if (workspaceRoot) {
    try {
      workspaceText = nodeFs.readFileSync(
        path.join(workspaceRoot, ".champ", "config.yaml"),
        "utf-8",
      );
    } catch {
      workspaceText = null;
    }
  }
  for (const definition of SETTINGS_REGISTRY) {
    if (
      definition.store !== "config.yaml" ||
      definition.sensitive ||
      definition.scope === "session"
    )
      continue;
    const globalValue = readConfigValueFromYaml(globalText, definition.key);
    const workspaceValue =
      definition.scope === "workspace"
        ? readConfigValueFromYaml(workspaceText, definition.key)
        : undefined;
    const candidate =
      workspaceValue !== undefined ? workspaceValue : globalValue;
    if (
      typeof candidate === "string" ||
      typeof candidate === "boolean" ||
      typeof candidate === "number"
    )
      values[definition.key] = candidate;
  }
  const provider = operationalStatus.provider;
  if (provider?.name) values.provider = provider.name;
  const model = operationalStatus.model;
  if (model?.id) values["provider.model"] = model.id;
  const perm = operationalStatus.permissions;
  if (perm?.profile) values["agent.permissionProfile"] = perm.profile;
  try {
    const cfg = vscode.workspace.getConfiguration("champ");
    const yolo = cfg?.get?.<boolean>("yoloMode");
    if (typeof yolo === "boolean") values["agent.yoloMode"] = yolo;
    const ac = cfg?.get?.<boolean>("autocomplete.enabled");
    if (typeof ac === "boolean") values["autocomplete.enabled"] = ac;
  } catch {
    // Ignore in minimal test environments where workspace config is stubbed.
  }
  return values;
}
