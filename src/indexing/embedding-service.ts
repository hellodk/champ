/**
 * EmbeddingService: generate vector embeddings from text via LLM APIs.
 *
 * Supports two provider formats:
 *   - **ollama**: POST /api/embeddings  → { embedding: number[] }
 *   - **openai**: POST /v1/embeddings   → { data: [{ embedding: number[] }] }
 *
 * The openai format also covers OpenAI-compatible endpoints (vLLM,
 * llama.cpp with --embedding, etc.).
 *
 * Includes a content-hash embedding cache: identical text strings return
 * cached vectors without hitting the API. Cache keys are scoped by provider,
 * endpoint, model, dimension and options so two endpoints serving the same
 * model id can never share vectors. The cache is LRU-evicted at 10K entries.
 * Disk format is binary (JSON-free header + raw Float32 bytes) for fast load.
 */
import * as crypto from "node:crypto";
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { champConfigDir } from "../config/home";

export type EmbeddingProvider =
  | "ollama"
  | "openai"
  | "vllm"
  | "openai-compatible";

export interface EmbeddingConfig {
  baseUrl: string;
  model: string;
  apiKey?: string;
  /** Expected vector dimension; responses of any other length are rejected. */
  dimensions?: number;
  /** Embedding-specific decode options that affect the produced vectors. */
  options?: Record<string, unknown>;
  /** Per-request timeout in ms. Default: 30000. */
  timeoutMs?: number;
}

/** Maximum cache entries before LRU eviction. */
const MAX_CACHE_ENTRIES = 10_000;
const DEFAULT_EMBEDDING_TIMEOUT_MS = 30_000;

function sha256(text: string): string {
  return crypto.createHash("sha256").update(text).digest("hex");
}

/** Hashed filename for an embedding identity to prevent path escape or unsafe chars. */
export function embeddingCacheFilename(identity: string): string {
  return `${sha256(identity)}.bin`;
}

/**
 * Stable identity for an embedding route. Never include the API key: it is a
 * secret and does not change the produced vectors.
 */
export function embeddingCacheIdentity(
  provider: EmbeddingProvider,
  config: Pick<EmbeddingConfig, "baseUrl" | "model" | "dimensions" | "options">,
  resolvedDimension?: number | null,
): string {
  const identity = {
    provider,
    baseUrl: config.baseUrl.replace(/\/+$/, ""),
    model: config.model,
    dimensions: config.dimensions ?? resolvedDimension ?? "auto",
    options: config.options ?? {},
  };
  return `${provider}:${config.model}:${sha256(JSON.stringify(identity))}`;
}

export class EmbeddingService {
  private dimensions: number | null = null;
  /** LRU cache: most-recently-used at the end, evict from front. */
  private cache = new Map<string, Float32Array>();

  constructor(
    private readonly provider: EmbeddingProvider,
    private readonly config: EmbeddingConfig,
  ) {
    this.dimensions = config.dimensions ?? null;
  }

  /**
   * Stable identity for this route. The observed vector dimension is reported
   * separately so a warm start can match a manifest before any network call.
   */
  cacheIdentity(): string {
    return embeddingCacheIdentity(this.provider, this.config);
  }

  /** Cache key for one text under this exact embedding route. */
  cacheKeyFor(text: string): string {
    return `${embeddingCacheIdentity(this.provider, this.config)}:${sha256(text)}`;
  }

  /**
   * Embed a single text string. Returns a Float32Array of the
   * embedding vector. Uses the content-hash cache to skip redundant
   * API calls for identical text.
   */
  async embed(text: string): Promise<Float32Array> {
    const cacheKey = this.cacheKeyFor(text);
    const cached = this.cache.get(cacheKey);
    if (cached) {
      // Move to end (most recently used) by re-inserting
      this.cache.delete(cacheKey);
      this.cache.set(cacheKey, cached);
      return cached;
    }

    let vec: Float32Array;
    if (this.provider === "ollama") {
      vec = await this.embedOllama(text);
    } else {
      vec = await this.embedOpenAI(text);
    }

    // LRU eviction: remove oldest entry when at capacity
    if (this.cache.size >= MAX_CACHE_ENTRIES) {
      const oldest = this.cache.keys().next().value;
      if (oldest !== undefined) this.cache.delete(oldest);
    }

    this.cache.set(cacheKey, vec);
    return vec;
  }

  /**
   * Embed multiple texts. For Ollama (which doesn't support batch),
   * this calls embed() sequentially. For OpenAI-compatible endpoints,
   * batch could be done in one call but we keep it simple for now.
   */
  async embedBatch(texts: string[]): Promise<Float32Array[]> {
    const results: Float32Array[] = [];
    for (const text of texts) {
      results.push(await this.embed(text));
    }
    return results;
  }

