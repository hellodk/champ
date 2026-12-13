/**
 * CLI TUI session management handlers extracted from `src/cli.ts` (#341).
 */
import * as fs from "fs";
import * as path from "path";
import type { LLMMessage } from "../providers/types";
import { isValidSessionId, newSessionId } from "../session/ids";
import { SessionLog } from "../session/session-log";
import { resumedHistory } from "./cli-output-helpers";
import { reconstructTurnsFromHistory } from "../tui/session-resume";
import type { TuiRuntime } from "../tui/runtime";

export interface CliSessionDeps {
  workspace: string;
  setHistory: (messages: LLMMessage[]) => void;
  setSessionLog: (log: SessionLog) => void;
}

export function createCliSessionHandlers(
  deps: CliSessionDeps,
): Pick<
  TuiRuntime,
  | "listSessions"
  | "resumeSession"
  | "renameSession"
  | "forkSession"
  | "deleteSession"
> {
  const { workspace, setHistory, setSessionLog } = deps;

  return {
    listSessions: async () => {
      const sessions = (await SessionLog.list(workspace)).filter(
        (session) => session.messages > 0 || session.checkpoints > 0,
      );
      return Promise.all(
        sessions.map(async (session) => {
          const log = await SessionLog.open(workspace, session.meta.id);
          const firstUser = log
            ?.replay()
            .messages.find((message) => message.role === "user");
          const preview = firstUser
            ? typeof firstUser.content === "string"
              ? firstUser.content
              : firstUser.content
                  .map((block) => ("text" in block ? String(block.text) : ""))
                  .join(" ")
            : "";
          let customLabel = "";
          try {
            customLabel = (
              await fs.promises.readFile(
                path.join(
                  SessionLog.dirFor(workspace),
                  `${session.meta.id}.label`,
                ),
                "utf8",
              )
            ).trim();
          } catch {
            // No custom label yet; derive one from the log metadata.
          }
          let parentId: string | undefined;
          try {
            parentId = (
              await fs.promises.readFile(
                path.join(
                  SessionLog.dirFor(workspace),
                  `${session.meta.id}.parent`,
                ),
                "utf8",
              )
            ).trim();
          } catch {
            // Root sessions have no parent marker.
          }
          return {
            id: session.meta.id,
            label:
              customLabel ||
              `${session.messages} message(s)${session.meta.model ? ` · ${session.meta.model}` : ""}`,
            updatedAt: `${new Date(session.lastActivityAt).toLocaleString(
              "en-IN",
              {
                timeZone: "Asia/Kolkata",
                dateStyle: "medium",
                timeStyle: "medium",
                hour12: false,
              },
            )} IST`,
            preview: preview.slice(0, 120),
            ...(parentId ? { parentId, forkedFrom: parentId } : {}),
          };
        }),
      );
    },
    resumeSession: async (id) => {
      const log = await SessionLog.open(workspace, id);
      if (!log) throw new Error(`unknown session "${id}"`);
      const replay = log.replay();
      setSessionLog(log);
      setHistory(resumedHistory(replay));
      const messages = replay.messages
        .filter(
          (message) =>
            message.role === "user" ||
            message.role === "assistant" ||
            message.role === "system",
        )
        .map((message) => ({
          role:
            message.role === "user" || message.role === "assistant"
              ? message.role
              : ("system" as const),
          text:
            typeof message.content === "string"
              ? message.content
              : message.content
                  .map((block) => ("text" in block ? String(block.text) : ""))
                  .join(" "),
        }));
      const reconstructed = reconstructTurnsFromHistory(replay.messages);
      return {
        summary: `resumed ${id} — ${replay.messages.length} message(s) in context`,
        messages,
        turns: reconstructed.turns,
        toolRecords: reconstructed.toolRecords,
      };
    },
    renameSession: async (id, label) => {
      if (!isValidSessionId(id)) throw new Error(`invalid session id: ${id}`);
      const trimmed = label.trim();
      if (!trimmed) throw new Error("label is required");
      await fs.promises.writeFile(
        path.join(SessionLog.dirFor(workspace), `${id}.label`),
        trimmed,
        "utf8",
      );
      return `renamed ${id} to ${trimmed}`;
    },
    forkSession: async (id, label) => {
      if (!isValidSessionId(id)) throw new Error(`invalid session id: ${id}`);
      const raw = await fs.promises.readFile(
        SessionLog.pathFor(workspace, id),
        "utf8",
      );
      const [header, ...rest] = raw.split("\n");
      const parsed = JSON.parse(header) as Record<string, unknown>;
      const newId = newSessionId();
      const forkedHeader = JSON.stringify({ ...parsed, id: newId });
      await fs.promises.writeFile(
        SessionLog.pathFor(workspace, newId),
        [forkedHeader, ...rest].join("\n"),
        { encoding: "utf8", flag: "wx" },
      );
      if (label.trim()) {
        await fs.promises.writeFile(
          path.join(SessionLog.dirFor(workspace), `${newId}.label`),
          label.trim(),
          "utf8",
        );
      }
      await fs.promises.writeFile(
        path.join(SessionLog.dirFor(workspace), `${newId}.parent`),
        id,
        "utf8",
      );
      return `forked ${id} to ${newId}`;
    },
    deleteSession: async (id) => {
      if (!isValidSessionId(id)) throw new Error(`invalid session id: ${id}`);
      const directory = SessionLog.dirFor(workspace);
      for (const file of [`${id}.jsonl`, `${id}.label`, `${id}.parent`]) {
        try {
          await fs.promises.unlink(path.join(directory, file));
        } catch (err) {
          if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
        }
      }
      return `deleted ${id}`;
    },
  };
}
