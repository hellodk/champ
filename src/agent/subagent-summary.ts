import type { ProcessMessageResult } from "./agent-controller";

const SUBAGENT_SUMMARY_MAX = 2000;

export interface SubagentSummary {
  output: string;
  filesChanged: string[];
  testResult?: string;
}

export function summarizeSubagentResult(
  task: string,
  scope: string,
  result: ProcessMessageResult,
): SubagentSummary {
  const files = new Set<string>();
  let testResult: string | undefined;

  for (const { call, result: toolResult } of result.toolCalls) {
    for (const path of toolResult.metadata?.filesModified ?? []) {
      files.add(path);
    }
    if (call.name === "run_tests") {
      testResult = toolResult.output.slice(0, 500);
    }
  }

  let summary = result.text.trim();
  if (summary.length > SUBAGENT_SUMMARY_MAX) {
    summary = `${summary.slice(0, SUBAGENT_SUMMARY_MAX)}…[truncated]`;
  }

  const filesList = [...files].sort().join(", ") || "(none)";
  const output = [
    `Sub-agent completed: ${task} (scope: ${scope})`,
    `Files changed: ${filesList}`,
    testResult ? `Tests: ${testResult}` : "",
    `Summary:\n${summary}`,
  ]
    .filter(Boolean)
    .join("\n");

  return { output, filesChanged: [...files], testResult };
}
