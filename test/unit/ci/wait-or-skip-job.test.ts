import { describe, expect, it } from "vitest";
import { evaluateJobWaitState } from "../../../scripts/ci-wait-or-skip-job.mjs";

describe("ci-wait-or-skip-job", () => {
  const baseMs = Date.parse("2026-12-23T12:00:00Z");

  it("passes when job completed with success or skipped", () => {
    expect(
      evaluateJobWaitState(
        { status: "completed", conclusion: "success" },
        baseMs + 5_000,
        baseMs,
        180,
      ).action,
    ).toBe("pass");

    expect(
      evaluateJobWaitState(
        { status: "completed", conclusion: "skipped" },
        baseMs + 5_000,
        baseMs,
        180,
      ).action,
    ).toBe("pass");
  });

  it("fails when job completed with failure or timed_out", () => {
    expect(
      evaluateJobWaitState(
        { status: "completed", conclusion: "failure" },
        baseMs + 5_000,
        baseMs,
        180,
      ).action,
    ).toBe("fail");

    expect(
      evaluateJobWaitState(
        { status: "completed", conclusion: "timed_out" },
        baseMs + 5_000,
        baseMs,
        180,
      ).action,
    ).toBe("fail");
  });

  it("waits while queued under 3 minutes and skips once queued >= 180s", () => {
    const queuedJob = {
      status: "queued",
      created_at: "2026-12-23T12:00:00Z",
    };

    expect(
      evaluateJobWaitState(queuedJob, baseMs + 120_000, baseMs, 180).action,
    ).toBe("wait");

    const skipped = evaluateJobWaitState(
      queuedJob,
      baseMs + 180_000,
      baseMs,
      180,
    );
    expect(skipped.action).toBe("skip");
    expect(skipped.reason).toContain("180s");
  });

  it("keeps waiting once a runner has picked up the job (in_progress)", () => {
    const runningJob = {
      status: "in_progress",
      created_at: "2026-12-23T12:00:00Z",
    };

    expect(
      evaluateJobWaitState(runningJob, baseMs + 600_000, baseMs, 180).action,
    ).toBe("wait");
  });
});
