export type HookEvent = "PreToolUse" | "PostToolUse";

export interface HookDefinition {
  event: HookEvent;
  command: string;
  args?: string[];
}

export interface HooksFile {
  hooks: HookDefinition[];
}

export interface HookPayload {
  event: HookEvent;
  tool: string;
  args: Record<string, unknown>;
  workspaceRoot: string;
}

export interface HookRunResult {
  blocked?: string;
}
