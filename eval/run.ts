#!/usr/bin/env node
/**
 * Scripted workspace eval (no live LLM). Validates fixture expectations for CI.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { scoreWorkspace, type WorkspaceExpectation } from "./score-workspace";

const root = path.dirname(fileURLToPath(import.meta.url));

interface TaskSpec {
  id: string;
  workspace: string;
  expect: WorkspaceExpectation;
}

function loadTasks(): TaskSpec[] {
  const fixtures = path.join(root, "fixtures");
  if (!fs.existsSync(fixtures)) return [];
  return fs
    .readdirSync(fixtures, { withFileTypes: true })
    .filter((d) => d.isDirectory())
    .map((dir) => {
      const specPath = path.join(fixtures, dir.name, "task.json");
      if (!fs.existsSync(specPath)) return null;
      return JSON.parse(fs.readFileSync(specPath, "utf8")) as TaskSpec;
    })
    .filter((t): t is TaskSpec => t !== null);
}

function main(): number {
  const tasks = loadTasks();
  if (tasks.length === 0) {
    process.stderr.write("eval: no tasks found\n");
    return 1;
  }

  let failed = 0;
  for (const task of tasks) {
    const workspace = path.resolve(root, task.workspace);
    const score = scoreWorkspace(workspace, task.expect);
    if (score.ok) {
      process.stdout.write(`ok ${task.id}\n`);
    } else {
      failed++;
      process.stderr.write(`fail ${task.id}\n`);
      for (const err of score.errors) process.stderr.write(`  - ${err}\n`);
    }
  }
  return failed === 0 ? 0 : 1;
}

process.exit(main());
