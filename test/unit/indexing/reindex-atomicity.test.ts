/**
 * TDD: re-index must generate embeddings before replacing the working index,
 * report failures honestly, bind identity to the full embedding route, bound
 * network waits, and reject vectors with the wrong dimension.
 */
import * as fsp from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  EmbeddingService,
  embeddingCacheIdentity,
} from "@/indexing/embedding-service";
import { IndexingService } from "@/indexing/indexing-service";
import {
  INDEX_MANIFEST_VERSION,
  checkManifestFreshness,
  ignoreFingerprint,
  generationPointerPath,
  generationsDirFor,
  manifestPathFor,
  writeIndexManifest,
} from "@/indexing/index-manifest";
import { VectorStore, type VectorStoreEntry } from "@/indexing/vector-store";

const MODEL = "embed-model";
const BASE_URL = "http://embed-a.test:11434";

function embeddingResponse(embedding: number[]): Response {
  return {
    ok: true,
    status: 200,
    statusText: "OK",
    json: async () => ({ embedding }),
  } as Response;
}

function makeService(
  workspace: string,
  cache: string,
): {
  svc: IndexingService;
  inner: Record<string, unknown>;
} {
  const router = {
    select: vi.fn(() => ({
      model: { id: MODEL, providerType: "ollama" },
      provider: { config: { baseUrl: BASE_URL } },
    })),
  };
  const config = {
    indexing: {
      enabled: true,
      embeddingProvider: "ollama",
      embeddingModel: MODEL,
      baseUrl: BASE_URL,
      ignore: [],
    },
  };
  const svc = new IndexingService(
    workspace,
    router as never,
    config as never,
    cache,
  );
  return { svc, inner: svc as unknown as Record<string, unknown> };
}

interface FakeChunk {
  filePath: string;
  text: string;
  chunkText: string;
  startLine: number;
  endLine: number;
  symbolName?: string;
  chunkType: string;
}

function injectReadyService(
  inner: Record<string, unknown>,
  embedding: { embed: (text: string) => Promise<Float32Array> },
  chunks: FakeChunk[],
  store: VectorStore,
): void {
  inner["embeddingService"] = {
    embed: embedding.embed,
    cacheIdentity: () => "test-identity",
    getDimensions: () => 3,
    loadCache: async () => {},
    saveCache: async () => {},
  };
  inner["embeddingModelId"] = MODEL;
  inner["vectorStore"] = store;
  inner["chunkingService"] = { chunkFile: async () => chunks };
  inner["fileStates"] = new Map();
  inner["manifestComplete"] = true;
}

function oldEntry(filePath: string): VectorStoreEntry {
  return {
    filePath,
    chunkText: "old chunk",
    startLine: 10,
    endLine: 12,
    chunkType: "function",
    embedding: new Float32Array([1, 0, 0]),
  };
}

async function seedOldIndex(
  inner: Record<string, unknown>,
  filePath: string,
): Promise<{ indexPath: string; store: VectorStore }> {
  const indexPath = (inner["indexCachePath"] as () => string).call(inner);
  const store = new VectorStore(":memory:", MODEL);
  store.upsert(oldEntry(filePath));
  await store.save(indexPath);
  await writeIndexManifest(indexPath, {
    version: INDEX_MANIFEST_VERSION,
    embeddingModelId: MODEL,
    embeddingIdentity: "test-identity",
    ignoreFingerprint: ignoreFingerprint([]),
    chunkCount: 1,
    files: {
      "a.ts": { sha256: "old-hash", size: 10, chunks: 1 },
    },
    createdAt: "2026-01-01T00:00:00.000Z",
  });
  return { indexPath, store };
}

