/**
 * TDD: `champ.indexWorkspace` must be a real command with progress, rebuild,
 * a useful report, explicit missing-embedding handling, and status refresh.
 */
import { describe, expect, it, vi } from "vitest";
import {
  IndexingCancelledError,
  type IndexingStats,
} from "@/indexing/indexing-service";
import {
  executeIndexWorkspaceCommand,
  type IndexWorkspaceCommandDeps,
  type IndexWorkspaceProgress,
} from "@/indexing/index-workspace-command";

const STATS: IndexingStats = {
  attempted: 48,
  indexed: 48,
  failed: 0,
  failures: [],
  filesIndexed: 12,
  chunksIndexed: 48,
  embeddingModel: "nomic-embed-text",
};

function harness(overrides: Partial<IndexWorkspaceCommandDeps> = {}) {
  const progress: IndexWorkspaceProgress = { report: vi.fn() };
  const listeners = new Set<() => void>();
  const token = {
    isCancellationRequested: false,
    onCancellationRequested: (listener: () => void) => {
      listeners.add(listener);
      return { dispose: () => listeners.delete(listener) };
    },
  };
  const cancel = (): void => {
    token.isCancellationRequested = true;
    for (const listener of [...listeners]) listener();
  };
  const service = {
    initialize: vi.fn(async () => STATS),
    getEmbeddingModel: vi.fn(() => STATS.embeddingModel),
  };
  const deps: IndexWorkspaceCommandDeps = {
    getService: () => service as never,
    withProgress: async (_options, task) => task(progress, token as never),
    showInformation: vi.fn(async () => undefined),
    showWarning: vi.fn(async () => undefined),
    showError: vi.fn(async () => undefined),
    refreshStatus: vi.fn(),
    chooseRebuild: async () => false,
    ...overrides,
  };
  return { deps, progress, service, token, cancel };
}

describe("executeIndexWorkspaceCommand", () => {
  it("initializes the index with progress and reports files, chunks and model", async () => {
    const { deps, progress, service } = harness();

    await executeIndexWorkspaceCommand(deps);

    expect(service.initialize).toHaveBeenCalledWith(
      expect.objectContaining({
        force: false,
        signal: expect.any(AbortSignal),
      }),
    );
    expect(progress.report).toHaveBeenCalledWith({
      message: "Initializing embedding model…",
    });
    expect(progress.report).toHaveBeenCalledWith({
      message: "Indexed 12 files, 48 chunks",
    });
    expect(deps.showInformation).toHaveBeenCalledWith(
      "Champ: indexed 12 files, 48 chunks with nomic-embed-text.",
    );
    expect(deps.refreshStatus).toHaveBeenCalledWith(STATS);
    expect(deps.showWarning).not.toHaveBeenCalled();
  });

  it("rebuilds from scratch when selected", async () => {
    const { deps, service } = harness({ chooseRebuild: async () => true });

    await executeIndexWorkspaceCommand(deps);

    expect(service.initialize).toHaveBeenCalledWith(
      expect.objectContaining({ force: true, signal: expect.any(AbortSignal) }),
    );
    expect(deps.refreshStatus).toHaveBeenCalledWith(STATS);
  });

  it("uses native champ index rebuild then loads without TS mutate", async () => {
    const runNativeIndexRebuild = vi.fn(async () => undefined);
    const { deps, service, progress } = harness({
      chooseRebuild: async () => true,
      getNativeChampBinary: () => "/tmp/champ",
      runNativeIndexRebuild,
    });

    await executeIndexWorkspaceCommand(deps);

    expect(runNativeIndexRebuild).toHaveBeenCalledWith(
      "/tmp/champ",
      expect.objectContaining({ clear: true, signal: expect.any(AbortSignal) }),
    );
    expect(service.initialize).toHaveBeenCalledWith(
      expect.objectContaining({
        force: false,
        signal: expect.any(AbortSignal),
      }),
    );
    expect(progress.report).toHaveBeenCalledWith({
      message: "Rebuilding index via native champ…",
    });
  });

  it("reports a missing embedding model without claiming success", async () => {
    const initialize = vi.fn(async () => null);
    const { deps } = harness({
      getService: () =>
        ({ initialize, getEmbeddingModel: () => null }) as never,
    });

    await executeIndexWorkspaceCommand(deps);

    expect(deps.showWarning).toHaveBeenCalledWith(
      expect.stringContaining("embedding model"),
    );
    expect(deps.showInformation).not.toHaveBeenCalled();
    expect(deps.refreshStatus).toHaveBeenCalledWith(null);
  });

  it("warns when no workspace service is available", async () => {
    const { deps } = harness({ getService: () => undefined });

    await executeIndexWorkspaceCommand(deps);

    expect(deps.showWarning).toHaveBeenCalledWith("Champ: no workspace open.");
    expect(deps.refreshStatus).toHaveBeenCalledWith(null);
  });

  it("surfaces initialization failures", async () => {
    const { deps } = harness({
      getService: () =>
        ({
          initialize: vi.fn(async () => {
            throw new Error("embedding provider offline");
          }),
          getEmbeddingModel: () => null,
        }) as never,
    });

    await executeIndexWorkspaceCommand(deps);

    expect(deps.showError).toHaveBeenCalledWith(
      "Champ: indexing failed: embedding provider offline",
    );
    expect(deps.refreshStatus).toHaveBeenCalledWith(null);
  });

  it("exposes index persistence failures as errors in the UI", async () => {
    const { deps } = harness({
      getService: () =>
        ({
          initialize: vi.fn(async () => ({
            attempted: 2,
            indexed: 0,
            failed: 1,
            failures: [],
            filesIndexed: 0,
            chunksIndexed: 0,
            embeddingModel: "nomic-embed-text",
            persisted: false,
            persistenceError: "EACCES: permission denied",
          })),
          getEmbeddingModel: () => "nomic-embed-text",
        }) as never,
    });

    await executeIndexWorkspaceCommand(deps);

    expect(deps.showError).toHaveBeenCalledWith(
      expect.stringContaining("EACCES: permission denied"),
    );
    expect(deps.showInformation).not.toHaveBeenCalled();
    expect(deps.refreshStatus).toHaveBeenCalledWith(null);
  });
});

