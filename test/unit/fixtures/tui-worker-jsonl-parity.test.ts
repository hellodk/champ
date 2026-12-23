import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";
import {
  JSONL_PROTOCOL_VERSION,
  JsonlEventSink,
  parseJsonlEvent,
} from "@/cli/jsonl-events";

const FIXTURE = path.join(
  process.cwd(),
  "test/fixtures/tui/worker-turn-v1.json",
);

const WORKER_TO_JSONL: Record<string, string | string[]> = {
  delta: "message.delta",
  tool_start: "tool.started",
  tool_result: ["tool.completed", "tool.failed"],
  turn_finished: "message.completed",
};

type Fixture = {
  id: string;
  jsonl: Array<{ type: string } & Record<string, unknown>>;
  worker: Array<{ type: string } & Record<string, unknown>>;
  render_assertions: { contains: string[] };
};

function loadFixture(): Fixture {
  return JSON.parse(readFileSync(FIXTURE, "utf8")) as Fixture;
}

describe("TUI worker-turn-v1 shared fixture (T.2)", () => {
  it("loads fixture and maps worker events to JSONL types", () => {
    const fx = loadFixture();
    expect(fx.id).toBe("worker-turn-v1");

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
  });

  it("replays JSONL inputs through JsonlEventSink with protocol version", () => {
    const fx = loadFixture();
    const lines: string[] = [];
    const sink = new JsonlEventSink((line) => lines.push(line));

    for (const input of fx.jsonl) {
      if (input.type === "session.started") {
        sink.startSession({
          workspace: String(input.workspace),
          sessionId: input.sessionId as string | undefined,
          model: input.model as string | undefined,
          mode: String(input.mode),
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
  });

  it("documents render expectations for Ratatui replay", () => {
    const fx = loadFixture();
    expect(fx.render_assertions.contains.length).toBeGreaterThan(0);
    for (const needle of fx.render_assertions.contains) {
      expect(needle.length).toBeGreaterThan(2);
    }
  });
});