describe("IndexingService atomic re-index", () => {
  let dirs: string[] = [];

  beforeEach(() => {
    dirs = [];
  });

  afterEach(async () => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    await Promise.all(
      dirs.map((d) => fsp.rm(d, { recursive: true, force: true })),
    );
  });

  async function workspace(): Promise<{
    root: string;
    cache: string;
    file: string;
  }> {
    const root = await fsp.mkdtemp(
      path.join(os.tmpdir(), "champ-reindex-workspace-"),
    );
    const cache = await fsp.mkdtemp(path.join(os.tmpdir(), "champ-reindex-"));
    dirs.push(root, cache);
    const file = path.join(root, "a.ts");
    await fsp.writeFile(file, "export const a = 1;\n", "utf8");
    return { root, cache, file };
  }

  it("preserves the old index and reports failed chunks when embedding fails", async () => {
    const { root, cache, file } = await workspace();
    const { svc, inner } = makeService(root, cache);
    const chunks: FakeChunk[] = [
      {
        filePath: file,
        text: "new chunk A",
        chunkText: "new chunk A",
        startLine: 1,
        endLine: 1,
        chunkType: "function",
      },
      {
        filePath: file,
        text: "new chunk B",
        chunkText: "new chunk B",
        startLine: 2,
        endLine: 2,
        chunkType: "function",
      },
    ];
    const { indexPath, store } = await seedOldIndex(inner, file);
    injectReadyService(
      inner,
      {
        embed: async (text: string) => {
          if (text === "new chunk B") throw new Error("embedding 503 failed");
          return new Float32Array([0, 1, 0]);
        },
      },
      chunks,
      store,
    );
    const beforeIndex = await fsp.readFile(indexPath);
    const beforeManifest = await fsp.readFile(manifestPathFor(indexPath));

    const result = (await svc.reindexFile(file)) as unknown as {
      attempted: number;
      indexed: number;
      failed: number;
      failures: Array<{ reason: string }>;
    };

    expect(result.attempted).toBe(2);
    expect(result.indexed).toBe(1);
    expect(result.failed).toBe(1);
    expect(result.failures).toHaveLength(1);
    expect(result.failures[0]!.reason).toContain("embedding 503 failed");
    expect(store.entries().map((e) => e.chunkText)).toEqual(["old chunk"]);
    expect(await fsp.readFile(indexPath)).toEqual(beforeIndex);
    expect(await fsp.readFile(manifestPathFor(indexPath))).toEqual(
      beforeManifest,
    );
  });

  it("atomically replaces store and manifest after all embeddings succeed", async () => {
    const { root, cache, file } = await workspace();
    const { svc, inner } = makeService(root, cache);
    const chunks: FakeChunk[] = [
      {
        filePath: file,
        text: "new chunk A",
        chunkText: "new chunk A",
        startLine: 1,
        endLine: 1,
        chunkType: "function",
      },
      {
        filePath: file,
        text: "new chunk B",
        chunkText: "new chunk B",
        startLine: 2,
        endLine: 2,
        chunkType: "function",
      },
    ];
    const { indexPath, store } = await seedOldIndex(inner, file);
    injectReadyService(
      inner,
      { embed: async () => new Float32Array([0, 1, 0]) },
      chunks,
      store,
    );

    const result = (await svc.reindexFile(file)) as unknown as {
      attempted: number;
      indexed: number;
      failed: number;
    };
    expect(result).toMatchObject({ attempted: 2, indexed: 2, failed: 0 });

    const persisted = (await fsp.readFile(indexPath, "utf8")).includes(
      "new chunk A",
    );
    expect(persisted).toBe(true);
    const manifest = JSON.parse(
      await fsp.readFile(manifestPathFor(indexPath), "utf8"),
    ) as { chunkCount: number };
    expect(manifest.chunkCount).toBe(2);
    const leftovers = (await fsp.readdir(cache)).filter((n) =>
      n.includes(".tmp-"),
    );
    expect(leftovers).toEqual([]);
  });

  it("rebuild failure does not delete the persisted working index", async () => {
    const { root, cache } = await workspace();
    const { svc } = makeService(root, cache);
    const indexPath = (svc as unknown as Record<string, unknown>)[
      "indexCachePath"
    ] as () => string;
    const cachePath = indexPath.call(svc);
    const oldBytes = Buffer.from("old-index-bytes\n");
    await fsp.mkdir(cache, { recursive: true });
    await fsp.writeFile(cachePath, oldBytes);
    await fsp.writeFile(
      manifestPathFor(cachePath),
      JSON.stringify({
        version: INDEX_MANIFEST_VERSION,
        embeddingModelId: MODEL,
        ignoreFingerprint: ignoreFingerprint([]),
        chunkCount: 1,
        files: {},
        createdAt: "2026-01-01T00:00:00.000Z",
      }),
    );

    vi.spyOn(EmbeddingService.prototype, "loadCache").mockResolvedValue();
    vi.spyOn(EmbeddingService.prototype, "embed").mockRejectedValue(
      new Error("embedding service unavailable"),
    );

    const stats = await svc.rebuildIndex();
    expect(stats).toBeNull();
    expect(await fsp.readFile(cachePath)).toEqual(oldBytes);
    await expect(
      fsp.access(manifestPathFor(cachePath)),
    ).resolves.toBeUndefined();
  });

  it("does not publish a full index when an embedding fails", async () => {
    const { root, cache, file } = await workspace();
    const { svc, inner } = makeService(root, cache);
    const indexPath = (inner["indexCachePath"] as () => string).call(inner);
    const oldBytes = Buffer.from("previous-index");
    await fsp.writeFile(indexPath, oldBytes);
    vi.spyOn(EmbeddingService.prototype, "loadCache").mockResolvedValue();
    vi.spyOn(EmbeddingService.prototype, "saveCache").mockResolvedValue();
    vi.spyOn(EmbeddingService.prototype, "embed").mockImplementation(
      async (text: string) => {
        if (text === "ping") return new Float32Array([1, 0, 0]);
        throw new Error("embedding 503 failed");
      },
    );

    await expect(svc.initialize({ force: true })).rejects.toThrow(
      /incomplete index/,
    );
    expect(await fsp.readFile(indexPath)).toEqual(oldBytes);
  });

  it.skipIf(process.platform === "win32")(
    "does not publish a full index when a directory cannot be read",
    async () => {
      const { root, cache } = await workspace();
      const hidden = path.join(root, "hidden");
      await fsp.mkdir(hidden);
      await fsp.writeFile(path.join(hidden, "b.ts"), "export const b = 1;\n");
      await fsp.chmod(hidden, 0o000);
      const { svc } = makeService(root, cache);
      vi.spyOn(EmbeddingService.prototype, "loadCache").mockResolvedValue();
      vi.spyOn(EmbeddingService.prototype, "saveCache").mockResolvedValue();
      vi.spyOn(EmbeddingService.prototype, "embed").mockResolvedValue(
        new Float32Array([1, 0, 0]),
      );
      try {
        await expect(svc.initialize({ force: true })).rejects.toThrow(
          /Cannot read directory/,
        );
      } finally {
        await fsp.chmod(hidden, 0o755);
      }
    },
  );

  it("publishes the index and manifest as one directory generation", async () => {
    const { root, cache, file } = await workspace();
    const { svc, inner } = makeService(root, cache);
    const chunks: FakeChunk[] = [
      {
        filePath: file,
        text: "new chunk A",
        chunkText: "new chunk A",
        startLine: 1,
        endLine: 1,
        chunkType: "function",
      },
    ];
    const { indexPath, store } = await seedOldIndex(inner, file);
    injectReadyService(
      inner,
      { embed: async () => new Float32Array([0, 1, 0]) },
      chunks,
      store,
    );
    await svc.reindexFile(file);
    const generation = (
      await fsp.readFile(generationPointerPath(indexPath), "utf8")
    ).trim();
    const generationDir = path.join(generationsDirFor(indexPath), generation);
    await fsp.access(path.join(generationDir, "index.idx"));
    await fsp.access(path.join(generationDir, "manifest.json"));
  });
});