  /**
   * Returns the embedding dimension after at least one embed() call,
   * or the configured dimension before then. Null when neither is known.
   */
  getDimensions(): number | null {
    return this.dimensions;
  }

  /** Run a network operation with an explicit deadline. */
  private async withTimeout<T>(
    work: (signal: AbortSignal) => Promise<T>,
  ): Promise<T> {
    const timeoutMs = this.config.timeoutMs ?? DEFAULT_EMBEDDING_TIMEOUT_MS;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    try {
      return await work(controller.signal);
    } catch (err) {
      if (controller.signal.aborted) {
        throw new Error(
          `Embedding request timed out after ${timeoutMs}ms: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
      throw err;
    } finally {
      clearTimeout(timer);
    }
  }

  /** Validate and convert a raw response vector, pinning the dimension. */
  private toVector(raw: unknown): Float32Array {
    if (
      !Array.isArray(raw) ||
      raw.length === 0 ||
      raw.some((n) => typeof n !== "number" || !Number.isFinite(n))
    ) {
      throw new Error("Embedding response did not contain a numeric vector");
    }
    const expected = this.config.dimensions ?? this.dimensions;
    if (expected != null && expected !== raw.length) {
      throw new Error(
        `Embedding dimension mismatch: expected ${expected}, received ${raw.length}`,
      );
    }
    const vec = new Float32Array(raw);
    this.dimensions = vec.length;
    return vec;
  }

  /**
   * Load cached embeddings from disk. Silently skips on any error.
   * Only loads entries whose vector dimension matches the current model.
   * Tries binary format first, falls back to JSON for backward compat.
   */
  async loadCache(): Promise<void> {
    try {
      const cacheDir = path.join(champConfigDir(), "embed-cache");
      const identity = embeddingCacheIdentity(this.provider, this.config);
      // Primary: hashed filename prevents directory traversal and invalid filename characters
      try {
        await this.loadCacheBin(
          path.join(cacheDir, embeddingCacheFilename(identity)),
          false,
        );
        return;
      } catch {
        // Fall through to legacy formats
      }

      const isContainedBasename = (name: string): boolean => {
        if (!name || typeof name !== "string") return false;
        if (
          name.includes("/") ||
          name.includes("\\") ||
          name.includes("\0") ||
          name.includes("..")
        ) {
          return false;
        }
        const resolved = path.resolve(cacheDir, name);
        const resolvedCacheDir = path.resolve(cacheDir);
        return resolved.startsWith(resolvedCacheDir + path.sep);
      };

      if (isContainedBasename(`${identity}.bin`)) {
        try {
          await this.loadCacheBin(
            path.join(cacheDir, `${identity}.bin`),
            false,
          );
          return;
        } catch {
          // Fall through to legacy model-only files.
        }
      }

      if (isContainedBasename(`${this.config.model}.bin`)) {
        try {
          await this.loadCacheBin(
            path.join(cacheDir, `${this.config.model}.bin`),
            true,
          );
          return;
        } catch {
          // Fall through to legacy JSON format.
        }
      }

      if (isContainedBasename(`${this.config.model}.json`)) {
        const raw = await fs.readFile(
          path.join(cacheDir, `${this.config.model}.json`),
          "utf-8",
        );
        const entries = JSON.parse(raw) as Array<[string, number[]]>;
        this.loadCacheEntries(
          entries.map(([key, arr]) => ({ key: this.remapLegacyKey(key), arr })),
        );
      }
    } catch {
      // Cache miss — cold start
    }
  }

  /** Load from binary cache file. */
  private async loadCacheBin(
    binPath: string,
    legacyKeys: boolean,
  ): Promise<void> {
    const buf = await fs.readFile(binPath);
    const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
    let offset = 0;
    const dim = view.getUint32(offset, true);
    offset += 4;
    const count = view.getUint32(offset, true);
    offset += 4;
    if (
      dim === 0 ||
      count > MAX_CACHE_ENTRIES ||
      buf.byteLength < 8 + count * (2 + dim * 4)
    ) {
      throw new Error("invalid embedding cache header");
    }
    const expected = this.config.dimensions ?? this.dimensions;
    if (expected != null && dim !== expected) {
      throw new Error("embedding cache dimension mismatch");
    }
    const entries: Array<{ key: string; arr: number[] }> = [];
    for (let i = 0; i < count; i++) {
      const keyLen = view.getUint16(offset, true);
      offset += 2;
      const keyBytes = buf.subarray(offset, offset + keyLen);
      offset += keyLen;
      const key = new TextDecoder().decode(keyBytes);
      const arr: number[] = [];
      for (let j = 0; j < dim; j++) {
        arr.push(view.getFloat32(offset, true));
        offset += 4;
      }
      entries.push({ key: legacyKeys ? this.remapLegacyKey(key) : key, arr });
    }
    this.loadCacheEntries(entries);
  }

  private remapLegacyKey(key: string): string {
    const legacyPrefix = `${this.config.model}:`;
    if (!key.startsWith(legacyPrefix)) return key;
    return `${embeddingCacheIdentity(this.provider, this.config)}:${key.slice(legacyPrefix.length)}`;
  }

  private loadCacheEntries(
    entries: Array<{ key: string; arr: number[] }>,
  ): void {
    let expected = this.config.dimensions ?? this.dimensions;
    if (expected === null) {
      expected = entries.find((e) => e.arr.length > 0)?.arr.length ?? null;
      if (expected !== null) this.dimensions = expected;
    }
    for (const { key, arr } of entries) {
      if (expected !== null && arr.length !== expected) continue;
      this.cache.set(key, new Float32Array(arr));
    }
  }

  /**
   * Persist the embedding cache to disk in binary format for fast load.
   * Format: [dim:u32][count:u32]...[keyLen:u16][key bytes][vec:dim × f32]
   * Best-effort — never throws.
   */
  async saveCache(): Promise<void> {
    try {
      const cacheDir = path.join(champConfigDir(), "embed-cache");
      await fs.mkdir(cacheDir, { recursive: true });
      const identity = embeddingCacheIdentity(this.provider, this.config);
      const binPath = path.join(cacheDir, embeddingCacheFilename(identity));
      const dim = this.dimensions ?? 0;
      if (dim === 0 || this.cache.size === 0) return;

      const encoder = new TextEncoder();
      const keyBuffers: Array<{ buf: Uint8Array; key: string }> = [];
      for (const key of this.cache.keys()) {
        keyBuffers.push({ buf: encoder.encode(key), key });
      }
      const totalBytes = keyBuffers.reduce(
        (sum, { buf }) => sum + 2 + buf.length + dim * 4,
        8,
      );

      const buf = Buffer.alloc(totalBytes);
      const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
      let offset = 0;
      view.setUint32(offset, dim, true);
      offset += 4;
      view.setUint32(offset, keyBuffers.length, true);
      offset += 4;

      for (const { buf: kb, key } of keyBuffers) {
        view.setUint16(offset, kb.length, true);
        offset += 2;
        buf.set(kb, offset);
        offset += kb.length;
        const vec = this.cache.get(key)!;
        if (vec.length !== dim) continue;
        for (let j = 0; j < dim; j++) {
          view.setFloat32(offset, vec[j], true);
          offset += 4;
        }
      }

      await fs.writeFile(binPath, buf);
    } catch {
      // Persistence is best-effort
    }
  }

  /** Number of cached embeddings. */
  cacheSize(): number {
    return this.cache.size;
  }

  private async embedOllama(text: string): Promise<Float32Array> {
    const url = `${this.config.baseUrl.replace(/\/$/, "")}/api/embeddings`;
    return this.withTimeout(async (signal) => {
      const response = await fetch(url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          model: this.config.model,
          prompt: text,
        }),
        signal,
      });

      if (!response.ok) {
        throw new Error(
          `Ollama embedding failed: ${response.status} ${response.statusText}`,
        );
      }

      const data = (await response.json()) as { embedding: unknown };
      return this.toVector(data.embedding);
    });
  }

  private async embedOpenAI(text: string): Promise<Float32Array> {
    const url = `${this.config.baseUrl.replace(/\/$/, "")}/embeddings`;
    const headers: Record<string, string> = {
      "Content-Type": "application/json",
    };
    if (this.config.apiKey) {
      headers["Authorization"] = `Bearer ${this.config.apiKey}`;
    }

    return this.withTimeout(async (signal) => {
      const response = await fetch(url, {
        method: "POST",
        headers,
        body: JSON.stringify({
          model: this.config.model,
          input: text,
        }),
        signal,
      });

      if (!response.ok) {
        throw new Error(
          `OpenAI embedding failed: ${response.status} ${response.statusText}`,
        );
      }

      const data = (await response.json()) as {
        data: Array<{ embedding: unknown }>;
      };
      return this.toVector(data.data?.[0]?.embedding);
    });
  }
}
