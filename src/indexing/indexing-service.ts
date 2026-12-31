import * as fsp from "fs/promises";
import * as crypto from "crypto";
import * as path from "path";
import { champConfigDir } from "../config/home";
import {
  checkManifestFreshness,
  ignoreFingerprint,
  indexingIgnorePatterns,
  INDEX_MANIFEST_VERSION,
  manifestPathFor,
  generationPointerPath,
  generationsDirFor,
  readIndexManifest,
  sha256,
  writeManifestFile,
  type IndexFileState,
  type IndexManifest,
} from "./index-manifest";
import { EmbeddingService, embeddingCacheIdentity } from "./embedding-service";
import { VectorStore, type VectorSearchResult } from "./vector-store";
import { ChunkingService } from "./chunking-service";
import type { SmartRouter } from "../providers/smart-router";
import type { ChampConfig } from "../config/config-loader";

/** One chunk that could not be embedded, with the reason it was skipped. */
export interface ChunkFailure {
  filePath: string;
  chunkIndex: number;
  reason: string;
}

/** Honest accounting for an index build or replacement. */
export interface ReindexResult {
  attempted: number;
  indexed: number;
  failed: number;
  failures: ChunkFailure[];
}

export interface IndexingStats extends ReindexResult {
  filesIndexed: number;
  chunksIndexed: number;
  embeddingModel: string;
  /** False when embeddings succeeded but persisting the index to disk failed. */
  persisted?: boolean;
  /** Disk persistence error message when `persisted === false`. */
  persistenceError?: string;
}

/** Distinct outcome so callers can report cancellation without claiming success. */
export class IndexingCancelledError extends Error {
  constructor() {
    super("Indexing cancelled");
    this.name = "IndexingCancelledError";
  }
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) throw new IndexingCancelledError();
}

export type IndexingLifecycleState =
  "ready" | "indexing" | "unavailable" | "persistence_failed";

export interface IndexingStatusSnapshot {
  state: IndexingLifecycleState;
  detail?: string;
  filesIndexed?: number;
}

function emptyReindexResult(): ReindexResult {
  return { attempted: 0, indexed: 0, failed: 0, failures: [] };
}

