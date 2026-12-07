import * as fs from "fs";
import * as path from "path";
import { execFileSync } from "child_process";
import { tmpdir } from "os";
import type { AgentController } from "../agent/agent-controller";
import type { ChainCredentialStore } from "../config/credential-store";
import type { EndpointRegistry } from "../config/endpoint-registry";
import {
  modelEvidenceSummary,
  runtimeStatusSummary,
} from "../config/model-display";
import type { LLMMessage } from "../providers/types";
import { SessionLog, type SessionReplay } from "../session/session-log";
import { dedupeEndpointSummaries } from "../tui/endpoints";
import type { EndpointSummary } from "../tui/state";
import type { TurnSummary } from "./turn-runtime";

/** Detailed turn telemetry on stderr: tokens, cost, latency, context, and tools. */
export function printSummary(info: TurnSummary): void {
  const parts: string[] = [
    `tools=${info.tools} tokens in=${info.usage.inputTokens} out=${info.usage.outputTokens}`,
  ];
  if (info.usage.cachedInputTokens)
    parts.push(`cached=${info.usage.cachedInputTokens}`);
  if (info.usage.reasoningTokens)
    parts.push(`reasoning=${info.usage.reasoningTokens}`);
  if (info.model) parts.push(`model=${info.model}`);
  if (info.toolDurationMs !== undefined)
    parts.push(`toolTime=${info.toolDurationMs}ms`);

  if (info.context) {
    parts.push(
      `context=${info.context.used.toLocaleString()}/${info.context.window.toLocaleString()} (${info.context.percentUsed}% used, ${info.context.remaining.toLocaleString()} left)`,
    );
  }
  if (info.cost) {
    if (info.cost.known && info.cost.usd !== null) {
      parts.push(`cost=$${info.cost.usd.toFixed(4)}`);
    } else {
      parts.push(`cost=unknown (${info.cost.pricingVersion})`);
    }
  }
  if (info.durationMs !== undefined) {
    const lat = `${(info.durationMs / 1000).toFixed(2)}s`;
    const ttft =
      info.firstTokenMs !== undefined ? ` (TTFT: ${info.firstTokenMs}ms)` : "";
    parts.push(`latency=${lat}${ttft}`);
  }
  process.stderr.write(`[champ] ${parts.join(" · ")}\n`);
}

/**
 * History to install when resuming a session. Messages before the newest
 * checkpoint stay on disk; what that checkpoint recorded about them — its
 * summary, or failing that how many were elided — is injected as a system
 * message, which SystemPromptBuilder merges into the system prompt. Nothing is
 * re-summarised here: replay is pure log reading.
 */
export function resumedHistory(replay: SessionReplay): LLMMessage[] {
  const checkpoint = replay.checkpoint;
  let context: string | undefined;
  if (checkpoint) {
    const detail =
      checkpoint.summary !== undefined
        ? `Summary of earlier context: ${checkpoint.summary}`
        : `Earlier messages are not in context${
            replay.elided > 0 ? ` (${replay.elided} elided)` : ""
          }; ask the user if you need that context.`;
    context = `This session resumes at checkpoint "${checkpoint.label}". ${detail}`;
  }
  return context === undefined
    ? [...replay.messages]
    : [{ role: "system", content: context }, ...replay.messages];
}

/**
 * Per-turn persistence: append whatever the controller added to its history
 * since the last save. The counter starts at the current history length, so
 * resumed messages (already on disk) and the injected resume context (never
 * written) are not recorded twice.
 */
export function createSessionRecorder(
  controller: AgentController,
  log: SessionLog | null,
): () => Promise<void> {
  let persisted = controller.getHistory().length;
  // After /compact the history shrinks to [summary, ...kept]; every kept
  // message is already on disk and the summary lives in the checkpoint, so
  // rebase the counter instead of mistaking the shrink for a reset (which
  // would drop the next turn's messages).
  controller.onHistoryCompacted(() => {
    persisted = controller.getHistory().length;
  });
  return async (): Promise<void> => {
    if (!log) return;
    const history = controller.getHistory();
    if (history.length < persisted) {
      // The history was reset mid-session; trust the new tail.
      persisted = history.length;
    }
    const fresh = history.slice(persisted);
    if (fresh.length > 0) await log.appendMessages(fresh);
    persisted = history.length;
  };
}

