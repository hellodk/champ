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
});
