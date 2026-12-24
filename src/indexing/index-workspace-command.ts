/**
 * Shared implementation of the `champ.indexWorkspace` command.
 *
 * Kept out of extension.ts so the command contract is testable without
 * activating VS Code. The host supplies progress, dialogs, the live indexing
 * service, and a status refresh callback.
 */
import {
  IndexingCancelledError,
  type IndexingService,
  type IndexingStats,
} from "./indexing-service";

export interface IndexWorkspaceProgress {
  report(value: { message?: string; increment?: number }): void;
}

/** VS Code's cancellation token shape, kept structurally typed for tests. */
export interface IndexWorkspaceCancellationToken {
  readonly isCancellationRequested: boolean;
  onCancellationRequested(listener: () => void): { dispose(): void };
}

export interface IndexWorkspaceCommandDeps {
  getService: () => IndexingService | undefined;
  ensureService?: () => Promise<IndexingService | undefined>;
  withProgress: (
    options: { title: string; cancellable?: boolean },
    task: (
      progress: IndexWorkspaceProgress,
      token?: IndexWorkspaceCancellationToken,
    ) => Promise<void>,
  ) => Promise<void>;
  showInformation: (message: string) => Promise<void> | void;
  showWarning: (message: string) => Promise<void> | void;
  showError: (message: string) => Promise<void> | void;
  refreshStatus: (stats: IndexingStats | null) => void;
  /** `null` means the operator cancelled the Quick Pick. */
  chooseRebuild?: () => Promise<boolean | null>;
  /**
   * When set and returns a path, workspace mutate runs via bundled native
   * `champ index` (MR-3); TS `initialize` then loads the on-disk index only.
   */
  getNativeChampBinary?: () => string | undefined;
  runNativeIndexRebuild?: (
    binary: string,
    opts: { clear?: boolean; signal?: AbortSignal },
  ) => Promise<void>;
}

function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Execute one `champ.indexWorkspace` invocation. */
export async function executeIndexWorkspaceCommand(
  deps: IndexWorkspaceCommandDeps,
): Promise<void> {
  try {
    const service =
      deps.getService() ?? (await deps.ensureService?.()) ?? undefined;
    if (!service) {
      await deps.showWarning("Champ: no workspace open.");
      deps.refreshStatus(null);
      return;
    }

    const choice = deps.chooseRebuild ? await deps.chooseRebuild() : false;
    if (choice === null) return;
    const rebuild = choice === true;

    await deps.withProgress(
      { title: "Champ: Indexing workspace", cancellable: true },
      async (progress, token) => {
        const controller = new AbortController();
        const subscription = token?.onCancellationRequested(() =>
          controller.abort(),
        );
        try {
          if (token?.isCancellationRequested || controller.signal.aborted) {
            controller.abort();
            throw new IndexingCancelledError();
          }
          const nativeBinary = deps.getNativeChampBinary?.();
          const runNative = deps.runNativeIndexRebuild;
          const useNative = Boolean(nativeBinary && runNative);

          progress.report({
            message:
              useNative && rebuild
                ? "Rebuilding index via native champ…"
                : useNative
                  ? "Updating index via native champ…"
                  : rebuild
                    ? "Rebuilding index from scratch…"
                    : "Initializing embedding model…",
          });

          if (useNative && nativeBinary && runNative) {
            await runNative(nativeBinary, {
              clear: rebuild,
              signal: controller.signal,
            });
          }

          const stats = await service.initialize({
            force: useNative ? false : rebuild,
            signal: controller.signal,
          });
          if (token?.isCancellationRequested || controller.signal.aborted) {
            throw new IndexingCancelledError();
          }
          if (!stats || !service.getEmbeddingModel()) {
            await deps.showWarning(
              "Champ: no working embedding model is available. Configure an embedding model before indexing the workspace.",
            );
            deps.refreshStatus(null);
            return;
          }

          if (stats.persisted === false) {
            await deps.showError(
              `Champ: indexing failed: could not persist index: ${stats.persistenceError ?? "unknown error"}`,
            );
            deps.refreshStatus(null);
            return;
          }

          progress.report({
            message: `Indexed ${stats.filesIndexed} files, ${stats.chunksIndexed} chunks`,
          });
          await deps.showInformation(
            `Champ: indexed ${stats.filesIndexed} files, ${stats.chunksIndexed} chunks with ${stats.embeddingModel}.`,
          );
          deps.refreshStatus(stats);
        } finally {
          subscription?.dispose();
        }
      },
    );
  } catch (err) {
    if (
      err instanceof IndexingCancelledError ||
      (err instanceof DOMException && err.name === "AbortError")
    ) {
      await deps.showWarning(
        "Champ: indexing cancelled. No completed index update was reported.",
      );
      deps.refreshStatus(null);
      return;
    }
    await deps.showError(`Champ: indexing failed: ${messageOf(err)}`);
    deps.refreshStatus(null);
  }
}