/** Listing shown by `--sessions` and the REPL `/sessions` command. */
export async function sessionsReport(workspace: string): Promise<string> {
  const dir = SessionLog.dirFor(workspace);
  const sessions = (await SessionLog.list(workspace)).filter(
    (session) => session.messages > 0 || session.checkpoints > 0,
  );
  if (sessions.length === 0) return `no sessions in ${dir}\n`;

  const rows = sessions.map((session) => {
    const last = new Date(session.lastActivityAt).toLocaleString("en-IN", {
      timeZone: "Asia/Kolkata",
      dateStyle: "medium",
      timeStyle: "medium",
      hour12: false,
    });
    const model = session.meta.model ? `  model=${session.meta.model}` : "";
    return `${session.meta.id}  messages=${session.messages}  checkpoints=${session.checkpoints}  last=${last} IST${model}`;
  });
  return `sessions in ${dir}\n${rows.join("\n")}\n`;
}

/** One-glance description of the current session, for `/session`. */
export function sessionInfo(log: SessionLog | null): string {
  if (!log) return "no session for this run";
  const replay = log.replay();
  const checkpoint = replay.checkpoint
    ? `, checkpoint "${replay.checkpoint.label}" at ${replay.checkpoint.upTo} messages`
    : ", no checkpoint";
  return `${log.id} — ${replay.recorded} messages${checkpoint}\n  ${log.path}`;
}

/** Open the prompt in $EDITOR (or CHAMP_EDITOR) and return the edited text. */
export async function editPromptExternally(
  text: string,
): Promise<string | null> {
  const editor = process.env.CHAMP_EDITOR ?? process.env.EDITOR;
  if (!editor) return null;
  const directory = fs.mkdtempSync(path.join(tmpdir(), "champ-editor-"));
  const file = path.join(directory, "prompt.txt");
  try {
    fs.writeFileSync(file, text, "utf8");
    const [binary, ...args] = editor.split(/\s+/).filter(Boolean);
    execFileSync(binary, [...args, file], { stdio: "inherit" });
    return fs.readFileSync(file, "utf8");
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

/** Parse `query --page=N` arguments shared by /history and /sessions. */
export function parsePageArgs(rest: string[]): { query: string; page: number } {
  const query = rest.filter((part) => !part.startsWith("--")).join(" ");
  const pageArg = rest.find((part) => part.startsWith("--page="));
  const page = pageArg ? Number(pageArg.slice("--page=".length)) || 1 : 1;
  return { query, page };
}

/** Translate registry endpoints into the read-only view consumed by the TUI. */
export async function endpointSummaries(
  registry: EndpointRegistry,
  credentials: ChainCredentialStore,
): Promise<EndpointSummary[]> {
  const endpoints = await registry.list();
  const assignment = await registry.resolveAssignment("default");
  const selection = await registry.getSelection().catch(() => undefined);
  const summaries = await Promise.all(
    endpoints.map(async (endpoint) => ({
      id: endpoint.id,
      name: endpoint.name,
      provider: endpoint.provider,
      baseUrl: endpoint.baseUrl ?? "",
      hasCredential: endpoint.credential
        ? Boolean(await credentials.get(endpoint.credential))
        : false,
      models: endpoint.models.map((model) => model.id),
      modelDetails: Object.fromEntries(
        endpoint.models.map((model) => {
          const target = { endpointId: endpoint.id, modelId: model.id };
          return [
            model.id,
            {
              context:
                model.overrides?.contextWindow ??
                model.contextWindow ??
                endpoint.contextWindow,
              evidence: modelEvidenceSummary(model),
              status: runtimeStatusSummary(registry.runtime, target),
              pinned:
                selection?.pinned?.endpointId === endpoint.id &&
                selection.pinned.modelId === model.id,
            },
          ];
        }),
      ),
    })),
  );
  return dedupeEndpointSummaries(summaries, assignment?.endpoint.id);
}
