/**
 * TeamRunner: orchestrates agent team execution.
 *
 * Execution model:
 *   1. Compute parallel groups from dependency DAG (Kahn's BFS)
 *   2. For each group: run eligible agents in parallel (capped by maxParallel)
 *   3. Evaluate conditions — skip agents where condition is false
 *   4. After each agent: check BLOCKED state, file existence validation
 *   5. Emit TeamRunState snapshots after every state change
 *   6. Handle abort signal for clean stop
 */
import * as fs from "fs/promises";
import * as path from "path";
import { createHash, randomUUID } from "crypto";
import { ConditionEvaluator } from "./condition-evaluator";
import { SharedMemory } from "./shared-memory";
import {
  TeamAgent,
  type SpawnRequest,
  type TeamExecutionContext,
  type TeamTokenBudget,
} from "./team-agent";
import { validateAgentRole } from "./team-roles";
import { assertSafeTeamId, VALID_TEAM_TOOLS } from "./team-loader";
import type {
  TeamDefinition,
  TeamAgentDefinition,
  TeamExecutionConfig,
  TeamDefaults,
  TeamRunState,
  TeamAgentRunState,
  TeamAgentStatus,
} from "./team-definition";
import type { LLMProvider } from "../providers/types";
import { ToolRegistry } from "../tools/registry";
import type { TeamRunStore } from "../ui/team-run-store";
import { quoteCost } from "../config/budget";
import {
  DEFAULT_PERMISSION_PROFILE,
  strictestPermissionProfile,
} from "../policy/profiles";
import {
  OwnershipRegistry,
  WorktreeManager,
  type WorktreeHandle,
} from "./delegation/safety";
import { StagedEdits } from "./staged-edits";
import { MUTATING_TEAM_TOOLS } from "../cli/team-ownership";

export type TeamRunEvent =
  | { type: "state_update"; state: TeamRunState }
  | { type: "agent_stream"; agentId: string; chunk: string }
  | { type: "blocked"; agentId: string; reason: string }
  | { type: "complete"; state: TeamRunState }
  | { type: "error"; message: string; state: TeamRunState }
  | { type: "budget_warning"; usedTokens: number; budgetTokens: number };

/** Controls pause/resume of a team run between execution groups. */
export interface PauseSignal {
  /** True when a pause has been requested externally. */
  readonly isPaused: boolean;
  /** Resolves when the consumer calls resume (sets isPaused back to false). */
  waitForResume(): Promise<void>;
  /** External caller sets this to indicate a pause is desired. */
  requestPause(): void;
}

/** Fields required before a model-supplied SPAWN request may enter the graph. */
function isValidSpawnRequest(value: unknown): value is SpawnRequest {
  if (typeof value !== "object" || value === null) return false;
  const request = value as Partial<SpawnRequest>;
  return (
    typeof request.id === "string" &&
    /^[A-Za-z0-9_-]+$/.test(request.id) &&
    typeof request.name === "string" &&
    request.name.trim().length > 0 &&
    typeof request.role === "string" &&
    request.role.trim().length > 0 &&
    typeof request.systemPrompt === "string" &&
    request.systemPrompt.trim().length > 0 &&
    (request.dependsOn === undefined ||
      (Array.isArray(request.dependsOn) &&
        request.dependsOn.every((dep) => typeof dep === "string"))) &&
    (request.tools === undefined ||
      (Array.isArray(request.tools) &&
        request.tools.every((tool) => typeof tool === "string"))) &&
    (request.outputKey === undefined ||
      typeof request.outputKey === "string") &&
    (request.owns === undefined ||
      (Array.isArray(request.owns) &&
        request.owns.every((p) => typeof p === "string")))
  );
}

export interface TeamRunOptions {
  onEvent?: (event: TeamRunEvent) => void;
  abortSignal?: AbortSignal;
  workspaceRoot?: string;
  /** Called before each agent (supervised) or group (safe) to request user approval. Return false to skip/stop. */
  onApprovalRequired?: (agentName: string) => Promise<boolean>;
  teamRunStore?: TeamRunStore;
  /** Optional caller-supplied runId (e.g. from ChampServer). When provided
   *  the runner uses it so the caller can look up the run by the same ID. */
  runId?: string;
  /**
   * Called when an agent emits BLOCKED. Resolve with { action: "skip" } to
   * skip and continue, or { action: "retry", context?: string } to re-run
   * the agent with optional extra context. Defaults to skip if absent.
   */
  onBlocked?: (
    agentId: string,
    reason: string,
  ) => Promise<{ action: "skip" | "retry"; context?: string }>;
  /** Optional pause/resume signal checked between execution groups. */
  pauseSignal?: PauseSignal;
  /** Called when an agent's tool requests user approval. Only invoked when mode !== "auto". */
  requestApproval?: (
    description: string,
    agentId: string,
    preview?: { type: "diff" | "command"; content: string; label?: string },
  ) => Promise<boolean>;
  auditLog?: import("../observability/audit-log").AuditLog;
  /** Operator-set permission profile applied to every team agent's tools. */
  permissionProfile?: import("../policy/profiles").PermissionProfile;
  /** Tool-call iteration cap for team agents (CLI --max-iter). */
  maxIterations?: number;
  /** Shared execution-control context forwarded to every team agent's tools. */
  executionContext?: TeamExecutionContext;
  /** Opt-in isolated git worktree execution for agents (review-only diff, never auto-merged). */
  isolatedWorktree?: boolean;
  /** Optional injected WorktreeManager (defaults to `new WorktreeManager()`). */
  worktreeManager?: Pick<WorktreeManager, "create">;
}

interface CheckpointEnvelope {
  sequence: number;
  agentId: string;
  checksum: string;
  savedAt: string;
  snapshot: Record<string, unknown>;
}

interface CheckpointManifest {
  version: 1;
  nextSequence: number;
  entries: Array<{
    sequence: number;
    agentId: string;
    checksum: string;
    savedAt: string;
    file: string;
  }>;
}

/** Serialize manifest updates so parallel agents get distinct sequences. */
const checkpointLocks = new Map<string, Promise<unknown>>();
/** Serialize staged edit flushes per run so conflict checks are atomic. */
const flushLocks = new Map<string, Promise<unknown>>();

function withSerialLock<T>(
  locks: Map<string, Promise<unknown>>,
  key: string,
  fn: () => Promise<T>,
): Promise<T> {
  const previous = locks.get(key) ?? Promise.resolve();
  const run = previous.then(fn, fn);
  const stored: Promise<unknown> = run.then(
    (value) => {
      if (locks.get(key) === stored) locks.delete(key);
      return value;
    },
    (err) => {
      if (locks.get(key) === stored) locks.delete(key);
      throw err;
    },
  );
  locks.set(key, stored);
  return stored as Promise<T>;
}