describe("executeIndexWorkspaceCommand cancellation", () => {
  it("passes an AbortSignal into the indexing service", async () => {
    const initialize = vi.fn(async () => STATS);
    const { deps } = harness({
      getService: () =>
        ({
          initialize,
          getEmbeddingModel: () => STATS.embeddingModel,
        }) as never,
    });

    await executeIndexWorkspaceCommand(deps);

    expect(initialize).toHaveBeenCalledWith(
      expect.objectContaining({
        force: false,
        signal: expect.any(AbortSignal),
      }),
    );
  });

  it("stops reporting success when cancellation is requested mid-flight", async () => {
    let cancelNow = (): void => undefined;
    const initialize = vi.fn(async ({ signal }: { signal: AbortSignal }) => {
      cancelNow();
      await new Promise<void>((resolve) => setImmediate(resolve));
      expect(signal.aborted).toBe(true);
      return STATS;
    });
    const progress: IndexWorkspaceProgress = { report: vi.fn() };
    const listeners = new Set<() => void>();
    const token = {
      isCancellationRequested: false,
      onCancellationRequested: (listener: () => void) => {
        listeners.add(listener);
        return { dispose: () => listeners.delete(listener) };
      },
    };
    const deps: IndexWorkspaceCommandDeps = {
      getService: () =>
        ({
          initialize,
          getEmbeddingModel: () => STATS.embeddingModel,
        }) as never,
      withProgress: async (_options, task) => {
        cancelNow = () => {
          token.isCancellationRequested = true;
          for (const listener of [...listeners]) listener();
        };
        await task(progress, token as never);
      },
      showInformation: vi.fn(async () => undefined),
      showWarning: vi.fn(async () => undefined),
      showError: vi.fn(async () => undefined),
      refreshStatus: vi.fn(),
      chooseRebuild: async () => false,
    };

    await expect(executeIndexWorkspaceCommand(deps)).resolves.toBeUndefined();

    expect(initialize).toHaveBeenCalled();
    expect(deps.showInformation).not.toHaveBeenCalled();
    expect(deps.showWarning).toHaveBeenCalledWith(
      expect.stringContaining("cancelled"),
    );
    expect(deps.showError).not.toHaveBeenCalled();
  });

  it("reports service cancellation distinctly from success and failure", async () => {
    const { deps } = harness({
      getService: () =>
        ({
          initialize: async () => {
            throw new IndexingCancelledError();
          },
          getEmbeddingModel: () => null,
        }) as never,
    });

    await executeIndexWorkspaceCommand(deps);

    expect(deps.showWarning).toHaveBeenCalledWith(
      expect.stringContaining("cancelled"),
    );
    expect(deps.showInformation).not.toHaveBeenCalled();
    expect(deps.showError).not.toHaveBeenCalled();
  });
});
