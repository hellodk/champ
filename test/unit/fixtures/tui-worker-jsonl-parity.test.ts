import { describe, expect, it } from "vitest";
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import {
  JSONL_PROTOCOL_VERSION,
  JsonlEventSink,
  parseJsonlEvent,
} from "@/cli/jsonl-events";

const FIXTURE_DIR = path.join(process.cwd(), "test/fixtures/tui");

const WORKER_TO_JSONL: Record<string, string | string[]> = {
  delta: "message.delta",
  tool_start: "tool.started",
  tool_result: ["tool.completed", "tool.failed"],
  turn_finished: "message.completed",
  approval_request: "approval.required",
};

type Fixture = {
  id: string;
  jsonl: Array<{ type: string } & Record<string, unknown>>;
  worker: Array<{ type: string } & Record<string, unknown>>;
  render_assertions: { contains: string[] };
};

function loadFixtures(): Fixture[] {
  return readdirSync(FIXTURE_DIR)
    .filter((f) => f.startsWith("worker-") && f.endsWith(".json"))
    .sort()
    .map((f) => {
      const p = path.join(FIXTURE_DIR, f);
      return JSON.parse(readFileSync(p, "utf8")) as Fixture;
    });
}

describe("TUI worker shared fixtures (T.2 / T.3)", () => {
  const fixtures = loadFixtures();

  it("discovers worker-turn, approval, toolcards, and sessions fixtures", () => {
    const ids = fixtures.map((f) => f.id);
    expect(ids).toContain("worker-turn-v1");
    expect(ids).toContain("worker-approval-v1");
    expect(ids).toContain("worker-toolcards-v1");
    expect(ids).toContain("worker-sessions-v1");
    expect(ids).toContain("worker-models-v1");
  });

  it.each(fixtures.map((f) => [f.id, f] as const))(
    "%s maps worker events to JSONL types",
    (_id, fx) => {
      for (const ev of fx.worker) {
        const mapped = WORKER_TO_JSONL[ev.type];
        expect(mapped, `unknown worker type ${ev.type}`).toBeTruthy();
        const types = Array.isArray(mapped) ? mapped : [mapped];
        const hasMatch = fx.jsonl.some((j) => types.includes(j.type));
        expect(hasMatch, `${ev.type} -> ${types.join("|")}`).toBe(true);
      }

      const jsonlTypes = fx.jsonl.map((e) => e.type);
      expect(jsonlTypes).toContain("session.started");
      expect(jsonlTypes).toContain("session.completed");
      expect(jsonlTypes.filter((t) => t === "session.started")).toHaveLength(1);
    },
  );

  it.each(fixtures.map((f) => [f.id, f] as const))(
    "%s replays JSONL through JsonlEventSink",
    (_id, fx) => {
      const lines: string[] = [];
      const sink = new JsonlEventSink((line) => lines.push(line));

      for (const input of fx.jsonl) {
        if (input.type === "session.started") {
          sink.startSession({
            workspace: String(input.workspace ?? "/tmp"),
            sessionId: input.sessionId as string | undefined,
            model: input.model as string | undefined,
            mode: String(input.mode ?? "agent"),
          });
          continue;
        }
        if (input.type === "session.completed") {
          sink.completeSession(
            input.status as "success" | "failed" | "cancelled",
          );
          continue;
        }
        sink.emit(input as Parameters<JsonlEventSink["emit"]>[0]);
      }

      const events = lines.map(parseJsonlEvent);
      expect(events[0]).toMatchObject({
        v: JSONL_PROTOCOL_VERSION,
        type: "session.started",
      });
      for (const ev of events) {
        expect(Number.isNaN(Date.parse(ev.at))).toBe(false);
      }
      expect(events.at(-1)).toMatchObject({ type: "session.completed" });
    },
  );
});
