/**
 * W-PARITY P.4 — extension MR-2 path: RpcAgentAdapter + subprocess `champ --rpc`
 * against `test/fixtures/parity/golden-turn-v1.json`.
 */
import http from "node:http";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { RpcAgentAdapter } from "@/agent/rpc-agent-adapter";
import { ChampRpcProcess } from "@/extension/champ-rpc-process";
import { resolveChampBinary } from "@/extension/resolve-champ-binary";
import { isModelsProbe, writeMockModelsResponse } from "../helpers/cli-harness";

const ROOT = join(__dirname, "../..");
const GOLDEN = JSON.parse(
  readFileSync(join(ROOT, "test/fixtures/parity/golden-turn-v1.json"), "utf8"),
) as {
  prompt_text: string;
  workspace_files: Record<string, string>;
  expected_rpc_notifications: Array<{
    method: string;
    params: Record<string, unknown>;
  }>;
  expected_prompt_result: { status: string; text_contains: string };
};

const CHAMP = resolveChampBinary(ROOT);
const describeIfChamp = CHAMP ? describe : describe.skip;

function paramsMatch(
  expected: Record<string, unknown>,
  actual: Record<string, unknown>,
): boolean {
  for (const [key, value] of Object.entries(expected)) {
    if (key === "text") {
      const exp = String(value);
      const act = String(actual[key] ?? "");
      if (!(exp.includes(act) || act.includes(exp))) return false;
      continue;
    }
    if (actual[key] !== value) return false;
  }
  return true;
}

describeIfChamp("golden-turn-v1 extension RPC (P.4 / MR-2)", () => {
  let llmServer: http.Server;
  let llmUrl: string;
  let llmCalls = 0;
  let wsDir: string;
  let rpc: ChampRpcProcess;

  beforeAll(async () => {
    llmServer = http.createServer((req, res) => {
      const chunks: Buffer[] = [];
      req.on("data", (c) => chunks.push(c));
      req.on("end", () => {
        const url = req.url ?? "";
        if (isModelsProbe(url)) {
          writeMockModelsResponse(res, "llama3.2");
          return;
        }
        if (!url.includes("/chat/completions")) {
          res.writeHead(404, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ error: "not found" }));
          return;
        }
        const body = Buffer.concat(chunks).toString("utf8");
        let hasTool = false;
        try {
          const parsed = JSON.parse(body) as {
            messages?: Array<{ role?: string }>;
          };
          hasTool = Boolean(parsed.messages?.some((m) => m.role === "tool"));
        } catch {
          // ignore
        }
        const n = llmCalls++;
        const payload =
          !hasTool && n === 0
            ? {
                choices: [
                  {
                    finish_reason: "tool_calls",
                    message: {
                      role: "assistant",
                      content: "Checking README",
                      tool_calls: [
                        {
                          id: "tool-read-1",
                          type: "function",
                          function: {
                            name: "read_file",
                            arguments: JSON.stringify({ path: "README.md" }),
                          },
                        },
                      ],
                    },
                  },
                ],
              }
            : {
                choices: [
                  {
                    finish_reason: "stop",
                    message: {
                      role: "assistant",
                      content: "Done reviewing README.",
                    },
                  },
                ],
              };
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify(payload));
      });
    });
    await new Promise<void>((resolve) => {
      llmServer.listen(0, "127.0.0.1", () => resolve());
    });
    const addr = llmServer.address();
    if (!addr || typeof addr === "string") throw new Error("no llm addr");
    llmUrl = `http://127.0.0.1:${addr.port}`;

    wsDir = mkdtempSync(join(tmpdir(), "champ-golden-ext-"));
    for (const [rel, contents] of Object.entries(GOLDEN.workspace_files)) {
      const path = join(wsDir, rel);
      writeFileSync(path, contents, "utf8");
    }

    rpc = new ChampRpcProcess({
      binary: CHAMP!,
      workspaceRoot: wsDir,
      permissionProfile: "autonomous",
      trustWorkspace: true,
      extraArgs: ["--base-url", llmUrl, "--model", "llama3.2"],
    });
    await rpc.connect();
  }, 60_000);

  afterAll(() => {
    rpc?.dispose();
    llmServer?.close();
    if (wsDir) rmSync(wsDir, { recursive: true, force: true });
  });

  it("replays golden notifications and prompt result via RpcAgentAdapter", async () => {
    const adapter = new RpcAgentAdapter(rpc);
    await adapter.syncFromRpc();

    const notifications: Array<{
      method: string;
      params: Record<string, unknown>;
    }> = [];
    const off = rpc.onNotification((n) => {
      notifications.push({
        method: n.method,
        params: n.params as Record<string, unknown>,
      });
    });

    try {
      const result = await adapter.processMessage(GOLDEN.prompt_text);

      const found: string[] = [];
      let cursor = 0;
      for (const expected of GOLDEN.expected_rpc_notifications) {
        while (cursor < notifications.length) {
          const line = notifications[cursor++]!;
          if (line.method !== expected.method) continue;
          if (!paramsMatch(expected.params, line.params)) continue;
          found.push(expected.method);
          break;
        }
      }

      expect(found).toEqual(
        GOLDEN.expected_rpc_notifications.map((n) => n.method),
      );
      expect(result.text).toContain(
        GOLDEN.expected_prompt_result.text_contains,
      );
      expect(
        result.status === GOLDEN.expected_prompt_result.status ||
          result.status === "completed",
      ).toBe(true);
    } finally {
      off();
    }
  }, 60_000);
});
