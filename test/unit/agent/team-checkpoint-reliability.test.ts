/**
 * Focused reliability tests for team-runner checkpoint persistence/resume.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import * as fs from "fs/promises";
import * as os from "os";
import * as path from "path";
import { createHash } from "crypto";
import { TeamRunner } from "@/agent/team-runner";
import type {
  TeamAgentDefinition,
  TeamDefinition,
  TeamRunState,
} from "@/agent/team-definition";

function makeAgent(
  id: string,
  deps: string[] = [],
  condition = "",
): Required<TeamAgentDefinition> {
  return {
    id,
    name: id,
    role: `role of ${id}`,
    systemPrompt: `You are ${id}`,
    dependsOn: deps,
    condition,
    tools: [],
    model: "",
    maxTokens: 1000,
    outputKey: id,
    outputFormat: "text" as const,
    selfCritique: false,
    selfCritiqueMinContextWindow: 32768,
    subscribes: [],
  };
}

function makeTeam(
  agents: Required<TeamAgentDefinition>[],
  checkpoints = false,
): TeamDefinition {
  return {
    name: "Test Team",
    description: "Test",
    version: "1",
    sourcePath: "/test/team.yaml",
    defaults: {},
    execution: {
      maxParallel: 3,
      totalTokenBudget: 0,
      timeoutSeconds: 10,
      retries: 0,
      checkpoints,
      mode: "auto",
    },
    agents,
  };
}

function makeProvider() {
  return {
    name: "test",
    config: { provider: "test" as const, model: "test" },
    chat: async function* () {
      yield { type: "text" as const, text: "<output>done</output>" };
      yield {
        type: "done" as const,
        usage: { inputTokens: 10, outputTokens: 5 },
      };
    },
    complete: async function* () {},
    supportsToolUse: () => false,
    supportsStreaming: () => true,
    countTokens: () => 0,
    modelInfo: () => ({
      id: "test",
      name: "test",
      provider: "test" as const,
      contextWindow: 4096,
    }),
    dispose: () => {},
  } as any;
}

const toolRegistry = {
  get: () => undefined,
  list: () => [],
  execute: async () => ({ success: true, output: "" }),
  register: () => {},
} as any;

function checksumOf(snapshot: Record<string, unknown>): string {
  const sorted: Record<string, unknown> = {};
  for (const key of Object.keys(snapshot).sort()) sorted[key] = snapshot[key];
  return createHash("sha256").update(JSON.stringify(sorted)).digest("hex");
}

async function writeEnvelope(
  dir: string,
  agentId: string,
  sequence: number,
  snapshot: Record<string, unknown>,
): Promise<void> {
  await fs.writeFile(
    path.join(dir, `checkpoint-${agentId}.json`),
    JSON.stringify({
      sequence,
      agentId,
      checksum: checksumOf(snapshot),
      savedAt: new Date(sequence).toISOString(),
      snapshot,
    }),
    "utf-8",
  );
}

describe("TeamRunner — checkpoint persistence", () => {
  let tempDir: string;

  beforeEach(async () => {
    tempDir = await fs.mkdtemp(
      path.join(os.tmpdir(), "team-checkpoint-reliability-"),
    );
  });

  afterEach(async () => {
    await fs.rm(tempDir, { recursive: true, force: true });
  });

  it("writes enveloped checkpoints atomically with monotonic sequences", async () => {
    const runner = new TeamRunner();
    const team = makeTeam(
      [makeAgent("planner"), makeAgent("coder", ["planner"])],
      true,
    );
    const state = await runner.run(
      team,
      "build",
      makeProvider(),
      toolRegistry,
      {
        workspaceRoot: tempDir,
        runId: "atomic-run",
      },
    );
    expect(state.status).toBe("completed");

    const dir = path.join(tempDir, ".champ", "team-runs", "atomic-run");
    const files = await fs.readdir(dir);
    expect(files).toContain("checkpoint-planner.json");
    expect(files).toContain("checkpoint-coder.json");
    expect(files.filter((f) => f.endsWith(".tmp"))).toEqual([]);

    const first = JSON.parse(
      await fs.readFile(path.join(dir, "checkpoint-planner.json"), "utf-8"),
    );
    const second = JSON.parse(
      await fs.readFile(path.join(dir, "checkpoint-coder.json"), "utf-8"),
    );
    expect(first).toMatchObject({ sequence: 1, agentId: "planner" });
    expect(second).toMatchObject({ sequence: 2, agentId: "coder" });
    expect(first.checksum).toBe(checksumOf(first.snapshot));
    expect(second.checksum).toBe(checksumOf(second.snapshot));
    expect(typeof first.savedAt).toBe("string");

    const manifest = JSON.parse(
      await fs.readFile(path.join(dir, "manifest.json"), "utf-8"),
    );
    expect(manifest.nextSequence).toBe(3);
  });

  it("propagates a checkpoint write failure to the run error path", async () => {
    // Block creation of .champ by placing a regular file there.
    await fs.writeFile(path.join(tempDir, ".champ"), "blocked", "utf-8");

    const runner = new TeamRunner();
    const team = makeTeam([makeAgent("a")], true);
    const events: string[] = [];
    let final: TeamRunState | undefined;
    const state = await runner.run(
      team,
      "build",
      makeProvider(),
      toolRegistry,
      {
        workspaceRoot: tempDir,
        runId: "broken-run",
        onEvent: (event) => {
          if (event.type === "error") {
            events.push(event.message);
            final = event.state;
          }
        },
      },
    );

    expect(state.status).toBe("failed");
    expect(final?.status).toBe("failed");
    expect(events.join(" ")).toMatch(/checkpoint/i);
  });

  it("rejects a corrupt checkpoint instead of treating its agent as complete", async () => {
    const dir = path.join(tempDir, ".champ", "team-runs", "corrupt-run");
    await fs.mkdir(dir, { recursive: true });
    await fs.writeFile(
      path.join(dir, "checkpoint-a.json"),
      "{ not json",
      "utf-8",
    );

    const runner = new TeamRunner();
    const team = makeTeam([makeAgent("a"), makeAgent("b", ["a"])]);
    await expect(
      runner.resumeFromCheckpoint(
        team,
        "corrupt-run",
        tempDir,
        makeProvider(),
        toolRegistry,
        { workspaceRoot: tempDir },
      ),
    ).rejects.toThrow(/checkpoint/i);
  });

  it("rejects a checkpoint whose checksum does not match its snapshot", async () => {
    const dir = path.join(tempDir, ".champ", "team-runs", "tampered-run");
    await fs.mkdir(dir, { recursive: true });
    await fs.writeFile(
      path.join(dir, "checkpoint-a.json"),
      JSON.stringify({
        sequence: 1,
        agentId: "a",
        checksum: "deadbeef",
        savedAt: new Date(1).toISOString(),
        snapshot: { a: "value" },
      }),
      "utf-8",
    );

    const runner = new TeamRunner();
    const team = makeTeam([makeAgent("a"), makeAgent("b", ["a"])]);
    await expect(
      runner.resumeFromCheckpoint(
        team,
        "tampered-run",
        tempDir,
        makeProvider(),
        toolRegistry,
        { workspaceRoot: tempDir },
      ),
    ).rejects.toThrow(/checksum/i);
  });

  it("restores snapshots in sequence order, not alphabetical filename order", async () => {
    const dir = path.join(tempDir, ".champ", "team-runs", "ordered-run");
    await fs.mkdir(dir, { recursive: true });
    // "b" sorts first by filename but was saved earlier (sequence 1).
    await writeEnvelope(dir, "b", 1, { order: "b-first" });
    await writeEnvelope(dir, "a", 2, { order: "a-last" });

    const runner = new TeamRunner();
    const team = makeTeam([
      makeAgent("a"),
      makeAgent("b"),
      makeAgent("c", [], 'order == "a-last"'),
    ]);
    const state = await runner.resumeFromCheckpoint(
      team,
      "ordered-run",
      tempDir,
      makeProvider(),
      toolRegistry,
      { workspaceRoot: tempDir },
    );

    expect(state.agents.map((a) => a.id)).toEqual(["c"]);
    expect(state.agents[0].status).toBe("done");
    expect(state.status).toBe("completed");
  });
});