function withCheckpointLock<T>(key: string, fn: () => Promise<T>): Promise<T> {
  return withSerialLock(checkpointLocks, key, fn);
}

function withFlushLock<T>(key: string, fn: () => Promise<T>): Promise<T> {
  return withSerialLock(flushLocks, key, fn);
}

const MUTATING_PATH_ARG_KEYS = [
  "filePath",
  "file_path",
  "path",
  "targetPath",
  "filename",
] as const;

function extractMutatingTargetPath(
  toolName: string,
  args: Record<string, unknown>,
  workspaceRoot: string,
): string | undefined {
  if (!MUTATING_TEAM_TOOLS.has(toolName)) return undefined;
  for (const key of MUTATING_PATH_ARG_KEYS) {
    const raw = args[key];
    if (typeof raw === "string" && raw.trim().length > 0) {
      const resolved = path.resolve(workspaceRoot, raw.trim());
      const rel = path.relative(workspaceRoot, resolved).replace(/\\/g, "/");
      if (rel && !rel.startsWith("..")) return rel;
      return resolved.replace(/\\/g, "/");
    }
  }
  return undefined;
}

function snapshotChecksum(snapshot: Record<string, unknown>): string {
  const canonical: Record<string, unknown> = {};
  for (const key of Object.keys(snapshot).sort()) {
    canonical[key] = snapshot[key];
  }
  return createHash("sha256").update(JSON.stringify(canonical)).digest("hex");
}

/** Write via a temp file in the same directory, then rename into place. */
async function atomicWriteJson(
  filePath: string,
  value: unknown,
): Promise<void> {
  const tmpPath = `${filePath}.${process.pid}.${randomUUID()}.tmp`;
  try {
    await fs.writeFile(tmpPath, JSON.stringify(value, null, 2), "utf-8");
    await fs.rename(tmpPath, filePath);
  } catch (err) {
    await fs.unlink(tmpPath).catch(() => {});
    throw err;
  }
}

async function readCheckpointManifest(
  dir: string,
): Promise<CheckpointManifest> {
  try {
    const parsed = JSON.parse(
      await fs.readFile(path.join(dir, "manifest.json"), "utf-8"),
    ) as Partial<CheckpointManifest>;
    if (
      parsed &&
      typeof parsed.nextSequence === "number" &&
      Array.isArray(parsed.entries)
    ) {
      return {
        version: 1,
        nextSequence: parsed.nextSequence,
        entries: parsed.entries,
      };
    }
  } catch {
    // No usable manifest yet — infer from any existing checkpoint files.
  }
  let highest = 0;
  try {
    for (const file of await fs.readdir(dir)) {
      if (!file.startsWith("checkpoint-") || !file.endsWith(".json")) continue;
      try {
        const parsed = JSON.parse(
          await fs.readFile(path.join(dir, file), "utf-8"),
        ) as Partial<CheckpointEnvelope>;
        if (typeof parsed?.sequence === "number") {
          highest = Math.max(highest, parsed.sequence);
        }
      } catch {
        // Ignore unreadable files here; resumeFromCheckpoint validates them.
      }
    }
  } catch {
    // Directory may not exist yet.
  }
  return { version: 1, nextSequence: highest + 1, entries: [] };
}

async function writeCheckpoint(
  workspaceRoot: string,
  runId: string,
  agentId: string,
  memory: SharedMemory,
): Promise<void> {
  assertSafeTeamId(runId, "run ID");
  assertSafeTeamId(agentId, "agent ID");
  const dir = path.join(workspaceRoot, ".champ", "team-runs", runId);
  const checkpointPath = path.join(dir, `checkpoint-${agentId}.json`);
  const resolvedDir = path.resolve(dir);
  const resolvedCheckpoint = path.resolve(checkpointPath);
  if (
    resolvedCheckpoint !==
    path.join(resolvedDir, path.basename(resolvedCheckpoint))
  ) {
    throw new Error(`Unsafe checkpoint path for agent "${agentId}"`);
  }
  const snapshot: Record<string, unknown> = {};
  for (const key of memory.keys()) {
    snapshot[key] = memory.get(key);
  }

  try {
    await withCheckpointLock(dir, async () => {
      await fs.mkdir(dir, { recursive: true });
      const manifest = await readCheckpointManifest(dir);
      const sequence = manifest.nextSequence;
      const savedAt = new Date().toISOString();
      const envelope: CheckpointEnvelope = {
        sequence,
        agentId,
        checksum: snapshotChecksum(snapshot),
        savedAt,
        snapshot,
      };
      const checkpointFile = path.basename(checkpointPath);
      await atomicWriteJson(checkpointPath, envelope);

      // The manifest is the per-run journal: newest entry per agent wins.
      manifest.entries = [
        ...manifest.entries.filter((entry) => entry.agentId !== agentId),
        {
          sequence,
          agentId,
          checksum: envelope.checksum,
          savedAt,
          file: checkpointFile,
        },
      ];
      manifest.nextSequence = sequence + 1;
      await atomicWriteJson(path.join(dir, "manifest.json"), manifest);
    });
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    throw new Error(
      `Failed to persist checkpoint for agent "${agentId}": ${message}`,
    );
  }
}

function hasCycle(agents: Required<TeamAgentDefinition>[]): boolean {
  const inDegree = new Map<string, number>();
  const adj = new Map<string, string[]>();
  for (const a of agents) {
    inDegree.set(a.id, 0);
    adj.set(a.id, []);
  }
  const knownIds = new Set(agents.map((a) => a.id));
  for (const a of agents) {
    for (const dep of a.dependsOn) {
      if (knownIds.has(dep)) {
        adj.get(dep)!.push(a.id);
        inDegree.set(a.id, (inDegree.get(a.id) ?? 0) + 1);
      }
    }
  }
  let frontier = [...inDegree.entries()]
    .filter(([, d]) => d === 0)
    .map(([id]) => id);
  let processed = 0;
  while (frontier.length > 0) {
    const next: string[] = [];
    for (const nodeId of frontier) {
      processed++;
      for (const neighborId of adj.get(nodeId) ?? []) {
        const newDeg = (inDegree.get(neighborId) ?? 0) - 1;
        inDegree.set(neighborId, newDeg);
        if (newDeg === 0) next.push(neighborId);
      }
    }
    frontier = next;
  }
  return processed < agents.length;
}

function toAgentDef(
  request: SpawnRequest,
  defaults: TeamDefaults,
  _executionConfig: TeamExecutionConfig,
): Required<TeamAgentDefinition> {
  return {
    id: request.id,
    name: request.name,
    role: request.role,
    agentRole: "specialist",
    systemPrompt: request.systemPrompt,
    dependsOn: request.dependsOn,
    condition: "",
    tools: request.tools,
    model: request.model ?? defaults.model ?? "",
    maxTokens: defaults.maxTokens ?? 4096,
    outputKey: request.outputKey,
    outputFormat: "text",
    selfCritique: false,
    selfCritiqueMinContextWindow: 32768,
    subscribes: [],
  };
}

