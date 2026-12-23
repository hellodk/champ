/**
 * Wait for a peer job in the current GitHub Actions workflow run, or skip it
 * if it sits queued waiting for a runner/device for longer than MAX_QUEUE_SECS
 * (default: 180 seconds = 3 minutes).
 *
 * Exit codes:
 *   0 - target job succeeded, was skipped, or exceeded the queue-wait limit (skipped with warning)
 *   1 - target job ran and failed / timed out / was cancelled
 */
import path from "node:path";
import { fileURLToPath } from "node:url";

const DEFAULT_MAX_QUEUE_SECS = 180;
const DEFAULT_POLL_INTERVAL_SECS = 10;

/**
 * Pure decision function for unit testing.
 * @param {object | null | undefined} job - GitHub Actions job object from /actions/runs/{id}/jobs
 * @param {number} nowMs - Current epoch timestamp in ms
 * @param {number} startedPollingMs - Epoch timestamp when polling began
 * @param {number} maxQueueSecs - Max seconds a job may remain queued before skipping
 * @returns {{ action: "pass" | "fail" | "skip" | "wait", reason: string }}
 */
export function evaluateJobWaitState(
  job,
  nowMs,
  startedPollingMs,
  maxQueueSecs = DEFAULT_MAX_QUEUE_SECS,
) {
  if (!job) {
    const waitedSecs = Math.max(0, Math.floor((nowMs - startedPollingMs) / 1000));
    if (waitedSecs >= maxQueueSecs) {
      return {
        action: "skip",
        reason: `job not found / still unscheduled after ${waitedSecs}s (>= ${maxQueueSecs}s limit)`,
      };
    }
    return { action: "wait", reason: `job not yet listed (${waitedSecs}s)` };
  }

  if (job.status === "completed") {
    if (job.conclusion === "success" || job.conclusion === "skipped") {
      return {
        action: "pass",
        reason: `completed with conclusion=${job.conclusion}`,
      };
    }
    return {
      action: "fail",
      reason: `completed with conclusion=${job.conclusion ?? "unknown"}`,
    };
  }

  if (job.status === "in_progress") {
    return { action: "wait", reason: "job is in_progress on runner" };
  }

  // status is "queued", "waiting", "requested", or "pending"
  const createdMs = job.created_at ? Date.parse(job.created_at) : Number.NaN;
  const queueOriginMs = Number.isFinite(createdMs)
    ? Math.min(createdMs, startedPollingMs)
    : startedPollingMs;
  const queuedSecs = Math.max(0, Math.floor((nowMs - queueOriginMs) / 1000));

  if (queuedSecs >= maxQueueSecs) {
    return {
      action: "skip",
      reason: `status=${job.status} waiting for runner/device for ${queuedSecs}s (>= ${maxQueueSecs}s limit)`,
    };
  }

  return {
    action: "wait",
    reason: `status=${job.status} (${queuedSecs}s / ${maxQueueSecs}s)`,
  };
}

function parseArgs(argv) {
  const args = {
    jobName: "",
    maxQueueSecs: DEFAULT_MAX_QUEUE_SECS,
    pollIntervalSecs: DEFAULT_POLL_INTERVAL_SECS,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--job" && argv[i + 1]) {
      args.jobName = argv[++i];
    } else if (token === "--max-queue-secs" && argv[i + 1]) {
      const n = Number(argv[++i]);
      if (Number.isFinite(n) && n > 0) args.maxQueueSecs = n;
    } else if (token === "--poll-interval-secs" && argv[i + 1]) {
      const n = Number(argv[++i]);
      if (Number.isFinite(n) && n > 0) args.pollIntervalSecs = n;
    }
  }
  return args;
}

async function fetchJobByName(repo, runId, token, jobName) {
  const url = `https://api.github.com/repos/${repo}/actions/runs/${runId}/jobs?per_page=100`;
  const resp = await fetch(url, {
    headers: {
      Accept: "application/vnd.github+json",
      Authorization: `Bearer ${token}`,
      "X-GitHub-Api-Version": "2022-11-28",
    },
  });
  if (!resp.ok) {
    throw new Error(`GitHub API HTTP ${resp.status} fetching jobs for run ${runId}`);
  }
  const data = await resp.json();
  const jobs = Array.isArray(data.jobs) ? data.jobs : [];
  return jobs.find((j) => j.name === jobName) ?? null;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function main() {
  const { jobName, maxQueueSecs, pollIntervalSecs } = parseArgs(process.argv.slice(2));
  if (!jobName) {
    console.error("Usage: node scripts/ci-wait-or-skip-job.mjs --job <Job Name> [--max-queue-secs 180]");
    process.exit(2);
  }

  const repo = process.env.GITHUB_REPOSITORY;
  const runId = process.env.GITHUB_RUN_ID;
  const token = process.env.GITHUB_TOKEN;

  if (!repo || !runId || !token) {
    console.log(
      `::warning::Skipping wait for "${jobName}": missing GITHUB_REPOSITORY / GITHUB_RUN_ID / GITHUB_TOKEN`,
    );
    process.exit(0);
  }

  const startedPollingMs = Date.now();
  console.log(
    `[ci-wait-or-skip] Monitoring "${jobName}" (skip if queued > ${maxQueueSecs}s)...`,
  );

  for (;;) {
    let job = null;
    try {
      job = await fetchJobByName(repo, runId, token, jobName);
    } catch (err) {
      const waitedSecs = Math.floor((Date.now() - startedPollingMs) / 1000);
      console.log(
        `::warning::Transient error polling "${jobName}" (${err.message}); waited ${waitedSecs}s`,
      );
      if (waitedSecs >= maxQueueSecs) {
        console.log(
          `::warning::Unable to verify "${jobName}" after ${waitedSecs}s — skipping.`,
        );
        process.exit(0);
      }
      await sleep(pollIntervalSecs * 1000);
      continue;
    }

    const decision = evaluateJobWaitState(job, Date.now(), startedPollingMs, maxQueueSecs);
    if (decision.action === "pass") {
      console.log(`[ci-wait-or-skip] "${jobName}": PASS (${decision.reason})`);
      process.exit(0);
    }
    if (decision.action === "skip") {
      console.log(
        `::warning::Skipping "${jobName}": ${decision.reason}`,
      );
      process.exit(0);
    }
    if (decision.action === "fail") {
      console.error(`[ci-wait-or-skip] "${jobName}": FAIL (${decision.reason})`);
      process.exit(1);
    }

    console.log(`[ci-wait-or-skip] "${jobName}": waiting (${decision.reason})`);
    await sleep(pollIntervalSecs * 1000);
  }
}

const isMain =
  Boolean(process.argv[1]) &&
  path.resolve(fileURLToPath(import.meta.url)) === path.resolve(process.argv[1]);
if (isMain) {
  main().catch((err) => {
    console.error(`[ci-wait-or-skip] Fatal error: ${err.message}`);
    process.exit(1);
  });
}
