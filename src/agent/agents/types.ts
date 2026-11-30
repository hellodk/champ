/**
 * Multi-agent system type contracts.
 *
 * Each specialized agent (Planner, Code, Reviewer, Validator, Context,
 * File) implements the Agent interface. The orchestrator passes a
 * SharedMemory instance between them so downstream agents can see the
 * structured outputs of earlier agents.
 */

/**
 * Input passed to every agent execution.
 */
export interface AgentInput {
  /** The original user request that triggered the workflow. */
  userRequest: string;
  /** Optional pre-gathered context (file chunks, uploaded files, etc.). */
  context: ContextChunk[];
}

/**
 * A chunk of code or text used as input context for an agent.
 */
export interface ContextChunk {
  filePath: string;
  text: string;
  startLine: number;
  endLine: number;
  symbolName?: string;
}

/**
 * A single step in a structured execution plan produced by the PlannerAgent.
 */
export interface PlanStep {
  step: number;
  description: string;
  targetFiles: string[];
  actionType?: "read" | "write" | "search" | "run" | "test";
}

export interface Plan {
  steps: PlanStep[];
}

/**
 * A single file edit produced by the CodeAgent.
 */
export interface Diff {
  filePath: string;
  oldContent: string;
  newContent: string;
}

/**
 * A single review issue identified by the ReviewerAgent.
 */
export interface ReviewIssue {
  severity: "error" | "warning" | "info";
  description: string;
  file: string;
  line?: number;
}

/**
 * Output returned by every agent execution. Specialized agents populate
 * the fields relevant to their role; other fields remain undefined.
 */
export interface AgentOutput {
  /** Whether the agent succeeded. Retry logic keys off this flag. */
  success: boolean;
  /** Human-readable summary of what the agent did. */
  output: string;
  /** Error message if the agent failed. */
  error?: string;
  /** Additive outcome classification propagated from tools. */
  status?: "success" | "partial" | "failed" | "cancelled";
  /** Count of tool executions that returned failure. */
  toolFailures?: number;

  // Role-specific fields:

  /** Populated by PlannerAgent. */
  plan?: Plan | PlanStep[];
  /** Populated by ContextAgent. */
  chunks?: ContextChunk[];
  /** Populated by CodeAgent. */
  diffs?: Diff[];
  /** Populated by ReviewerAgent. */
  approved?: boolean;
  feedback?: string;
  issues?: ReviewIssue[];
  /** Populated by ValidatorAgent. */
  passed?: boolean;
}

/**
 * A single message passed between agents via SharedMemory.
 */
export interface AgentMessage {
  from: string;
  to: string;
  content: Record<string, unknown>;
  timestamp: number;
}

/**
 * Shared memory accessible to all agents in a workflow.
 */
/** Outcome of waiting for a channel value. */
export interface SubscribeResult {
  status: "ok" | "timeout" | "aborted";
  /** Present only for status "ok"; a published null is still status "ok". */
  value?: unknown;
}

export interface SharedMemory {
  /** @deprecated Use setTyped/getTyped for known keys. */
  set(key: string, value: unknown): void;
  /** @deprecated Use setTyped/getTyped for known keys. */
  get(key: string): unknown;
  /** Type-safe set — enforces value type at compile time for known keys. */
  setTyped<K extends keyof import("../shared-memory").MemorySchema>(
    key: K,
    value: import("../shared-memory").MemorySchema[K],
  ): void;
  /** Type-safe get — returns typed value or undefined. */
  getTyped<K extends keyof import("../shared-memory").MemorySchema>(
    key: K,
  ): import("../shared-memory").MemorySchema[K] | undefined;
  /** Check if a key exists. */
  has(key: string): boolean;
  /** List all stored keys. */
  keys(): string[];

  /** Record an agent's output. Later agents can read this via getOutput. */
  setOutput(agentName: string, output: AgentOutput): void;
  /** Retrieve an agent's output. */
  getOutput(agentName: string): AgentOutput | undefined;

  /** Send a message from one agent to another. */
  sendMessage(from: string, to: string, content: Record<string, unknown>): void;
  /** Retrieve all messages addressed to the given agent. */
  getMessages(agentName: string): AgentMessage[];

  /** Clear all state. Called at the start of a new workflow. */
  reset(): void;

  /** Publish data to a named channel. */
  publish(channel: string, data: unknown): void;
  /** Returns true if data has been published to the given channel. */
  hasChannel(channel: string): boolean;
  /**
   * Wait up to timeoutMs for data to arrive on channel. The returned status
   * distinguishes a published value (including a published null) from a
   * timeout or an aborted wait.
   */
  subscribe(
    channel: string,
    timeoutMs: number,
    signal?: AbortSignal,
  ): Promise<SubscribeResult>;
}

/**
 * Optional stable identity for an agent. Agents that declare an identity
 * can be tracked by the AgentRegistry and are addressable in future
 * agent-to-agent protocols.
 */
export interface AgentIdentity {
  /** Stable unique identifier, e.g. "built-in:planner" or "custom:security-auditor". */
  id: string;
  /** Semantic version string, e.g. "1.0.0". */
  version?: string;
  /** Declared capabilities used for routing and access control. */
  capabilities: Array<
    "read" | "write" | "execute" | "llm" | "search" | "review"
  >;
  /** Whether this agent is trusted to perform destructive operations. Defaults to false. */
  trusted?: boolean;
}

/**
 * Interface implemented by all specialized agents.
 */
export interface Agent {
  /** Unique agent name (e.g., "planner", "code"). */
  name: string;
  /** Human-readable role description (used in system prompts). */
  role: string;
  /** Optional stable identity for registry lookup and A2A routing. */
  identity?: AgentIdentity;
  /**
   * Execute the agent. Must read any upstream agent outputs from `memory`
   * and write its own output via memory.setOutput() (or return it).
   */
  execute(input: AgentInput, memory: SharedMemory): Promise<AgentOutput>;
}