export class TeamRunner {
  private evaluator = new ConditionEvaluator();

  /**
   * Compute BFS parallel execution groups from agent dependency graph.
   * Agents in the same group can run in parallel.
   * Returns groups in execution order (group[0] runs first).
   */
  computeExecutionGroups(
    agents: Required<TeamAgentDefinition>[],
  ): Required<TeamAgentDefinition>[][] {
    const inDegree = new Map<string, number>();
    const adj = new Map<string, string[]>();
    const byId = new Map<string, Required<TeamAgentDefinition>>();

    for (const a of agents) {
      inDegree.set(a.id, 0);
      adj.set(a.id, []);
      byId.set(a.id, a);
    }
    for (const a of agents) {
      for (const dep of a.dependsOn) {
        // Pending-only DAG rebuilds (after dynamic SPAWN) omit completed/terminal
        // agents from `agents`; skip resolved deps rather than crashing.
        const dependents = adj.get(dep);
        if (!dependents) continue;
        dependents.push(a.id);
        inDegree.set(a.id, (inDegree.get(a.id) ?? 0) + 1);
      }
    }

    const groups: Required<TeamAgentDefinition>[][] = [];
    let frontier = [...inDegree.entries()]
      .filter(([, d]) => d === 0)
      .map(([id]) => byId.get(id)!);

    while (frontier.length > 0) {
      groups.push(frontier);
      const nextFrontier: Required<TeamAgentDefinition>[] = [];
      for (const node of frontier) {
        for (const neighborId of adj.get(node.id) ?? []) {
          const newDeg = (inDegree.get(neighborId) ?? 0) - 1;
          inDegree.set(neighborId, newDeg);
          if (newDeg === 0) nextFrontier.push(byId.get(neighborId)!);
        }
      }
      frontier = nextFrontier;
    }
    return groups;
  }

  /** Returns true if the agent should be skipped based on its condition expression. */
  shouldSkipAgent(
    agent: Required<TeamAgentDefinition>,
    memSnapshot: Record<string, unknown>,
  ): boolean {
    if (!agent.condition) return false;
    return !this.evaluator.evaluate(agent.condition, memSnapshot);
  }

  /** Return agents that haven't completed yet (not in completedAgentIds). */
  getPendingAgents(
    agents: Required<TeamAgentDefinition>[],
    completedAgentIds: Set<string>,
  ): Required<TeamAgentDefinition>[] {
    return agents.filter((a) => !completedAgentIds.has(a.id));
  }

