/**
 * TDD: cancelling workspace indexing must stop scheduling work and must not
 * return a successful indexing result.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import * as fsp from "fs/promises";
import * as os from "os";
import * as path from "path";
import { EmbeddingService } from "@/indexing/embedding-service";
import {
  IndexingCancelledError,
  IndexingService,
} from "@/indexing/indexing-service";

const cleanup: string[] = [];
afterEach(async () => {
  vi.restoreAllMocks();
  await Promise.all(
    cleanup
      .splice(0)
      .map((dir) => fsp.rm(dir, { recursive: true, force: true })),
  );
});

describe("IndexingService cancellation", () => {
  it("stops file scheduling on abort and never reports success", async () => {
    const root = await fsp.mkdtemp(path.join(os.tmpdir(), "champ-cancel-"));
    cleanup.push(root);
    for (let i = 0; i < 20; i++) {
      await fsp.writeFile(
        path.join(root, `file-${i}.ts`),
        `export const x${i} = ${i};`,
      );
    }

    vi.spyOn(EmbeddingService.prototype, "embed").mockResolvedValue(
      new Float32Array([0.1, 0.2]),
    );
    vi.spyOn(EmbeddingService.prototype, "loadCache").mockResolvedValue();
    vi.spyOn(EmbeddingService.prototype, "saveCache").mockResolvedValue();

    const router = { select: vi.fn(() => null) };
    const config = {
      indexing: { embeddingModel: "test-embed", baseUrl: "http://localhost:1" },
    };
    const service = new IndexingService(
      root,
      router as never,
      config as never,
      path.join(root, "cache"),
    );

    const controller = new AbortController();
    const indexFile = vi
      .spyOn(service as never, "indexFile")
      .mockImplementation(async () => {
        controller.abort();
        return { attempted: 1, indexed: 1, failed: 0, failures: [] };
      });

    await expect(
      service.initialize({ signal: controller.signal }),
    ).rejects.toBeInstanceOf(IndexingCancelledError);

    expect(indexFile).toHaveBeenCalled();
    expect(indexFile.mock.calls.length).toBeLessThan(20);
    expect(service.isReady()).toBe(false);
  });

  it("checks cancellation supplied before initialization starts", async () => {
    const root = await fsp.mkdtemp(path.join(os.tmpdir(), "champ-cancel-"));
    cleanup.push(root);
    await fsp.writeFile(path.join(root, "a.ts"), "export const a = 1;");

    const controller = new AbortController();
    controller.abort();
    const router = { select: vi.fn(() => null) };
    const config = {
      indexing: { embeddingModel: "test-embed", baseUrl: "http://localhost:1" },
    };
    const service = new IndexingService(
      root,
      router as never,
      config as never,
      path.join(root, "cache"),
    );

    await expect(
      service.initialize({ signal: controller.signal }),
    ).rejects.toBeInstanceOf(IndexingCancelledError);
  });
});