describe("EmbeddingService identity, timeout and dimension validation", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("derives different cache keys for the same model id at different endpoints", async () => {
    const a = new EmbeddingService("ollama", {
      baseUrl: "http://embed-a.test:11434",
      model: MODEL,
    });
    const b = new EmbeddingService("ollama", {
      baseUrl: "http://embed-b.test:11434",
      model: MODEL,
    });
    const openai = new EmbeddingService("openai", {
      baseUrl: "http://embed-a.test:11434",
      model: MODEL,
    });
    const dimmed = new EmbeddingService("ollama", {
      baseUrl: "http://embed-a.test:11434",
      model: MODEL,
      dimensions: 768,
    });

    expect(a.cacheKeyFor("hello")).not.toBe(b.cacheKeyFor("hello"));
    expect(a.cacheKeyFor("hello")).not.toBe(openai.cacheKeyFor("hello"));
    expect(a.cacheKeyFor("hello")).not.toBe(dimmed.cacheKeyFor("hello"));

    const fetchMock = vi
      .fn()
      .mockResolvedValue(embeddingResponse([0.1, 0.2, 0.3]));
    vi.stubGlobal("fetch", fetchMock);
    await a.embed("hello");
    await b.embed("hello");
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("rejects vectors whose dimension differs from the established dimension", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(embeddingResponse([0.1, 0.2, 0.3]))
      .mockResolvedValueOnce(embeddingResponse([0.1, 0.2]));
    vi.stubGlobal("fetch", fetchMock);
    const svc = new EmbeddingService("ollama", {
      baseUrl: BASE_URL,
      model: MODEL,
    });

    await svc.embed("first");
    await expect(svc.embed("second")).rejects.toThrow(/dimension/i);
    expect(svc.getDimensions()).toBe(3);
    expect(svc.cacheSize()).toBe(1);

    const configured = new EmbeddingService("ollama", {
      baseUrl: BASE_URL,
      model: MODEL,
      dimensions: 3,
    });
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(embeddingResponse([1, 2])),
    );
    await expect(configured.embed("wrong")).rejects.toThrow(/dimension/i);
  });

  it("aborts a fetch that exceeds the configured timeout", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockImplementation(
        (_url: string, init: RequestInit) =>
          new Promise((_resolve, reject) => {
            init.signal?.addEventListener("abort", () =>
              reject(new Error("aborted")),
            );
          }),
      ),
    );
    const svc = new EmbeddingService("ollama", {
      baseUrl: BASE_URL,
      model: MODEL,
      timeoutMs: 10,
    });
    await expect(svc.embed("slow")).rejects.toThrow(/timed out|abort/i);
  });

  it("invalidates a manifest when the embedding endpoint or dimension changes", () => {
    const identityA = embeddingCacheIdentity(
      "ollama",
      { baseUrl: "http://embed-a.test:11434", model: MODEL },
      3,
    );
    const identityB = embeddingCacheIdentity(
      "ollama",
      { baseUrl: "http://embed-b.test:11434", model: MODEL },
      3,
    );
    const identityDim = embeddingCacheIdentity(
      "ollama",
      { baseUrl: "http://embed-a.test:11434", model: MODEL },
      768,
    );
    const manifest = {
      version: INDEX_MANIFEST_VERSION,
      embeddingModelId: MODEL,
      embeddingIdentity: identityA,
      ignoreFingerprint: ignoreFingerprint([]),
      chunkCount: 1,
      files: { "a.ts": { sha256: "abc", size: 3, chunks: 1 } },
      createdAt: "2026-01-01T00:00:00.000Z",
    };
    const files = new Map([["a.ts", { sha256: "abc", size: 3 }]]);
    expect(
      checkManifestFreshness(manifest, {
        modelId: MODEL,
        ignoreFingerprint: manifest.ignoreFingerprint,
        files,
        embeddingIdentity: identityA,
      }).fresh,
    ).toBe(true);
    expect(
      checkManifestFreshness(manifest, {
        modelId: MODEL,
        ignoreFingerprint: manifest.ignoreFingerprint,
        files,
        embeddingIdentity: identityB,
      }).fresh,
    ).toBe(false);
    expect(
      checkManifestFreshness(manifest, {
        modelId: MODEL,
        ignoreFingerprint: manifest.ignoreFingerprint,
        files,
        embeddingIdentity: identityDim,
      }).fresh,
    ).toBe(false);
  });
});