  /** Execute a team run with a pre-populated SharedMemory (used for resume). */
  async runWithMemory(
    team: TeamDefinition,
    userRequest: string,
    provider: LLMProvider,
    toolRegistry: ToolRegistry,
    memory: SharedMemory,
    options: TeamRunOptions = {},
  ): Promise<TeamRunState> {
    const runId = options.runId ?? `team-${Date.now().toString(36)}`;
    assertSafeTeamId(runId, "run ID");
    const workspaceRoot = options.workspaceRoot ?? process.cwd();
    if (
      !Number.isInteger(team.execution.maxParallel) ||
      team.execution.maxParallel < 1
    ) {
      throw new Error(
        `execution.maxParallel must be a positive integer, got ${String(team.execution.maxParallel)}`,
      );
    }
    // Store workspaceRoot in memory so ToolCallingLoop can access it
    memory.setTyped("__workspaceRoot", workspaceRoot);
    memory.setTyped("__userRequest", userRequest);
    memory.set("userRequest", userRequest);
    const startTime = Date.now();

    const defaultModel =
      team.defaults.model || provider.modelInfo().id || provider.config.model;
    const agentStates = new Map<string, TeamAgentRunState>(
      team.agents.map((a) => [
        a.id,
        {
          id: a.id,
          name: a.name,
          status: "pending" as TeamAgentStatus,
          output: "",
          tokenCount: 0,
          model: a.model || defaultModel,
          provider: provider.name,
          dependsOn: [...a.dependsOn],
          validationWarnings: validateAgentRole(a, team.agents),
          retryCount: 0,
        },
      ]),
    );

    const tokenBudgetLimit = team.execution.totalTokenBudget;
    const budgetActive =
      Number.isFinite(tokenBudgetLimit) && tokenBudgetLimit > 0;
    const budgetAbortController = new AbortController();
    let totalTokens = 0;
    let reservedTokens = 0;
    let inFlightCount = 0;
    const slotWaiters: Array<() => void> = [];
    const notifySlotWaiters = (): void => {
      while (slotWaiters.length > 0) {
        slotWaiters.shift()!();
      }
    };
    let budgetExhausted = false;

    const teamTokenBudget: TeamTokenBudget = {
      hasHeadroom: (): boolean =>
        !budgetActive || totalTokens < tokenBudgetLimit,
      recordUsage: (inputTokens: number, outputTokens: number): void => {
        totalTokens += (inputTokens ?? 0) + (outputTokens ?? 0);
        if (budgetActive && totalTokens >= tokenBudgetLimit) {
          budgetExhausted = true;
          budgetAbortController.abort();
        }
        notifySlotWaiters();
      },
      acquireSlot: async (
        estimatedInputTokens: number,
        abortSignal?: AbortSignal,
      ): Promise<(() => void) | null> => {
        while (true) {
          if (abortSignal?.aborted || options.abortSignal?.aborted) {
            return null;
          }
          if (
            budgetActive &&
            (budgetExhausted || totalTokens >= tokenBudgetLimit)
          ) {
            budgetExhausted = true;
            return null;
          }

          // Allow the first in-flight call whenever headroom remains so a small
          // budget does not deadlock before any spend is recorded; throttle
          // additional concurrent calls if combined prompt estimates exceed budget.
          const canStart =
            !budgetActive ||
            inFlightCount === 0 ||
            totalTokens + reservedTokens + estimatedInputTokens <=
              tokenBudgetLimit;

          if (canStart) {
            const reserveAmt = budgetActive
              ? Math.min(
                  Math.max(0, estimatedInputTokens),
                  Math.max(0, tokenBudgetLimit - totalTokens),
                )
              : 0;
            inFlightCount++;
            reservedTokens += reserveAmt;
            let released = false;
            return () => {
              if (released) return;
              released = true;
              inFlightCount = Math.max(0, inFlightCount - 1);
              reservedTokens = Math.max(0, reservedTokens - reserveAmt);
              notifySlotWaiters();
            };
          }

          await new Promise<void>((resolve) => {
            const onAbort = (): void => resolve();
            const wake = (): void => {
              abortSignal?.removeEventListener("abort", onAbort);
              resolve();
            };
            slotWaiters.push(wake);
            abortSignal?.addEventListener("abort", onAbort, { once: true });
          });
        }
      },
    };

    const allowedSpawnTools = new Set<string>(
      [
        ...team.agents.flatMap((a) => a.tools),
        ...(team.execution.allowedSpawnTools ?? []),
      ].filter((tool) => VALID_TEAM_TOOLS.has(tool)),
    );
    const filesChanged: string[] = [];
    const worktreeDiffs: Record<string, string> = {};
    const ownership = new OwnershipRegistry();
    const fileOwnership: Record<string, string[]> = {
      ...(team.fileOwnership ?? {}),
    };

    const buildState = (
      status: TeamRunState["status"] = "running",
    ): TeamRunState => {
      const snapshot: Record<string, string> = {};
      for (const key of memory.keys()) {
        const val = memory.get(key);
        const serialized =
          typeof val === "object" && val !== null
            ? JSON.stringify(val).slice(0, 300)
            : String(val ?? "").slice(0, 300);
        snapshot[key] = serialized;
      }
      return {
        runId,
        teamName: team.name,
        userRequest,
        status,
        agents: [...agentStates.values()],
        sharedMemorySnapshot: snapshot,
        startTime,
        endTime:
          status !== "running" && status !== "paused" ? Date.now() : undefined,
        totalTokens,
        tokenBudget: team.execution.totalTokenBudget,
        filesChanged,
        mode: team.execution.mode,
        ...(Object.keys(worktreeDiffs).length > 0 ? { worktreeDiffs } : {}),
      };
    };

    const emit = (status?: TeamRunState["status"]): TeamRunState => {
      const state = buildState(status);
      options.onEvent?.({ type: "state_update", state });
      // Persist state after every change (non-blocking, non-fatal)
      void options.teamRunStore?.save(state);
      return state;
    };

    let remainingGroups = this.computeExecutionGroups(team.agents);
    let spawnedCount = 0;
    let hasIncomplete = false;
    const completedIds = new Set<string>();
    // allAgents tracks both static and dynamically spawned agents for cycle detection
    const allAgents: Required<TeamAgentDefinition>[] = [...team.agents];
    emit("running");

    try {
      while (remainingGroups.length > 0) {
        if (options.abortSignal?.aborted) break;
        if (options.pauseSignal?.isPaused) {
          const pausedState = { ...buildState("paused"), pauseRequested: true };
          options.onEvent?.({ type: "state_update", state: pausedState });
          void options.teamRunStore?.save(pausedState);
          await options.pauseSignal.waitForResume();
        }
        const group = remainingGroups.shift()!;

        // Token budget: warn at 80%, soft-stop (skip remaining) at 100%
        const budget = team.execution.totalTokenBudget;
        if (budget && budget > 0) {
          const pct = totalTokens / budget;
          if (pct >= 1.0) {
            budgetExhausted = true;
            const skipReason = `token budget exhausted (${totalTokens.toLocaleString()}/${budget.toLocaleString()})`;
            for (const [, agState] of agentStates) {
              if (agState.status === "pending") {
                agState.status = "skipped";
                agState.skipReason = skipReason;
                agState.blockedReason = skipReason;
              }
            }
            break;
          }
          if (pct >= 0.8) {
            options.onEvent?.({
              type: "budget_warning",
              usedTokens: totalTokens,
              budgetTokens: budget,
            });
          }
        }

        // Build memory snapshot for condition evaluation
        const memSnapshot: Record<string, unknown> = {};
        for (const key of memory.keys()) memSnapshot[key] = memory.get(key);

        // Safe mode: pause before each group for approval
        if (team.execution.mode === "safe" && options.onApprovalRequired) {
          const groupNames = group
            .filter((a) => !this.shouldSkipAgent(a, memSnapshot))
            .map((a) => a.name)
            .join(", ");
          if (groupNames) {
            const approved = await options.onApprovalRequired(groupNames);
            if (!approved) {
              // User rejected — mark remaining pending agents as skipped and stop
              for (const [, state] of agentStates) {
                if (state.status === "pending") state.status = "skipped";
              }
              return emit("stopped");
            }
          }
        }

        // Split group into maxParallel-sized batches. The loader validates
        // this, but guard direct programmatic construction as well.
        const maxParallel = Math.max(1, team.execution.maxParallel);
        for (let i = 0; i < group.length; i += maxParallel) {
          if (options.abortSignal?.aborted) break;

          const batch = group.slice(i, i + maxParallel);

          await Promise.all(
            batch.map(async (agentDef) => {
              const agentState = agentStates.get(agentDef.id)!;

              const blockingDep = agentDef.dependsOn.find((dep) => {
                const status = agentStates.get(dep)?.status;
                return (
                  status === "failed" ||
                  status === "blocked" ||
                  status === "skipped" ||
                  status === "budget_exhausted" ||
                  status === "partial"
                );
              });
              if (blockingDep) {
                const upstreamStatus = agentStates.get(blockingDep)!.status;
                const reason = `blocked by upstream ${blockingDep} (${upstreamStatus})`;
                agentState.status = "skipped";
                agentState.blockedReason = reason;
                agentState.skipReason = reason;
                hasIncomplete = true;
                memory.set(agentDef.outputKey, null);
                memory.setOutput(agentDef.outputKey, {
                  success: true,
                  output: "",
                  error: undefined,
                });
                emit();
                return;
              }

              if (this.shouldSkipAgent(agentDef, memSnapshot)) {
                agentState.status = "skipped";
                agentState.skipReason = agentDef.condition
                  ? `condition false: ${agentDef.condition}`
                  : "condition evaluated to false";
                // Store null sentinel so {{outputKey}} resolves to "(not available)"
                // rather than crashing template interpolation for downstream agents
                memory.set(agentDef.outputKey, null);
                memory.setOutput(agentDef.outputKey, {
                  success: true,
                  output: "",
                  error: undefined,
                });
                emit();
                return;
              }

              // Supervised mode: pause before each individual agent
              if (
                team.execution.mode === "supervised" &&
                options.onApprovalRequired
              ) {
                const approved = await options.onApprovalRequired(
                  agentDef.name,
                );
                if (!approved) {
                  agentState.status = "skipped";
                  emit();
                  return;
                }
              }

              agentState.status = "running";
              agentState.startTime = Date.now();
              emit();

              // Use model override or fall back to provider default
              const effectiveModel =
                agentDef.model || team.defaults.model || "";
              const effectiveProvider =
                effectiveModel && effectiveModel !== provider.config.model
                  ? provider.withModel(effectiveModel)
                  : provider;
              agentState.model =
                effectiveProvider.modelInfo().id ??
                (effectiveModel || effectiveProvider.config.model);
              agentState.provider = effectiveProvider.name;

              const effectiveAgentProfile = strictestPermissionProfile(
                options.permissionProfile ?? DEFAULT_PERMISSION_PROFILE,
                team.agentPermissions?.[agentDef.id],
              );
              const useIsolatedWorktree = Boolean(
                options.isolatedWorktree ||
                team.execution.isolatedWorktree ||
                team.agentIsolation?.[agentDef.id],
              );

              // Claim declared file ownership before starting parallel work in
              // the shared workspace so overlapping agents fail closed.
              let ownershipClaimed = false;
              if (!useIsolatedWorktree) {
                const declaredPaths = fileOwnership[agentDef.id];
                if (declaredPaths && declaredPaths.length > 0) {
                  try {
                    ownership.claim(agentDef.id, declaredPaths, "exclusive");
                    ownershipClaimed = true;
                  } catch (err) {
                    const msg =
                      err instanceof Error ? err.message : String(err);
                    agentState.status = "failed";
                    agentState.output = msg;
                    agentState.validationWarnings.push(msg);
                    agentState.endTime = Date.now();
                    hasIncomplete = true;
                    emit();
                    return;
                  }
                }
              }

              // Build scoped tool registry for this agent. Copy middleware
              // (audit, and anything else registered on the parent) with the tools,
              // plus runtime ownership locking and telemetry hooks.
              let scopedRegistry: ToolRegistry | undefined;
              if (agentDef.tools.length > 0) {
                scopedRegistry = toolRegistry.scoped(agentDef.tools);
                scopedRegistry.use(async (ctx, next) => {
                  agentState.currentTool = ctx.toolName;
                  emit();
                  try {
                    if (!useIsolatedWorktree) {
                      const targetPath = extractMutatingTargetPath(
                        ctx.toolName,
                        ctx.args,
                        ctx.context.workspaceRoot || workspaceRoot,
                      );
                      if (targetPath) {
                        const existing = ownership.claimsFor(agentDef.id);
                        const nextPaths = existing.includes(targetPath)
                          ? existing
                          : [...existing, targetPath];
                        try {
                          ownership.claim(agentDef.id, nextPaths, "exclusive");
                          ownershipClaimed = true;
                        } catch (err) {
                          const msg =
                            err instanceof Error ? err.message : String(err);
                          agentState.validationWarnings.push(msg);
                          return {
                            success: false,
                            output: msg,
                          };
                        }
                      }
                    }
                    return await next();
                  } finally {
                    agentState.currentTool = undefined;
                    emit();
                  }
                });
              }

              let worktreeHandle: WorktreeHandle | undefined;
              if (useIsolatedWorktree) {
                if (!options.workspaceRoot) {
                  const errMsg = `Agent "${agentDef.id}" requires isolated worktree execution, but workspaceRoot is not configured`;
                  agentState.status = "failed";
                  agentState.output = errMsg;
                  agentState.validationWarnings.push(errMsg);
                  agentState.endTime = Date.now();
                  hasIncomplete = true;
                  emit();
                  return;
                }
                const mgr = options.worktreeManager ?? new WorktreeManager();
                const wtTaskId = `${runId}-${agentDef.id}`.replace(
                  /[^A-Za-z0-9_-]/g,
                  "-",
                );
                worktreeHandle = await mgr.create(
                  options.workspaceRoot,
                  wtTaskId,
                );
              }
              const effectiveExecutionContext = worktreeHandle
                ? {
                    ...options.executionContext,
                    workspaceRoot: worktreeHandle.path,
                  }
                : options.executionContext;

              let attempts = 0;
              const maxAttempts = team.execution.retries + 1;
              const tokenBudget = team.execution.totalTokenBudget;
              const overBudget = (): boolean =>
                budgetActive && (budgetExhausted || totalTokens >= tokenBudget);
              const recordAttemptUsage = (): void => {
                const agentUsage = memory.get(`${agentDef.id}_token_usage`) as
                  | { inputTokens: number; outputTokens: number }
                  | undefined;
                if (!agentUsage) return;
                memory.set(`${agentDef.id}_token_usage`, undefined);
                const inputTokens = agentUsage.inputTokens ?? 0;
                const outputTokens = agentUsage.outputTokens ?? 0;
                agentState.tokenCount += inputTokens + outputTokens;
                const quote = quoteCost(
                  effectiveProvider.name,
                  agentDef.model || effectiveProvider.modelInfo().id,
                  inputTokens,
                  outputTokens,
                );
                if (quote.usd !== null && quote.known) {
                  agentState.costUsd = (agentState.costUsd ?? 0) + quote.usd;
                }
              };
              let output: import("./agents/types").AgentOutput | undefined;

              try {
                while (attempts < maxAttempts) {
                  if (overBudget()) {
                    budgetExhausted = true;
                    break;
                  }
                  attempts++;

                  const timeoutMs = team.execution.timeoutSeconds * 1000;
                  const timeoutController = new AbortController();
                  // If the parent run or shared budget already aborted, cancel immediately
                  if (
                    options.abortSignal?.aborted ||
                    budgetAbortController.signal.aborted
                  ) {
                    timeoutController.abort();
                  }
                  const parentAbortHandler = (): void =>
                    timeoutController.abort();
                  options.abortSignal?.addEventListener(
                    "abort",
                    parentAbortHandler,
                    { once: true },
                  );
                  budgetAbortController.signal.addEventListener(
                    "abort",
                    parentAbortHandler,
                    { once: true },
                  );
                  const timeoutTimer = setTimeout(
                    () => timeoutController.abort(),
                    timeoutMs,
                  );

                  // Create a per-attempt StagedEdits buffer so concurrent agents
                  // verify disk state atomically before flushing their edits.
                  const agentStagedEdits = new StagedEdits();
                  const attemptExecutionContext: TeamExecutionContext = {
                    ...effectiveExecutionContext,
                    stagedEdits: agentStagedEdits,
                  };

                  // Create a per-attempt agent wired to the timeout's abort signal
                  // so that AbortController.abort() cascades into ToolCallingLoop
                  const agent = new TeamAgent(
                    agentDef,
                    effectiveProvider,
                    (chunk: string) => {
                      options.onEvent?.({
                        type: "agent_stream",
                        agentId: agentDef.id,
                        chunk,
                      });
                    },
                    scopedRegistry,
                    timeoutController.signal,
                    // Approval routing (issue #105 + P0-5): only an explicit
                    // autonomous profile may approve without a human. Team mode
                    // "auto" controls per-agent gates, not tool approval.
                    effectiveAgentProfile === "autonomous"
                      ? async () => true
                      : options.requestApproval
                        ? (description, preview) =>
                            options.requestApproval!(
                              description,
                              agentDef.id,
                              preview,
                            )
                        : undefined,
                    options.auditLog,
                    effectiveAgentProfile,
                    options.maxIterations,
                    attemptExecutionContext,
                    teamTokenBudget,
                  );

                  try {
                    output = await agent.execute(
                      { userRequest, context: [] },
                      memory,
                    );
                  } catch (err) {
                    const msg =
                      err instanceof Error ? err.message : String(err);
                    output = {
                      success: false as const,
                      output: budgetAbortController.signal.aborted
                        ? `Agent "${agentDef.id}" stopped: token budget exhausted`
                        : timeoutController.signal.aborted
                          ? `Agent "${agentDef.id}" timed out after ${team.execution.timeoutSeconds}s`
                          : `Agent "${agentDef.id}" error: ${msg}`,
                      error: msg,
                    };
                  } finally {
                    clearTimeout(timeoutTimer);
                    options.abortSignal?.removeEventListener(
                      "abort",
                      parentAbortHandler,
                    );
                    budgetAbortController.signal.removeEventListener(
                      "abort",
                      parentAbortHandler,
                    );
                  }

                  agentState.output = output.output;
                  agentState.endTime = Date.now();
                  recordAttemptUsage();
                  if (
                    overBudget() &&
                    !output.success &&
                    !output.error?.startsWith("BLOCKED:")
                  ) {
                    budgetExhausted = true;
                    break;
                  }

                  // BLOCKED state — pause and let user decide
                  if (output.error?.startsWith("BLOCKED:")) {
                    agentState.status = "blocked";
                    agentState.blockedReason = output.error
                      .slice("BLOCKED:".length)
                      .trim();
                    emit();
                    options.onEvent?.({
                      type: "blocked",
                      agentId: agentDef.id,
                      reason: agentState.blockedReason,
                    });

                    const resolution = options.onBlocked
                      ? await options.onBlocked(
                          agentDef.id,
                          agentState.blockedReason,
                        )
                      : { action: "skip" as const };

                    if (resolution.action === "skip") {
                      agentState.status = "skipped";
                      memory.set(agentDef.outputKey, null);
                      memory.setOutput(agentDef.outputKey, {
                        success: true,
                        output: "",
                        error: undefined,
                      });
                      emit();
                      return;
                    }

                    // retry: inject extra context, reset status, loop
                    if (resolution.context) {
                      memory.set(
                        `${agentDef.id}_retry_context`,
                        resolution.context,
                      );
                    }
                    agentState.status = "running";
                    agentState.retryCount++;
                    emit();
                    continue;
                  }

                  if (output.success) {
                    if (output.status === "partial") {
                      agentStagedEdits.clear();
                      agentState.status = "partial";
                      hasIncomplete = true;
                      emit();
                      return;
                    }

                    if (agentStagedEdits.size() > 0) {
                      try {
                        const flushed = await withFlushLock(runId, () =>
                          agentStagedEdits.flush(timeoutController.signal),
                        );
                        for (const change of flushed) {
                          if (!filesChanged.includes(change.relativePath)) {
                            filesChanged.push(change.relativePath);
                          }
                          attemptExecutionContext.editReviewTracker?.record({
                            path: change.relativePath,
                            oldContent: change.oldContent,
                            newContent: change.newContent,
                          });
                        }
                      } catch (flushErr) {
                        agentStagedEdits.clear();
                        const msg =
                          flushErr instanceof Error
                            ? flushErr.message
                            : String(flushErr);
                        agentState.validationWarnings.push(msg);
                        output = {
                          success: false,
                          output: `Agent "${agentDef.id}" staged edits conflict: ${msg}`,
                          error: msg,
                        };
                        agentState.output = output.output;
                      }
                    }
                  } else {
                    agentStagedEdits.clear();
                  }

                  if (output.success) {
                    agentState.status = "done";

                    if (team.execution.checkpoints) {
                      try {
                        await writeCheckpoint(
                          workspaceRoot,
                          runId,
                          agentDef.id,
                          memory,
                        );
                      } catch (err) {
                        // Persistence is the completion gate: without a valid
                        // checkpoint the agent must not be reported as done.
                        agentState.status = "failed";
                        hasIncomplete = true;
                        emit();
                        throw err;
                      }
                    }

                    // Surface template variable warnings
                    const templateWarnings = memory.get(
                      `${agentDef.id}_template_warnings`,
                    );
                    if (Array.isArray(templateWarnings)) {
                      agentState.validationWarnings.push(
                        ...templateWarnings.map((w) => `Template: ${w}`),
                      );
                    }

                    // File existence validation for "files" output format
                    if (agentDef.outputFormat === "files") {
                      const warnings = await validateFilesExist(
                        output.output,
                        workspaceRoot,
                      );
                      agentState.validationWarnings.push(...warnings);
                      filesChanged.push(
                        ...extractMentionedFiles(output.output, workspaceRoot),
                      );
                    }

                    emit();
                    return;
                  }

                  if (budgetExhausted) {
                    agentState.status = "budget_exhausted";
                    agentState.skipReason = `token budget exhausted (${totalTokens.toLocaleString()}/${tokenBudget.toLocaleString()})`;
                    for (const [, st] of agentStates) {
                      if (st.status === "pending") {
                        st.status = "budget_exhausted";
                        st.skipReason = agentState.skipReason;
                      }
                    }
                    hasIncomplete = true;
                    emit();
                    return;
                  }

                  // Aborted — stop immediately without burning retries or marking failed.
                  if (options.abortSignal?.aborted) {
                    agentState.status = "skipped";
                    agentState.skipReason = "aborted";
                    hasIncomplete = true;
                    emit();
                    return;
                  }

                  // Failed — retry if attempts remain
                  if (attempts < maxAttempts) {
                    agentState.retryCount++;
                    console.info(
                      `TeamRunner: retrying "${agentDef.id}" (attempt ${attempts + 1}/${maxAttempts})`,
                    );
                  }
                }

                if (options.abortSignal?.aborted) {
                  agentState.status = "skipped";
                  agentState.skipReason = "aborted";
                  hasIncomplete = true;
                  emit();
                  return;
                }

                // Never started because a sibling in this batch spent the
                // remaining budget. That is a budget stop, not a skip: later
                // groups are the ones marked skipped by the group-level check.
                if (budgetExhausted && attempts === 0) {
                  agentState.status = "budget_exhausted";
                  agentState.skipReason = `token budget exhausted (${totalTokens.toLocaleString()}/${tokenBudget.toLocaleString()})`;
                  for (const [, st] of agentStates) {
                    if (st.status === "pending") {
                      st.status = "budget_exhausted";
                      st.skipReason = agentState.skipReason;
                    }
                  }
                  hasIncomplete = true;
                  emit();
                  return;
                }

                // All attempts exhausted
                agentState.status = options.abortSignal?.aborted
                  ? "skipped"
                  : output?.status === "partial"
                    ? "partial"
                    : "failed";
                hasIncomplete = true;
                emit();
              } finally {
                if (ownershipClaimed) {
                  ownership.release(agentDef.id);
                }
                if (worktreeHandle) {
                  let diffCaptured = false;
                  try {
                    const diffText = (await worktreeHandle.diff()).trim();
                    if (diffText) {
                      agentState.worktreeDiff = diffText;
                      worktreeDiffs[agentDef.id] = diffText;
                    }
                    diffCaptured = true;
                  } catch (diffErr) {
                    const msg =
                      diffErr instanceof Error
                        ? diffErr.message
                        : String(diffErr);
                    agentState.validationWarnings.push(
                      `Failed to capture worktree diff (worktree preserved at ${worktreeHandle.path}): ${msg}`,
                    );
                    emit();
                  }
                  if (diffCaptured) {
                    try {
                      await worktreeHandle.cleanup();
                    } catch (cleanupErr) {
                      const msg =
                        cleanupErr instanceof Error
                          ? cleanupErr.message
                          : String(cleanupErr);
                      agentState.validationWarnings.push(
                        `Failed to clean up worktree at ${worktreeHandle.path}: ${msg}`,
                      );
                      emit();
                    }
                  }
                }
              }
            }),
          );
        }

        // Only successfully persisted/done agents are eligible for resume.
        for (const agentDef of group) {
          if (agentStates.get(agentDef.id)?.status === "done") {
            completedIds.add(agentDef.id);
          }
        }

        // Drain the spawn queue: collect dynamic agent requests left by agents in this group
        const spawnQueue =
          (memory.get("__spawn_queue") as SpawnRequest[] | undefined) ?? [];
        memory.set("__spawn_queue", []);
        const maxDynamic = team.execution.maxDynamicAgents ?? 10;

        let newAgentsThisGroup = 0;
        const rejectSpawn = (id: string, reason: string): void => {
          console.warn(
            `TeamRunner: ${reason} — dropping spawn request "${id}"`,
          );
          options.auditLog?.record(
            "agent_spawn_rejected",
            `spawn "${id}": ${reason}`,
          );
        };
        for (const rawRequest of spawnQueue as unknown[]) {
          if (!isValidSpawnRequest(rawRequest)) {
            const invalid = rawRequest as { id?: unknown };
            rejectSpawn(
              typeof invalid?.id === "string" ? invalid.id : "unknown",
              "invalid SPAWN fields",
            );
            continue;
          }
          const request = rawRequest;

          // Cap at maxDynamicAgents
          if (spawnedCount >= maxDynamic) {
            rejectSpawn(request.id, `spawn cap (${maxDynamic}) reached`);
            continue;
          }

          // SPAWN creates a new autonomous actor: read-only profiles deny it,
          // supervised runs require an explicit approval when a gate exists.
          if (options.permissionProfile === "read-only") {
            rejectSpawn(request.id, "read-only profile denies SPAWN");
            continue;
          }
          if (
            (options.permissionProfile === "supervised" ||
              options.permissionProfile === undefined) &&
            options.onApprovalRequired &&
            !(await options.onApprovalRequired(`spawn agent ${request.id}`))
          ) {
            rejectSpawn(request.id, "spawn approval denied");
            continue;
          }

          // Reject duplicate IDs
          if (agentStates.has(request.id)) {
            rejectSpawn(request.id, "conflicts with existing agent");
            continue;
          }

          // Enforce static team tool allowlist on dynamically spawned agents
          const disallowedTools = request.tools.filter(
            (tool) =>
              !VALID_TEAM_TOOLS.has(tool) || !allowedSpawnTools.has(tool),
          );
          if (disallowedTools.length > 0) {
            rejectSpawn(
              request.id,
              `disallowed tools [${disallowedTools.join(", ")}]`,
            );
            continue;
          }

          // Validate dependsOn references (all must be known & completed)
          const unknownDeps = request.dependsOn.filter(
            (dep) => !agentStates.has(dep),
          );
          if (unknownDeps.length > 0) {
            rejectSpawn(
              request.id,
              `unknown dependsOn [${unknownDeps.join(", ")}]`,
            );
            continue;
          }

          // Tentatively add this agent and check for cycles
          const newAgentDef = toAgentDef(
            request,
            team.defaults,
            team.execution,
          );
          const candidateAgents = [...allAgents, newAgentDef];
          if (hasCycle(candidateAgents)) {
            rejectSpawn(request.id, "would introduce a cycle");
            continue;
          }

          // Accept the spawned agent
          allAgents.push(newAgentDef);
          if (request.owns && request.owns.length > 0) {
            fileOwnership[request.id] = [...request.owns];
          }
          spawnedCount++;
          newAgentsThisGroup++;

          // Register state for this new agent
          agentStates.set(request.id, {
            id: request.id,
            name: request.name,
            status: "pending",
            output: "",
            tokenCount: 0,
            validationWarnings: [],
            retryCount: 0,
          });

          options.auditLog?.record(
            "agent_spawn",
            `accepted spawned agent "${request.id}" with tools [${request.tools.join(", ")}]`,
          );
          console.info(`TeamRunner: accepted spawned agent "${request.id}"`);
        }

        // If THIS group accepted new agents, recompute remaining execution groups.
        // Uses per-group counter (not cumulative spawnedCount) so dropped-only
        // rounds don't trigger a redundant recompute.
        if (newAgentsThisGroup > 0) {
          // Terminal agents (failed/skipped/etc.) must never be re-queued.
          const pendingAgents = allAgents.filter(
            (a) => agentStates.get(a.id)?.status === "pending",
          );
          remainingGroups = this.computeExecutionGroups(pendingAgents);
        }
      }

      const agents = [...agentStates.values()];
      const hasBlocked = agents.some((s) => s.status === "blocked");
      const hasFailed = agents.some((s) => s.status === "failed");
      const hasPartial = agents.some((s) => s.status === "partial");
      const hasBudgetExhausted =
        budgetExhausted || agents.some((s) => s.status === "budget_exhausted");
      const hasSuccessful = agents.some((s) => s.status === "done");
      const aborted = options.abortSignal?.aborted ?? false;

      const finalStatus: TeamRunState["status"] = hasBlocked
        ? "paused"
        : hasBudgetExhausted
          ? "budget_exhausted"
          : hasFailed && hasSuccessful
            ? "partial"
            : hasPartial
              ? "partial"
              : hasFailed
                ? "failed"
                : aborted
                  ? "stopped"
                  : hasIncomplete && hasSuccessful
                    ? "partial"
                    : hasIncomplete
                      ? "failed"
                      : "completed";

      const finalState = emit(finalStatus);
      options.onEvent?.({ type: "complete", state: finalState });
      return finalState;
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      const finalState = emit("failed");
      options.onEvent?.({ type: "error", message, state: finalState });
      return finalState;
    }
  }

