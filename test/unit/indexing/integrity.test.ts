import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import * as fsp from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { IndexingService } from "@/indexing/indexing-service";
import {
  EmbeddingService,
  embeddingCacheFilename,
  embeddingCacheIdentity,
} from "@/indexing/embedding-service";
import { VectorStore } from "@/indexing/vector-store";
import {
  readIndexManifest,
  writeIndexManifest,
  generationPointerPath,
  generationsDirFor,
  INDEX_MANIFEST_VERSION,
} from "@/indexing/index-manifest";

describe("Indexing Integrity (Issue #287)", () => {
  let tmpDir: string;
  let workspaceRoot: string;
  let cacheDir: string;

  beforeEach(async () => {
    tmpDir = await fsp.mkdtemp(
      path.join(os.tmpdir(), "champ-indexing-integrity-"),
    );
    workspaceRoot = path.join(tmpDir, "workspace");
    cacheDir = path.join(tmpDir, "cache");
    await fsp.mkdir(workspaceRoot, { recursive: true });
    await fsp.mkdir(cacheDir, { recursive: true });
  });

  afterEach(async () => {
    await fsp.rm(tmpDir, { recursive: true, force: true });
  });

  function makeService(): IndexingService {
    const router = {
      select: vi.fn(() => ({
        model: { id: "test-model", providerType: "ollama" },
        provider: { config: { baseUrl: "http://127.0.0.1:11434" } },
      })),
    };
    const config = {
      indexing: {
        enabled: true,
        embeddingProvider: "ollama",
        embeddingModel: "test-model",
        baseUrl: "http://127.0.0.1:11434",
        ignore: [],
      },
    };
    return new IndexingService(
      workspaceRoot,
      router as never,
      config as never,
      cacheDir,
    );
  }

  it("hashes embedding cache filenames so unsafe model names cannot escape cache dir", () => {
    const unsafeIdentities = [
      "../../etc/passwd",
      "ollama:../../root/.ssh/id_rsa:1234",
      "openai:meta-llama/Llama-2-7b-chat-hf:abc",
      "provider:C:\\Windows\\System32\\cmd.exe:xyz",
      "provider:🔥unicode/model🔥:999",
    ];

    for (const id of unsafeIdentities) {
      const filename = embeddingCacheFilename(id);
      expect(filename).toMatch(/^[0-9a-f]{64}\.bin$/);
      expect(filename).not.toContain("/");
      expect(filename).not.toContain("\\");
      expect(filename).not.toContain("..");

      const resolved = path.resolve(cacheDir, filename);
      expect(resolved.startsWith(path.resolve(cacheDir) + path.sep)).toBe(true);
    }
  });

  it("preserves in-memory index and manifest state when replaceIndexFiles fails", async () => {
    const svc = makeService();
    const inner = svc as unknown as Record<string, unknown>;

    const fakeEmbed = vi
      .fn()
      .mockResolvedValue(new Float32Array([0.1, 0.2, 0.3]));
    inner["embeddingService"] = {
      embed: fakeEmbed,
      cacheIdentity: () => "ident",
      getDimensions: () => 3,
      loadCache: async () => {},
      saveCache: async () => {},
    };
    inner["embeddingModelId"] = "test-model";

    // Create an initial index file on disk so hasPersistedIndex() returns true
    const indexPath = inner["indexCachePath"]() as string;
    await fsp.mkdir(path.dirname(indexPath), { recursive: true });
    await fsp.writeFile(indexPath, "dummy-persisted-index");

    const fileA = path.join(workspaceRoot, "fileA.ts");
    await fsp.writeFile(fileA, "export const a = 1;");

    const store = new VectorStore(":memory:", "test-model");
    store.upsert({
      filePath: "fileA.ts",
      chunkText: "export const a = 1;",
      startLine: 1,
      endLine: 1,
      chunkType: "code",
      embedding: new Float32Array([0.1, 0.2, 0.3]),
    });
    inner["vectorStore"] = store;
    inner["manifestComplete"] = true;

    // Simulate replaceIndexFiles failure (e.g. read-only disk or crash)
    vi.spyOn(
      inner as { replaceIndexFiles: () => Promise<void> },
      "replaceIndexFiles",
    ).mockRejectedValue(new Error("EACCES: permission denied"));

    const reindexRes = await svc.reindexFile(fileA);
    expect(reindexRes.failed).toBeGreaterThan(0);
    expect(reindexRes.failures[0].reason).toContain("permission denied");

    // Previous in-memory store remains intact
    expect((inner["vectorStore"] as VectorStore).size()).toBe(1);
  });

  it("omits unreadable files from manifest so they are never published as fresh", async () => {
    const svc = makeService();
    const inner = svc as unknown as Record<string, unknown>;

    const fakeEmbed = vi
      .fn()
      .mockResolvedValue(new Float32Array([0.1, 0.2, 0.3]));
    inner["embeddingService"] = {
      embed: fakeEmbed,
      cacheIdentity: () => "ident",
      getDimensions: () => 3,
      loadCache: async () => {},
      saveCache: async () => {},
    };
    inner["embeddingModelId"] = "test-model";

    // Non-existent or unreadable file
    const ghostFile = path.join(workspaceRoot, "ghost.ts");
    const result = await svc.reindexFile(ghostFile);

    expect(result.failed).toBe(1);
    expect(result.failures[0].reason).toBeDefined();

    // The unreadable file must not be in fileStates
    const fileStates = inner["fileStates"] as Map<string, unknown>;
    expect(fileStates.has("ghost.ts")).toBe(false);
  });

  it("publishes index and manifest as an atomic generation and reads via .current pointer", async () => {
    const svc = makeService();
    const inner = svc as unknown as Record<string, unknown>;

    const fakeEmbed = vi
      .fn()
      .mockResolvedValue(new Float32Array([0.1, 0.2, 0.3]));
    inner["embeddingService"] = {
      embed: fakeEmbed,
      cacheIdentity: () => "ident",
      getDimensions: () => 3,
      loadCache: async () => {},
      saveCache: async () => {},
    };
    inner["embeddingModelId"] = "test-model";

    const testFile = path.join(workspaceRoot, "main.ts");
    await fsp.writeFile(testFile, "console.log('atomic gen');");

    const store = new VectorStore(":memory:", "test-model");
    store.upsert({
      filePath: "main.ts",
      chunkText: "console.log('atomic gen');",
      startLine: 1,
      endLine: 1,
      chunkType: "code",
      embedding: new Float32Array([0.1, 0.2, 0.3]),
    });

    const manifest = {
      version: INDEX_MANIFEST_VERSION,
      embeddingModelId: "test-model",
      ignoreFingerprint: "fingerprint",
      chunkCount: 1,
      files: {
        "main.ts": {
          sha256: "hash123",
          size: 26,
          chunks: 1,
        },
      },
      createdAt: new Date().toISOString(),
    };

    const indexPath = inner["indexCachePath"]() as string;
    await (
      inner as {
        replaceIndexFiles: (s: VectorStore, m: unknown) => Promise<void>;
      }
    ).replaceIndexFiles(store, manifest as never);

    // Verify pointer exists and points to a valid generation
    const pointer = generationPointerPath(indexPath);
    const genId = (await fsp.readFile(pointer, "utf8")).trim();
    expect(genId).toBeTruthy();

    const genDir = path.join(generationsDirFor(indexPath), genId);
    expect(await fsp.stat(path.join(genDir, "index.idx"))).toBeDefined();
    expect(await fsp.stat(path.join(genDir, "manifest.json"))).toBeDefined();

    // readIndexManifest reads through the generation pointer
    const read = await readIndexManifest(indexPath);
    expect(read).not.toBeNull();
    expect(read?.embeddingModelId).toBe("test-model");
    expect(read?.files["main.ts"]?.chunks).toBe(1);
  });
});
