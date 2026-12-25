import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import path from "node:path";

const GOLDEN = path.join(
  process.cwd(),
  "test/fixtures/parity/golden-turn-v1.json",
);
const WORKER = path.join(
  process.cwd(),
  "test/fixtures/tui/worker-turn-v1.json",
);

type GoldenTurn = {
  expected_rpc_notifications: Array<{
    method: string;
    params: Record<string, unknown>;
  }>;
  source_fixture: string;
};

type WorkerFixture = {
  worker: Array<{ type: string; name?: string; text?: string }>;
};

const WORKER_TO_RPC: Record<string, string> = {
  delta: "message.delta",
  tool_start: "tool.started",
  tool_result: "tool.completed",
};

function loadGolden(): GoldenTurn {
  return JSON.parse(readFileSync(GOLDEN, "utf8")) as GoldenTurn;
}

describe("golden-turn-v1 (W-PARITY P.4)", () => {
  const golden = loadGolden();
  const worker = JSON.parse(readFileSync(WORKER, "utf8")) as WorkerFixture;

  it("links to worker-turn-v1 source", () => {
    expect(golden.source_fixture).toContain("worker-turn-v1.json");
  });

  it("maps worker events to documented RPC notification methods", () => {
    const rpcMethods = golden.expected_rpc_notifications.map((n) => n.method);
    for (const ev of worker.worker) {
      const mapped = WORKER_TO_RPC[ev.type];
      if (!mapped) continue;
      if (ev.type === "tool_result" && ev.name) {
        expect(rpcMethods).toContain("tool.completed");
        continue;
      }
      if (ev.type === "delta" && ev.text) {
        expect(rpcMethods).toContain("message.delta");
      }
      if (ev.type === "tool_start") {
        expect(rpcMethods).toContain("tool.started");
      }
    }
  });

  it("lists tool lifecycle before final assistant text", () => {
    const methods = golden.expected_rpc_notifications.map((n) => n.method);
    const toolIdx = methods.indexOf("tool.started");
    const textIdx = methods.lastIndexOf("message.delta");
    expect(toolIdx).toBeGreaterThanOrEqual(0);
    expect(textIdx).toBeGreaterThan(toolIdx);
  });
});