  /** Execute a full team run. Emits TeamRunEvents throughout execution. */
  async run(
    team: TeamDefinition,
    userRequest: string,
    provider: LLMProvider,
    toolRegistry: ToolRegistry,
    options: TeamRunOptions = {},
  ): Promise<TeamRunState> {
    const memory = new SharedMemory();
    return this.runWithMemory(
      team,
      userRequest,
      provider,
      toolRegistry,
      memory,
      options,
    );
  }

  /**
   * Resume a team run from the last written checkpoints.
   * Reads checkpoint files from .champ/team-runs/<runId>/,
   * restores SharedMemory from the last checkpoint, and re-runs only incomplete agents.
   */
  async resumeFromCheckpoint(
    team: TeamDefinition,
    runId: string,
    workspaceRoot: string,
    provider: LLMProvider,
    toolRegistry: ToolRegistry,
    options: TeamRunOptions = {},
  ): Promise<TeamRunState> {
    assertSafeTeamId(runId, "run ID");
    const checkpointDir = path.join(
      workspaceRoot,
      ".champ",
      "team-runs",
      runId,
    );

    let files: string[];
    try {
      files = await fs.readdir(checkpointDir);
    } catch {
      throw new Error(`No checkpoints found for run ${runId}. Cannot resume.`);
    }

    const checkpointFiles = files.filter(
      (f) => f.startsWith("checkpoint-") && f.endsWith(".json"),
    );

    if (checkpointFiles.length === 0) {
      throw new Error(`No checkpoint files found in ${checkpointDir}.`);
    }

    const completedIds = new Set<string>();
    const memory = new SharedMemory();
    const restored: Array<{
      agentId: string;
      sequence: number;
      snapshot: Record<string, unknown>;
    }> = [];

    // Validate every checkpoint before it can mark an agent complete. Legacy
    // plain-snapshot files (no envelope) remain readable with sequence 0.
    for (const file of checkpointFiles) {
      const agentId = file.slice("checkpoint-".length, -".json".length);
      assertSafeTeamId(agentId, "agent ID");
      let raw: unknown;
      try {
        raw = JSON.parse(
          await fs.readFile(path.join(checkpointDir, file), "utf-8"),
        );
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        throw new Error(`Invalid checkpoint ${file}: ${message}`);
      }
      if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
        throw new Error(`Invalid checkpoint ${file}: expected snapshot object`);
      }

      const candidate = raw as Partial<CheckpointEnvelope>;
      if (
        candidate.snapshot !== undefined ||
        candidate.sequence !== undefined
      ) {
        if (
          !candidate.snapshot ||
          typeof candidate.snapshot !== "object" ||
          Array.isArray(candidate.snapshot)
        ) {
          throw new Error(`Invalid checkpoint ${file}: missing snapshot`);
        }
        if (
          typeof candidate.sequence !== "number" ||
          !Number.isFinite(candidate.sequence)
        ) {
          throw new Error(`Invalid checkpoint ${file}: invalid sequence`);
        }
        if (
          typeof candidate.checksum !== "string" ||
          candidate.checksum !==
            snapshotChecksum(candidate.snapshot as Record<string, unknown>)
        ) {
          throw new Error(`Checkpoint checksum mismatch for ${file}`);
        }
        if (
          typeof candidate.agentId === "string" &&
          candidate.agentId !== agentId
        ) {
          throw new Error(
            `Invalid checkpoint ${file}: agentId ${candidate.agentId} does not match filename`,
          );
        }
        restored.push({
          agentId,
          sequence: candidate.sequence,
          snapshot: candidate.snapshot as Record<string, unknown>,
        });
      } else {
        restored.push({
          agentId,
          sequence: 0,
          snapshot: raw as Record<string, unknown>,
        });
      }
    }

