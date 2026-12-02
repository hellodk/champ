/**
 * TDD for P1-7: a new edit batch for the same file must not inherit hunk
 * accept/reject state from the previous host-confirmed batch.
 */
import { describe, it, expect, beforeEach, vi } from "vitest";

type PanelModule =
  typeof import("../../../webview-ui/src/components/DiffOverlayPanel");

const EDIT = {
  type: "editSummary" as const,
  edits: [{ path: "src/a.ts", oldContent: "old", newContent: "new" }],
};

function dispatchBatch(batchId: string): void {
  window.dispatchEvent(
    new CustomEvent("champ:editSummary", {
      detail: { ...EDIT, batchId },
    }),
  );
}

describe("P1-7 DiffOverlayPanel batch-scoped hunk state", () => {
  let panel: PanelModule;

  beforeEach(async () => {
    vi.resetModules();
    panel = await import("../../../webview-ui/src/components/DiffOverlayPanel");
  });

  it("keys hunk state by batch id and file", () => {
    expect(panel.hunkStateKey("batch-1", "src/a.ts", 0)).not.toBe(
      panel.hunkStateKey("batch-2", "src/a.ts", 0),
    );
    expect(panel.hunkStateKey("batch-1", "src/a.ts", 0)).not.toBe(
      panel.hunkStateKey("batch-1", "src/b.ts", 0),
    );
  });

  it("drops stale hunk state when a new batch arrives for the same file", () => {
    dispatchBatch("batch-1");
    expect(panel.currentBatchId.value).toBe("batch-1");

    panel.hunkResolutions.value = new Map([
      [panel.hunkStateKey("batch-1", "src/a.ts", 0), "accepted" as const],
    ]);
    expect(
      panel.hunkResolutions.value.get(
        panel.hunkStateKey("batch-1", "src/a.ts", 0),
      ),
    ).toBe("accepted");

    dispatchBatch("batch-2");

    expect(panel.currentBatchId.value).toBe("batch-2");
    expect(panel.hunkResolutions.value.size).toBe(0);
    expect(
      panel.hunkResolutions.value.get(
        panel.hunkStateKey("batch-2", "src/a.ts", 0),
      ),
    ).toBeUndefined();
  });

  it("keeps hunk in pending state until host confirms resolution and rolls back on failure", async () => {
    const posted: unknown[] = [];
    (globalThis as Record<string, unknown>).acquireVsCodeApi = () => ({
      postMessage: (msg: unknown) => posted.push(msg),
    });

    vi.resetModules();
    const panel =
      await import("../../../webview-ui/src/components/DiffOverlayPanel");

    dispatchBatch("batch-confirm");

    const key = panel.hunkStateKey("batch-confirm", "src/a.ts", 0);
    expect(panel.hunkResolutions.value.get(key)).toBeUndefined();

    panel.hunkResolutions.value = new Map(panel.hunkResolutions.value).set(
      key,
      "pending",
    );
    expect(panel.hunkResolutions.value.get(key)).toBe("pending");

    // Failed confirmation clears pending resolution and records error
    window.dispatchEvent(
      new CustomEvent("champ:hunkResolutionResult", {
        detail: {
          batchId: "batch-confirm",
          filePath: "src/a.ts",
          line: 1,
          hunkIndex: 0,
          status: "failed",
          reason: "File modified on disk",
        },
      }),
    );

    expect(panel.hunkResolutions.value.get(key)).toBeUndefined();
    expect(panel.hunkErrors.value.get(key)).toBe("File modified on disk");

    // Accepted confirmation marks hunk accepted and clears error
    panel.hunkResolutions.value = new Map(panel.hunkResolutions.value).set(
      key,
      "pending",
    );
    window.dispatchEvent(
      new CustomEvent("champ:hunkResolutionResult", {
        detail: {
          batchId: "batch-confirm",
          filePath: "src/a.ts",
          line: 1,
          hunkIndex: 0,
          status: "accepted",
        },
      }),
    );

    expect(panel.hunkResolutions.value.get(key)).toBe("accepted");
    expect(panel.hunkErrors.value.get(key)).toBeUndefined();
  });
});
