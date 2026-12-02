// Browser-safe types mirroring src/ui/messages.ts and src/agent/team-definition.ts
// No vscode imports, no Node.js imports.

export type DiffResolutionStatus =
  | "pending"
  | "accepted"
  | "rejected"
  | "conflicting";

export interface EditSummary {
  path: string;
  oldContent: string;
  newContent: string;
  conflicting?: boolean;
  conflictReason?: string;
}

export interface EditSummaryMessage {
  type: "editSummary";
  /** Host-generated batch id used to scope hunk-level accept/reject state. */
  batchId?: string;
  edits: EditSummary[];
}

export interface DiffConflictMessage {
  type: "diffConflict";
  filePath: string;
  reason: string;
  detectedAt: string;
}

export type TeamAgentStatus =
  | "pending"
  | "running"
  | "done"
  | "failed"
  | "skipped"
  | "blocked"
  | "partial"
  | "budget_exhausted";

export interface TeamAgentRunState {
  id: string;
  name: string;
  status: TeamAgentStatus;
  output: string;
  startTime?: number;
  endTime?: number;
  tokenCount: number;
  costUsd?: number;
  model?: string;
  provider?: string;
  currentTool?: string;
  dependsOn?: string[];
  blockedReason?: string;
  skipReason?: string;
  validationWarnings: string[];
  retryCount: number;
}

export interface TeamRunState {
  runId: string;
  teamName: string;
  userRequest: string;
  status:
    | "running"
    | "paused"
    | "completed"
    | "failed"
    | "stopped"
    | "partial"
    | "budget_exhausted";
  agents: TeamAgentRunState[];
  sharedMemorySnapshot: Record<string, string>;
  startTime: number;
  endTime?: number;
  totalTokens: number;
  tokenBudget?: number;
  filesChanged: string[];
  mode: "auto" | "safe" | "supervised";
}

export interface McpMarketplaceEntry {
  name: string;
  description: string;
  author: string;
  url: string;
  transport: "stdio" | "sse";
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  baseUrl?: string;
  tags: string[];
}

export interface TeamRunSnapshotMessage {
  type: "teamRunSnapshot";
  state: TeamRunState;
}

export interface McpMarketplaceEntriesMessage {
  type: "mcpMarketplaceEntries";
  entries: McpMarketplaceEntry[];
}

export interface McpMarketplaceInstallCompleteMessage {
  type: "mcpMarketplaceInstallComplete";
  name: string;
  success: boolean;
  errorMessage?: string;
}