    // Restore in execution order (sequence ascending), never filename order.
    restored.sort(
      (a, b) => a.sequence - b.sequence || a.agentId.localeCompare(b.agentId),
    );
    for (const entry of restored) {
      completedIds.add(entry.agentId);
      for (const [key, value] of Object.entries(entry.snapshot)) {
        memory.set(key, value);
      }
    }

    // Dependencies on already-completed agents are satisfied by the restored
    // checkpoints. Drop them so the resumed DAG does not reference agents that
    // are no longer part of the run.
    const pendingAgents = this.getPendingAgents(team.agents, completedIds).map(
      (agent) => ({
        ...agent,
        dependsOn: agent.dependsOn.filter((id) => !completedIds.has(id)),
      }),
    );
    if (pendingAgents.length === 0) {
      throw new Error(
        `Run ${runId} is already complete — all agents have checkpoints.`,
      );
    }

    const resumedTeam: TeamDefinition = { ...team, agents: pendingAgents };
    const userRequest = memory.getTyped("__userRequest") ?? "resumed run";

    memory.setTyped("__workspaceRoot", workspaceRoot);

    return this.runWithMemory(
      resumedTeam,
      userRequest,
      provider,
      toolRegistry,
      memory,
      { ...options, workspaceRoot },
    );
  }
}

