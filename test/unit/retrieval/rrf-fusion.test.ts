/**
 * TDD: hybrid retrieval must fuse channels with reciprocal rank fusion so a
 * hit confirmed by two independent channels outranks a higher raw score from
 * a single channel.
 */
import { describe, it, expect } from "vitest";
import * as path from "path";
import {
  applyReciprocalRankFusion,
  deduplicateHits,
  hybridRetrieve,
  type RetrievalHit,
} from "@/retrieval/hybrid-retrieval";
import type { CodeChunk } from "@/indexing/chunking-service";

const ROOT = path.resolve("/ws");

function chunk(filePath: string, symbolName: string): CodeChunk {
  return {
    filePath,
    text: `function ${symbolName}() {}`,
    startLine: 10,
    endLine: 12,
    chunkType: "function",
    symbolName,
  };
}

describe("reciprocal rank fusion", () => {
  it("ranks a multi-channel hit above a higher-scoring single-channel hit", async () => {
    const result = await hybridRetrieve(
      "verify token cache",
      ROOT,
      async () => ({
        isReady: () => true,
        search: async () => [
          {
            filePath: "src/a.ts",
            chunkText: "function verifyToken() {}",
            startLine: 1,
            endLine: 3,
            chunkType: "function",
            symbolName: "verifyToken",
            similarity: 0.99,
          },
        ],
      }),
      {
        keywordRunner: () => ({
          hits: [
            { filePath: "src/b.ts", line: 11, text: "verifyToken(input)" },
          ],
        }),
        chunker: {
          chunkFile: async (file: string) =>
            file.endsWith("b.ts")
              ? [chunk(path.join(ROOT, "src/b.ts"), "verifyToken")]
              : [],
        },
        readFile: async () => "function verifyToken() {}",
      },
    );

    expect(result.hits[0]?.filePath).toBe(path.join(ROOT, "src/b.ts"));
    expect(result.hits[0]?.sources.sort()).toEqual(["keyword", "symbol"]);
    expect(result.hits[0]?.score).toBeGreaterThan(result.hits[1]?.score ?? 0);
    expect(result.hits[0]?.channelScores).toEqual(
      expect.objectContaining({ keyword: expect.any(Number) }),
    );
  });

  it("gives each channel a 1/(k+rank) contribution", () => {
    const hits: RetrievalHit[] = [
      {
        filePath: path.join(ROOT, "src/a.ts"),
        startLine: 1,
        endLine: 1,
        snippet: "a",
        score: 0.9,
        sources: ["keyword"],
      },
      {
        filePath: path.join(ROOT, "src/b.ts"),
        startLine: 1,
        endLine: 1,
        snippet: "b",
        score: 0.8,
        sources: ["keyword"],
      },
    ];

    applyReciprocalRankFusion(hits);

    expect(hits[0].score).toBeCloseTo(1 / 61);
    expect(hits[1].score).toBeCloseTo(1 / 62);
    expect(hits[0].channelScores?.keyword).toBeCloseTo(1 / 61);
  });

  it("sums contributions across channels and ignores a weaker repeat from one channel", () => {
    const merged = deduplicateHits([
      {
        filePath: path.join(ROOT, "src/a.ts"),
        startLine: 10,
        endLine: 12,
        snippet: "semantic",
        score: 1 / 61,
        sources: ["semantic"],
      },
      {
        filePath: path.join(ROOT, "src/a.ts"),
        startLine: 11,
        endLine: 11,
        snippet: "keyword",
        score: 1 / 62,
        sources: ["keyword"],
      },
      {
        filePath: path.join(ROOT, "src/a.ts"),
        startLine: 11,
        endLine: 11,
        snippet: "keyword-2",
        score: 1 / 70,
        sources: ["keyword"],
      },
    ]);

    expect(merged).toHaveLength(1);
    expect(merged[0].rrfScore).toBeCloseTo(1 / 61 + 1 / 62);
    expect(merged[0].channelScores?.semantic).toBeCloseTo(1 / 61);
    expect(merged[0].channelScores?.keyword).toBeCloseTo(1 / 62);
  });

  it("does not let a strong channel overwrite a weaker channel's contribution", () => {
    const merged = deduplicateHits([
      {
        filePath: path.join(ROOT, "src/a.ts"),
        startLine: 10,
        endLine: 12,
        snippet: "semantic rank 11",
        score: 1 / 71,
        sources: ["semantic"],
      },
      {
        filePath: path.join(ROOT, "src/a.ts"),
        startLine: 11,
        endLine: 11,
        snippet: "keyword rank 1",
        score: 1 / 61,
        sources: ["keyword"],
      },
    ]);

    expect(merged).toHaveLength(1);
    expect(merged[0].channelScores?.semantic).toBeCloseTo(1 / 71);
    expect(merged[0].channelScores?.keyword).toBeCloseTo(1 / 61);
    expect(merged[0].rrfScore).toBeCloseTo(1 / 71 + 1 / 61);
  });

  it("keeps single-channel hits at one third of the maximum fused score", async () => {
    const result = await hybridRetrieve("verify token", ROOT, () => null, {
      keywordRunner: () => ({
        hits: [{ filePath: "src/a.ts", line: 4, text: "verify token" }],
      }),
      enableSymbolChannel: false,
    });

    expect(result.hits[0].sources).toEqual(["keyword"]);
    expect(result.hits[0].score).toBeCloseTo(1 / 3);
  });

  it("ranks by per-channel rank, not raw similarity", async () => {
    const semantic = (first: string, second: string) => async () => ({
      isReady: () => true,
      search: async () => [
        {
          filePath: first,
          chunkText: "first",
          startLine: 1,
          endLine: 2,
          chunkType: "function",
          similarity: 0.9,
        },
        {
          filePath: second,
          chunkText: "second",
          startLine: 5,
          endLine: 6,
          chunkType: "function",
          similarity: 0.8,
        },
      ],
    });

    const first = await hybridRetrieve(
      "verify token",
      ROOT,
      semantic("a.ts", "b.ts"),
      {
        keywordRunner: () => ({ hits: [] }),
        enableSymbolChannel: false,
      },
    );
    const second = await hybridRetrieve(
      "verify token",
      ROOT,
      semantic("b.ts", "a.ts"),
      {
        keywordRunner: () => ({ hits: [] }),
        enableSymbolChannel: false,
      },
    );

    expect(first.hits[0]?.filePath).toBe(path.join(ROOT, "a.ts"));
    expect(second.hits[0]?.filePath).toBe(path.join(ROOT, "b.ts"));
  });

  it("orders equal-rank hits deterministically by path and line", async () => {
    const result = await hybridRetrieve("verify token", ROOT, () => null, {
      keywordRunner: () => ({
        hits: [
          { filePath: "src/z.ts", line: 3, text: "verify token" },
          { filePath: "src/a.ts", line: 9, text: "verify token" },
        ],
      }),
      enableSymbolChannel: false,
    });

    expect(result.hits.map((hit) => hit.filePath)).toEqual([
      path.join(ROOT, "src/a.ts"),
      path.join(ROOT, "src/z.ts"),
    ]);
  });

  it("records retrieval telemetry metrics across channels", async () => {
    const result = await hybridRetrieve(
      "token cache",
      ROOT,
      async () => ({
        isReady: () => true,
        search: async () => [
          {
            filePath: "src/a.ts",
            chunkText: "function tokenCache() {}",
            startLine: 1,
            endLine: 3,
            chunkType: "function",
            symbolName: "tokenCache",
            similarity: 0.9,
          },
        ],
      }),
      {
        keywordRunner: () => ({
          hits: [{ filePath: "src/a.ts", line: 1, text: "tokenCache" }],
        }),
        chunker: {
          chunkFile: async () => [],
        },
        readFile: async () => "",
      },
    );

    expect(result.telemetry).toBeDefined();
    expect(result.telemetry?.semanticCount).toBe(1);
    expect(result.telemetry?.keywordCount).toBe(1);
    expect(result.telemetry?.fusedCount).toBe(1);
    expect(result.telemetry?.durationMs).toBeGreaterThanOrEqual(0);
  });
});
