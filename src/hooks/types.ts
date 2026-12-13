export type HookEvent =
  | "PreToolUse"
  | "PostToolUse"
  | "SessionStart"
  | "UserPromptSubmit"
  | "Stop";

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
  /** Present on PostToolUse hooks. */
  output?: string;
  /** Present on PostToolUse hooks. */
  success?: boolean;
}

export interface HookRunResult {
  blocked?: string;
  /** Optional context appended to tool output or prompt. */
  additionalContext?: string;
  /** Optional argument patches returned by PreToolUse hook JSON stdout. */
  updatedArgs?: Record<string, unknown>;
}