/** Check if files mentioned in agent output actually exist on disk. */
async function validateFilesExist(
  output: string,
  workspaceRoot: string,
): Promise<string[]> {
  const warnings: string[] = [];
  const patterns = [
    /(?:created?|wrote?|writing|modified?)[:\s]+([^\s'"`,]+\.\w{1,10})/gi,
    /^#+\s+`?([^\s`]+\.\w{1,10})`?/gm,
  ];
  const mentioned = new Set<string>();
  for (const re of patterns) {
    re.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = re.exec(output)) !== null) {
      mentioned.add(m[1]);
    }
  }
  for (const relPath of mentioned) {
    const abs = path.isAbsolute(relPath)
      ? relPath
      : path.join(workspaceRoot, relPath);
    if (!abs.startsWith(workspaceRoot)) continue; // path traversal guard
    try {
      await fs.access(abs);
    } catch {
      warnings.push(
        `Agent mentioned "${relPath}" but file does not exist on disk`,
      );
    }
  }
  return warnings;
}

/** Extract relative file paths mentioned in output for the filesChanged list. */
function extractMentionedFiles(
  output: string,
  workspaceRoot: string,
): string[] {
  const re = /([^\s'"`,]+\.\w{1,10})/g;
  const found: string[] = [];
  let m: RegExpExecArray | null;
  while ((m = re.exec(output)) !== null) {
    const abs = path.isAbsolute(m[1]) ? m[1] : path.join(workspaceRoot, m[1]);
    if (!abs.startsWith(workspaceRoot)) continue;
    found.push(path.relative(workspaceRoot, abs));
  }
  return [...new Set(found)];
}