function failureReason(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** File extensions eligible for indexing (incremental watcher whitelist). */
const TEXT_EXTS = new Set([
  ".ts",
  ".tsx",
  ".js",
  ".jsx",
  ".mjs",
  ".cjs",
  ".py",
  ".go",
  ".rs",
  ".java",
  ".kt",
  ".swift",
  ".rb",
  ".php",
  ".cs",
  ".cpp",
  ".c",
  ".h",
  ".yaml",
  ".yml",
  ".json",
  ".toml",
  ".md",
  ".sh",
  ".bash",
  ".tf",
  ".hcl",
]);

const INDEXABLE_BASENAMES = new Set([
  "dockerfile",
  "containerfile",
  "makefile",
  "jenkinsfile",
]);

/** True when the file's extension or basename is part of the indexable whitelist. */
export function isIndexableTextFile(filePath: string): boolean {
  if (TEXT_EXTS.has(path.extname(filePath).toLowerCase())) {
    return true;
  }
  return INDEXABLE_BASENAMES.has(path.basename(filePath).toLowerCase());
}

/** Debounce window for persisting incremental index updates to disk. */
const SAVE_DEBOUNCE_MS = 500;

export class IndexingService {
  private embeddingService: EmbeddingService | null = null;
  private vectorStore: VectorStore;
  private chunkingService: ChunkingService;
  private embeddingModelId: string | null = null;
  private indexingPromise: Promise<IndexingStats | null> | null = null;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private fileStates = new Map<string, IndexFileState>();
  private manifestComplete = false;
  private statusSnapshot: IndexingStatusSnapshot = { state: "unavailable" };
  private statusListeners = new Set<(status: IndexingStatusSnapshot) => void>();
  private mutationQueue: Promise<void> = Promise.resolve();

  private enqueueMutation<T>(fn: () => Promise<T>): Promise<T> {
    const next = this.mutationQueue.then(fn, fn);
    this.mutationQueue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  private setStatus(status: IndexingStatusSnapshot): void {
    this.statusSnapshot = status;
    for (const listener of this.statusListeners) {
      try {
        listener(status);
      } catch {
        // Listener failures must never break indexing.
      }
    }
  }

  getStatus(): IndexingStatusSnapshot {
    return this.statusSnapshot;
  }

  onStatusChange(
    listener: (status: IndexingStatusSnapshot) => void,
  ): () => void {
    this.statusListeners.add(listener);
    return () => {
      this.statusListeners.delete(listener);
    };
  }

  constructor(
    private readonly workspaceRoot: string,
    private readonly smartRouter: SmartRouter,
    private readonly config: ChampConfig,
    /** Override the index cache directory (tests and `champ index`). */
    private readonly cacheDirectory?: string,
  ) {
    // embeddingModelId is not known until _initialize() resolves. The store
    // is replaced only once a complete new index has been built on disk.
    this.vectorStore = new VectorStore();
    this.chunkingService = new ChunkingService();
  }

  /**
   * Auto-detect an embedding model from discovered models, initialize
   * EmbeddingService, and kick off workspace indexing in the background.
   * Returns null silently if no embedding-capable model is available.
   * Safe to call multiple times — subsequent calls return the same promise.
   */
  initialize(
    options: { force?: boolean; signal?: AbortSignal } = {},
  ): Promise<IndexingStats | null> {
    if (options.signal?.aborted) {
      return Promise.reject(new IndexingCancelledError());
    }
    if (options.force) this.indexingPromise = null;
    if (this.indexingPromise) return this.indexingPromise;
    this.indexingPromise = this._initialize(
      options.force === true,
      options.signal,
    ).catch((err: unknown) => {
      this.indexingPromise = null;
      this.setStatus({
        state: "unavailable",
        detail: failureReason(err),
      });
      throw err;
    });
    return this.indexingPromise;
  }

  private async _initialize(
    force = false,
    signal?: AbortSignal,
  ): Promise<IndexingStats | null> {
    throwIfAborted(signal);
    const embedding = this.resolveEmbedding();
    if (!embedding) {
      this.setStatus({
        state: "unavailable",
        detail: "no embedding model configured",
      });
      return null;
    }
    this.setStatus({ state: "indexing", detail: embedding.modelId });
    const { baseUrl, apiKey, modelId, providerFormat } = embedding;
    const previousModelId = this.embeddingModelId;
    this.embeddingModelId = modelId;
    // Bind the working store before loading so a cache built by another model
    // is rejected by VectorStore.load().
    this.vectorStore.setEmbeddingModelId(modelId);

    // Constructing the client does no network I/O. It lets cache identity and
    // freshness checks see the exact route before any embedding is generated.
    this.embeddingService = new EmbeddingService(providerFormat, {
      baseUrl,
      apiKey,
      model: modelId,
    });

    // Try to reuse a recently persisted index BEFORE any provider traffic so
    // warm sessions cost zero embedding calls. tryLoadIndex only swaps in the
    // working store once the persisted store has loaded successfully.
    if (!force && this.config.indexing?.enabled !== false) {
      const loaded = await this.tryLoadIndex();
      throwIfAborted(signal);
      if (loaded) {
        await this.embeddingService.loadCache();
        throwIfAborted(signal);
        const filesIndexed = this.vectorStore.filePaths().length;
        this.setStatus({
          state: "ready",
          detail: modelId,
          filesIndexed,
        });
        return {
          attempted: 0,
          indexed: this.vectorStore.size(),
          failed: 0,
          failures: [],
          filesIndexed,
          chunksIndexed: this.vectorStore.size(),
          embeddingModel: modelId,
        };
      }
    }

    // Load the content-hash embedding cache to skip redundant API calls.
    await this.embeddingService.loadCache();
    throwIfAborted(signal);

    // Verify the model actually responds before replacing the old index.
    try {
      await this.embeddingService.embed("ping");
    } catch (err) {
      console.warn(
        `Champ: embedding model "${modelId}" did not respond — skipping indexing`,
      );
      this.embeddingService = null;
      this.embeddingModelId = previousModelId;
      this.vectorStore.setEmbeddingModelId(previousModelId ?? null);
      this.setStatus({
        state: "unavailable",
        detail: `embedding model "${modelId}" unreachable: ${failureReason(err)}`,
      });
      return null;
    }

    throwIfAborted(signal);
    console.log(`Champ: indexing workspace with embedding model "${modelId}"…`);
    return this.indexWorkspace(signal);
  }

  /** True once an embedding model is confirmed working and index is ready. */
  isReady(): boolean {
    return this.embeddingService !== null && this.vectorStore.size() > 0;
  }

  /** The detected embedding model id, or null if none available. */
  getEmbeddingModel(): string | null {
    return this.embeddingModelId;
  }

  /**
   * Semantic search over the indexed workspace.
   * Returns empty array if the index is not ready.
   *
   * @param topK - Maximum number of results to return before filtering.
   * @param minSimilarity - Minimum similarity threshold (0–1). Results with
   *   a similarity score below this value are dropped. Default 0.65 prevents
   *   irrelevant chunks from polluting small model context windows.
   */
  async search(
    query: string,
    topK = 10,
    minSimilarity = 0.65,
  ): Promise<VectorSearchResult[]> {
    if (!this.embeddingService || this.vectorStore.size() === 0) return [];
    try {
      const queryVec = await this.embeddingService.embed(query);
      const results = this.vectorStore.search(queryVec, topK);
      return (await results).filter((r) => r.similarity >= minSimilarity);
    } catch {
      return [];
    }
  }

  /**
   * Re-index a single file. All chunks are embedded into a scratch store
   * first; only a fully successful build replaces the working index on disk.
   */
  async reindexFile(filePath: string): Promise<ReindexResult> {
    return this.enqueueMutation(() => this._reindexFile(filePath));
  }

  private async _reindexFile(filePath: string): Promise<ReindexResult> {
    const result = emptyReindexResult();
    if (!this.embeddingService) return result;
    const replacingPersistedIndex = await this.hasPersistedIndex();
    let content: string;
    try {
      content = await fsp.readFile(filePath, "utf8");
    } catch (err) {
      result.attempted = 1;
      result.failed = 1;
      result.failures.push({
        filePath: this.relativeKey(filePath),
        chunkIndex: 0,
        reason: failureReason(err),
      });
      return result;
    }

    const staged = new VectorStore(
      ":memory:",
      this.embeddingModelId ?? undefined,
    );
    const embedded = await this.indexFile(filePath, content, staged);
    Object.assign(result, embedded);
    if (result.failed > 0) return result;

    const replacement = new VectorStore(
      ":memory:",
      this.embeddingModelId ?? undefined,
    );
    for (const entry of this.vectorStore.entries()) {
      if (entry.filePath !== filePath) replacement.upsert(entry);
    }
    for (const entry of staged.entries()) replacement.upsert(entry);

    const key = this.relativeKey(filePath);
    const fileStates = new Map(this.fileStates);
    fileStates.set(key, {
      sha256: sha256(content),
      size: Buffer.byteLength(content),
      chunks: result.indexed,
    });

    if (replacingPersistedIndex) {
      // Replacing an existing recovery point must be atomic: never publish a
      // new in-memory index unless its files reached disk first.
      try {
        await this.replaceIndexFiles(
          replacement,
          this.buildManifest(replacement, fileStates),
        );
      } catch (err) {
        result.failed++;
        result.failures.push({
          filePath: key,
          chunkIndex: -1,
          reason: `index persist failed: ${failureReason(err)}`,
        });
        this.setStatus({
          state: "persistence_failed",
          detail: failureReason(err),
          filesIndexed: this.vectorStore.filePaths().length,
        });
        return result;
      }
    }

    this.vectorStore.replaceAll(replacement.entries());
    this.fileStates = fileStates;
    if (replacingPersistedIndex) {
      this.manifestComplete = true;
    } else {
      this.scheduleSaveIndex();
    }
    return result;
  }

  /**
   * Remove every chunk belonging to a file (call on deletion).
   * @returns The number of chunks removed.
   */
  async deleteByFile(filePath: string): Promise<number> {
    return this.enqueueMutation(async () => {
      if (!this.embeddingService) return 0;
      const removed = await this.vectorStore.deleteByFile(filePath);
      const key = this.relativeKey(filePath);
      const hadState = this.fileStates.delete(key);
      if (removed > 0 || hadState) this.scheduleSaveIndex();
      return removed;
    });
  }

  dispose(): void {
    if (this.saveTimer) {
      clearTimeout(this.saveTimer);
      this.saveTimer = null;
    }
    this.vectorStore.dispose();
  }

  // ── Private helpers ──────────────────────────────────────────────────

  /**
   * Resolve the embedding route without network I/O. An explicit model fixes
   * identity; the selected route still supplies base URL, key and wire format.
   */
  private resolveEmbedding(): {
    baseUrl: string;
    apiKey: string | undefined;
    modelId: string;
    providerFormat: "ollama" | "openai";
  } | null {
    const route = this.smartRouter.select("embedding");
    const explicitModel = this.config.indexing?.embeddingModel;
    if (!explicitModel && !route) return null;
    const provider =
      this.config.indexing?.embeddingProvider ??
      route?.model.providerType ??
      "ollama";
    const indexing = this.config.indexing;
    return {
      // Explicit indexing config wins over the router's discovered endpoint;
      // otherwise a remote embedding endpoint is silently replaced by the
      // Ollama localhost default (#140).
      baseUrl:
        indexing?.baseUrl ??
        route?.provider.config.baseUrl ??
        "http://localhost:11434",
      apiKey: indexing?.apiKey ?? route?.provider.config.apiKey,
      modelId: explicitModel ?? route!.model.id,
      providerFormat: provider === "ollama" ? "ollama" : "openai",
    };
  }

  private async indexWorkspace(signal?: AbortSignal): Promise<IndexingStats> {
    throwIfAborted(signal);
    const files = await this.collectFiles(
      this.workspaceRoot,
      indexingIgnorePatterns(this.config),
    );
    throwIfAborted(signal);
    const nextFileStates = new Map<string, IndexFileState>();
    const result = emptyReindexResult();
    // Build into a scratch store: the working index stays untouched until
    // every embedding has succeeded and the replacement files are on disk.
    const staged = new VectorStore(
      ":memory:",
      this.embeddingModelId ?? undefined,
    );
    let filesIndexed = 0;

    // Parallel indexing with concurrency limit (no external dependency).
    const CONCURRENCY = 6;
    let idx = 0;
    const next = async (): Promise<void> => {
      while (idx < files.length) {
        if (signal?.aborted) return;
        const i = idx++;
        const filePath = files[i];
        try {
          const content = await fsp.readFile(filePath, "utf8");
          const fileResult = await this.indexFile(
            filePath,
            content,
            staged,
            signal,
          );
          result.attempted += fileResult.attempted;
          result.indexed += fileResult.indexed;
          result.failed += fileResult.failed;
          result.failures.push(...fileResult.failures);
          if (fileResult.failed === 0) {
            nextFileStates.set(this.relativeKey(filePath), {
              sha256: sha256(content),
              size: Buffer.byteLength(content),
              chunks: fileResult.indexed,
            });
            if (fileResult.indexed > 0) filesIndexed++;
          }
        } catch (err) {
          if (err instanceof IndexingCancelledError) return;
          result.attempted++;
          result.failed++;
          result.failures.push({
            filePath: this.relativeKey(filePath),
            chunkIndex: 0,
            reason: failureReason(err),
          });
        }
      }
    };
    const workers = Array.from(
      { length: Math.min(CONCURRENCY, files.length) },
      () => next(),
    );
    await Promise.all(workers);
    throwIfAborted(signal);

    console.log(
      `Champ: indexed ${filesIndexed} files, ${result.indexed} chunks (${result.failed} failed)`,
    );

    if (result.failed > 0) {
      const first = result.failures[0]?.reason ?? "unknown error";
      throw new Error(
        `Refusing to publish an incomplete index (${result.failed} failure${result.failed === 1 ? "" : "s"}): ${first}`,
      );
    }

    const manifest = this.buildManifest(staged, nextFileStates);
    let persisted = false;
    let persistError: string | undefined;
    try {
      await this.replaceIndexFiles(staged, manifest);
      this.vectorStore.replaceAll(staged.entries());
      this.fileStates = nextFileStates;
      this.manifestComplete = true;
      persisted = true;
    } catch (err) {
      persistError = failureReason(err);
      console.warn(`Champ: could not persist index: ${persistError}`);
      (await this.embeddingService?.saveCache?.()) ?? Promise.resolve();
      const existingFileCount =
        typeof (this.vectorStore as { filePaths?: () => string[] })
          .filePaths === "function"
          ? this.vectorStore.filePaths().length
          : 0;
      this.setStatus({
        state: "persistence_failed",
        detail: persistError,
        filesIndexed: existingFileCount,
      });
      return {
        ...result,
        indexed: 0,
        failed: Math.max(result.failed, 1),
        failures: [
          ...result.failures,
          {
            filePath: this.relativeKey(this.indexCachePath()),
            chunkIndex: 0,
            reason: `index persistence failed: ${persistError}`,
          },
        ],
        filesIndexed: 0,
        chunksIndexed: 0,
        embeddingModel: this.embeddingModelId!,
        persisted: false,
        persistenceError: persistError,
      };
    }

    // Await both to prevent races with dispose().
    (await this.embeddingService?.saveCache()) ?? Promise.resolve();
    throwIfAborted(signal);

    if (persisted) {
      this.setStatus({
        state: "ready",
        detail: this.embeddingModelId ?? undefined,
        filesIndexed,
      });
    } else {
      this.setStatus({
        state: "persistence_failed",
        detail: persistError ?? "failed to persist index",
        filesIndexed: this.vectorStore.filePaths().length,
      });
    }

    return {
      ...result,
      filesIndexed,
      chunksIndexed: result.indexed,
      embeddingModel: this.embeddingModelId!,
      persisted: true,
    };
  }

  private indexCachePath(): string {
    const hash = crypto
      .createHash("sha1")
      .update(this.workspaceRoot)
      .digest("hex")
      .slice(0, 12);
    const dir = this.cacheDirectory ?? path.join(champConfigDir(), "index");
    return path.join(dir, `${hash}.idx`);
  }

  private async hasPersistedIndex(): Promise<boolean> {
    try {
      const cachePath = this.indexCachePath();
      if (
        await fsp
          .stat(cachePath)
          .then(() => true)
          .catch(() => false)
      ) {
        return true;
      }
      const pointer = generationPointerPath(cachePath);
      return await fsp
        .stat(pointer)
        .then(() => true)
        .catch(() => false);
    } catch {
      return false;
    }
  }

  private relativeKey(absolutePath: string): string {
    return path
      .relative(this.workspaceRoot, absolutePath)
      .split(path.sep)
      .join("/");
  }

  /**
   * Hash every indexable file in the workspace. Chunk counts are computed
   * only when needed (a full build or migration of a legacy cache).
   */
  private async scanWorkspaceFiles(
    withChunkCounts = false,
  ): Promise<Map<string, IndexFileState>> {
    const files = await this.collectFiles(
      this.workspaceRoot,
      indexingIgnorePatterns(this.config),
    );
    const states = new Map<string, IndexFileState>();
    for (const file of files) {
      try {
        const content = await fsp.readFile(file, "utf8");
        states.set(this.relativeKey(file), {
          sha256: sha256(content),
          size: Buffer.byteLength(content),
          chunks: withChunkCounts
            ? (await this.chunkingService.chunkFile(file, content)).length
            : 0,
        });
      } catch {
        // Skip files that disappeared or became unreadable during the scan.
      }
    }
    return states;
  }

  /** Full embedding-route identity, used to invalidate stale indexes. */
  private currentEmbeddingIdentity(): string | undefined {
    const route = this.resolveEmbedding();
    if (!route) return undefined;
    const service = this.embeddingService as unknown as {
      cacheIdentity?: () => string;
    } | null;
    if (typeof service?.cacheIdentity === "function") {
      return service.cacheIdentity();
    }
    // No service yet (indexStatus on a cold start): derive the same stable
    // route identity without an observed dimension.
    return embeddingCacheIdentity(
      route.providerFormat === "ollama" ? "ollama" : "openai",
      { baseUrl: route.baseUrl, model: route.modelId },
    );
  }

  /** Build a manifest for a fully staged store before it is published. */
  private buildManifest(
    store: VectorStore,
    states: Map<string, IndexFileState>,
  ): IndexManifest {
    const modelId = this.embeddingModelId ?? this.resolveEmbedding()?.modelId;
    const identity = this.currentEmbeddingIdentity();
    const dimensions = (
      this.embeddingService as unknown as {
        getDimensions?: () => number | null;
      } | null
    )?.getDimensions?.();
    return {
      version: INDEX_MANIFEST_VERSION,
      embeddingModelId: modelId ?? "unknown",
      ...(identity ? { embeddingIdentity: identity } : {}),
      ...(dimensions ? { embeddingDimension: dimensions } : {}),
      ignoreFingerprint: ignoreFingerprint(indexingIgnorePatterns(this.config)),
      chunkCount: store.size(),
      files: Object.fromEntries(states),
      createdAt: new Date().toISOString(),
    };
  }

  /**
   * Publish a fully built index and its manifest as one atomic generation.
   * On any failure the previous index and manifest remain in place.
   */
  private async replaceIndexFiles(
    store: VectorStore,
    manifest: IndexManifest,
  ): Promise<void> {
    const indexPath = this.indexCachePath();
    const manifestPath = manifestPathFor(indexPath);
    const genDirRoot = generationsDirFor(indexPath);
    const genId = `${Date.now()}-${crypto.randomUUID()}`;
    const genDir = path.join(genDirRoot, genId);
    await fsp.mkdir(genDir, { recursive: true });

    const genIndex = path.join(genDir, "index.idx");
    const genManifest = path.join(genDir, "manifest.json");

    try {
      await store.saveAtomic(genIndex);
      await writeManifestFile(genManifest, manifest);

      const pointerPath = generationPointerPath(indexPath);
      const tmpPointer = `${pointerPath}.tmp-${process.pid}-${crypto.randomUUID()}`;
      await fsp.writeFile(tmpPointer, genId, "utf8");
      await fsp.rename(tmpPointer, pointerPath);

      try {
        await fsp.copyFile(genIndex, indexPath);
        await fsp.copyFile(genManifest, manifestPath);
      } catch {
        // Authoritative pointer is swapped atomically
      }
    } catch (err) {
      await fsp.rm(genDir, { recursive: true, force: true }).catch(() => {});
      throw err;
    }
  }

  private async saveIndex(): Promise<void> {
    try {
      if (!this.manifestComplete) {
        // Migrating a pre-manifest cache: derive complete file state now so
        // an incremental update never writes a partial manifest.
        this.fileStates = await this.scanWorkspaceFiles(true);
      }
      if (this.vectorStore.size() === 0) {
        const indexPath = this.indexCachePath();
        await fsp.rm(indexPath, { force: true }).catch(() => {});
        await fsp
          .rm(manifestPathFor(indexPath), { force: true })
          .catch(() => {});
        await fsp
          .rm(generationPointerPath(indexPath), { force: true })
          .catch(() => {});
        await fsp
          .rm(generationsDirFor(indexPath), { recursive: true, force: true })
          .catch(() => {});
        this.manifestComplete = true;
        this.setStatus({
          state: "ready",
          detail: this.embeddingModelId ?? undefined,
          filesIndexed: 0,
        });
        return;
      }
      const manifest = this.buildManifest(this.vectorStore, this.fileStates);
      await this.replaceIndexFiles(this.vectorStore, manifest);
      this.manifestComplete = true;
      this.setStatus({
        state: "ready",
        detail: this.embeddingModelId ?? undefined,
        filesIndexed: this.vectorStore.filePaths().length,
      });
      console.log(
        `Champ: index persisted to disk (${this.vectorStore.size()} chunks)`,
      );
    } catch (err) {
      this.setStatus({
        state: "persistence_failed",
        detail: failureReason(err),
        filesIndexed: this.vectorStore.filePaths().length,
      });
    }
  }

  /**
   * Debounced persist of the index after incremental updates, so rapid
   * bursts of file saves coalesce into a single disk write.
   */
  private scheduleSaveIndex(): void {
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.saveTimer = setTimeout(() => {
      this.saveTimer = null;
      void this.saveIndex();
    }, SAVE_DEBOUNCE_MS);
  }

  /**
   * Try to load a previously saved index from disk. Content hashes decide
   * freshness when a manifest exists; caches written by older versions fall
   * back to the legacy mtime rule until they are rebuilt.
   */
  async tryLoadIndex(): Promise<boolean> {
    try {
      const cachePath = this.indexCachePath();
      let effectiveIndexPath = cachePath;
      const pointerPath = generationPointerPath(cachePath);
      try {
        const currentGenId = (await fsp.readFile(pointerPath, "utf8")).trim();
        if (currentGenId) {
          const genIndex = path.join(
            generationsDirFor(cachePath),
            currentGenId,
            "index.idx",
          );
          if (
            await fsp
              .stat(genIndex)
              .then(() => true)
              .catch(() => false)
          ) {
            effectiveIndexPath = genIndex;
          }
        }
      } catch {
        // Fall back to direct cachePath
      }
      const stat = await fsp.stat(effectiveIndexPath);
      const manifest = await readIndexManifest(cachePath);
      const modelId = this.embeddingModelId ?? this.resolveEmbedding()?.modelId;

      let currentFiles: Map<string, IndexFileState> | undefined;
      if (manifest && modelId) {
        currentFiles = await this.scanWorkspaceFiles();
        const identity = this.currentEmbeddingIdentity();
        const result = checkManifestFreshness(manifest, {
          modelId,
          ignoreFingerprint: ignoreFingerprint(
            indexingIgnorePatterns(this.config),
          ),
          files: currentFiles,
          ...(identity ? { embeddingIdentity: identity } : {}),
        });
        if (!result.fresh) {
          console.log(`Champ: rebuilding index — ${result.reason}`);
          return false;
        }
      } else if (Date.now() - stat.mtimeMs > 24 * 60 * 60 * 1000) {
        // Legacy cache without manifest: retain the old 24h safety net.
        return false;
      }

      const loaded = await this.vectorStore.load(effectiveIndexPath);
      if (loaded > 0) {
        if (manifest && currentFiles) {
          this.fileStates = new Map(
            [...currentFiles].map(([key, state]) => [
              key,
              { ...state, chunks: manifest.files[key]?.chunks ?? 0 },
            ]),
          );
          this.manifestComplete = true;
        }
        console.log(`Champ: loaded persisted index (${loaded} chunks)`);
        return true;
      }
    } catch {
      // Cache miss or stale — will re-index
    }
    return false;
  }

  /** Serve a human-readable status report without touching the provider. */
  async indexStatus(): Promise<{
    indexPath: string;
    model: string | null;
    files: number;
    chunks: number;
    lastIndexed: string | null;
    fresh: boolean;
    reason: string;
  }> {
    const indexPath = this.indexCachePath();
    const manifest = await readIndexManifest(indexPath);
    const modelId =
      this.embeddingModelId ?? this.resolveEmbedding()?.modelId ?? null;
    let lastIndexed: string | null = manifest?.createdAt ?? null;
    try {
      const stat = await fsp.stat(indexPath);
      lastIndexed ??= stat.mtime.toISOString();
    } catch {
      // No cache on disk.
    }
    if (!manifest) {
      return {
        indexPath,
        model: modelId,
        files: 0,
        chunks: 0,
        lastIndexed,
        fresh: false,
        reason: lastIndexed
          ? "legacy index without content manifest — run --rebuild"
          : "no persisted index",
      };
    }
    if (!modelId) {
      return {
        indexPath,
        model: manifest.embeddingModelId,
        files: Object.keys(manifest.files).length,
        chunks: manifest.chunkCount,
        lastIndexed,
        fresh: false,
        reason: "no embedding model configured",
      };
    }
    const identity = this.currentEmbeddingIdentity();
    const result = checkManifestFreshness(manifest, {
      modelId,
      ignoreFingerprint: ignoreFingerprint(indexingIgnorePatterns(this.config)),
      files: await this.scanWorkspaceFiles(),
      ...(identity ? { embeddingIdentity: identity } : {}),
    });
    return {
      indexPath,
      model: manifest.embeddingModelId,
      files: Object.keys(manifest.files).length,
      chunks: manifest.chunkCount,
      lastIndexed,
      fresh: result.fresh,
      reason: result.reason ?? "index is current",
    };
  }

  /**
   * Rebuild from scratch without discarding the working index first. The
   * replacement is built in memory and only swapped in once it is complete.
   */
  async rebuildIndex(): Promise<IndexingStats | null> {
    this.embeddingService = null;
    this.embeddingModelId = null;
    this.vectorStore = new VectorStore();
    this.fileStates.clear();
    this.manifestComplete = false;
    this.indexingPromise = null;
    return this.initialize({ force: true });
  }

  /** Remove the persisted index and its manifest. */
  async invalidateIndex(): Promise<void> {
    const indexPath = this.indexCachePath();
    await Promise.allSettled([
      fsp.unlink(indexPath),
      fsp.unlink(manifestPathFor(indexPath)),
      fsp.unlink(`${indexPath}.manifest.json`),
      fsp.unlink(generationPointerPath(indexPath)),
      fsp.rm(generationsDirFor(indexPath), { recursive: true, force: true }),
    ]);
    this.fileStates.clear();
    this.manifestComplete = false;
    this.setStatus({ state: "unavailable", detail: "index cleared" });
  }

  private async indexFile(
    filePath: string,
    content: string,
    store: VectorStore = this.vectorStore,
    signal?: AbortSignal,
  ): Promise<ReindexResult> {
    throwIfAborted(signal);
    const result = emptyReindexResult();
    if (!this.embeddingService) return result;
    const chunks = await this.chunkingService.chunkFile(filePath, content);
    result.attempted = chunks.length;
    for (let i = 0; i < chunks.length; i++) {
      throwIfAborted(signal);
      const chunk = chunks[i];
      try {
        const embedding = await this.embeddingService.embed(chunk.text);
        throwIfAborted(signal);
        store.upsert({
          filePath: chunk.filePath,
          chunkText: chunk.text,
          startLine: chunk.startLine,
          endLine: chunk.endLine,
          symbolName: chunk.symbolName,
          chunkType: chunk.chunkType,
          embedding: new Float32Array(embedding),
        });
        result.indexed++;
      } catch (err) {
        if (err instanceof IndexingCancelledError) throw err;
        result.failed++;
        result.failures.push({
          filePath: chunk.filePath ?? filePath,
          chunkIndex: i,
          reason: failureReason(err),
        });
      }
    }
    return result;
  }

  private async collectFiles(
    root: string,
    ignorePatterns: string[],
  ): Promise<string[]> {
    const results: string[] = [];

    const walk = async (dir: string): Promise<void> => {
      let entries: import("fs").Dirent[];
      try {
        entries = (await fsp.readdir(dir, {
          withFileTypes: true,
        })) as import("fs").Dirent[];
      } catch (err) {
        throw new Error(
          `Cannot read directory "${dir}": ${failureReason(err)}`,
        );
      }

      for (const entry of entries) {
        const name = entry.name.toString();
        const full = path.join(dir, name);
        const rel = path.relative(root, full);

        if (this.matchesIgnore(rel, ignorePatterns)) continue;

        if (entry.isDirectory()) {
          await walk(full);
        } else if (entry.isFile() && isIndexableTextFile(full)) {
          results.push(full);
        }
      }
    };

    await walk(root);
    return results;
  }

  private matchesIgnore(relPath: string, patterns: string[]): boolean {
    for (const pattern of patterns) {
      const p = pattern.replace(/\*\*/g, ".*").replace(/\*/g, "[^/]*");
      if (new RegExp(`^${p}$`).test(relPath)) return true;
      if (new RegExp(`(^|/)${p}(/|$)`).test(relPath)) return true;
    }
    return false;
  }
}
