#!/usr/bin/env node

/**
 * Post-commit test runner that generates reports named by branch and commit ID.
 * Report format: test-reports/<branch>_<commit-short-hash>_<timestamp>.json
 *
 * See GROUND_RULES.md for specification.
 */

const { execSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const REPORTS_DIR = path.join(__dirname, '..', 'test-reports');
const REPO_ROOT = path.join(__dirname, '..');

function run(cmd) {
  return execSync(cmd, { encoding: 'utf-8' }).trim();
}

function commitPathScope() {
  return run('node scripts/hooks/commit-path-scope.mjs head');
}

function main() {
  // Ensure reports directory exists
  if (!fs.existsSync(REPORTS_DIR)) {
    fs.mkdirSync(REPORTS_DIR, { recursive: true });
  }

  // Git metadata
  const branch = run('git rev-parse --abbrev-ref HEAD').replace(/[/\\]/g, '-');
  const commitId = run('git rev-parse HEAD');
  const commitShort = run('git rev-parse --short HEAD');
  const commitMessage = run('git log -1 --pretty=%s');
  const timestamp = new Date().toISOString();
  const timestampFile = timestamp.replace(/[:.]/g, '-').replace('Z', '');

  const reportFileName = `${branch}_${commitShort}_${timestampFile}.json`;
  const reportPath = path.join(REPORTS_DIR, reportFileName);

  const scope = commitPathScope();
  console.log(`\n--- Running test suite for ${branch}@${commitShort} (${scope}) ---\n`);

  const startTime = Date.now();
  let exitCode = 0;
  let rustCliReport = null;

  if (scope === 'rust-cli-only') {
    console.log(
      'post-commit: cli-rs only — skipping full Vitest; running scoped cargo test --lib\n',
    );
    try {
      const cargoOut = execSync(
        'cargo test --manifest-path cli-rs/Cargo.toml --lib -- --test-threads=4',
        {
          encoding: 'utf-8',
          cwd: REPO_ROOT,
          stdio: ['ignore', 'pipe', 'pipe'],
        },
      );
      const passed = (cargoOut.match(/\b(\d+) passed\b/) || [])[1];
      rustCliReport = {
        runner: 'cargo',
        passed: passed ? Number(passed) : null,
        raw_tail: cargoOut.split('\n').slice(-4).join('\n'),
      };
    } catch (err) {
      exitCode = err.status || 1;
      rustCliReport = {
        runner: 'cargo',
        error: (err.stderr || err.stdout || String(err)).toString().slice(-2000),
      };
      if (err.stdout) process.stdout.write(err.stdout);
      if (err.stderr) process.stderr.write(err.stderr);
    }
  } else {
    // Run vitest. It writes its JSON output to test-reports/latest.json
    // (configured in vitest.config.ts via outputFile.json) so we read that
    // file directly rather than trying to parse stdout, which is mixed
    // with deprecation warnings and other noise.
    try {
      execSync('corepack pnpm exec vitest run', {
        encoding: 'utf-8',
        cwd: REPO_ROOT,
        stdio: 'inherit',
      });
    } catch (err) {
      exitCode = err.status || 1;
    }
  }

  const durationMs = Date.now() - startTime;

  // Read vitest's JSON report file.
  const vitestReportPath = path.join(REPORTS_DIR, 'latest.json');
  let parsed = null;
  try {
    if (fs.existsSync(vitestReportPath)) {
      parsed = JSON.parse(fs.readFileSync(vitestReportPath, 'utf-8'));
    }
  } catch {
    // JSON parse failed; report stays empty.
  }

  // Build report
  const report = {
    branch: branch,
    commitId: commitId,
    commitMessage: commitMessage,
    timestamp: timestamp,
    pathScope: scope,
    duration_ms: durationMs,
    rustCli: rustCliReport,
    summary: {
      total: parsed?.numTotalTests ?? 0,
      passed: parsed?.numPassedTests ?? 0,
      failed: parsed?.numFailedTests ?? 0,
      skipped: parsed?.numPendingTests ?? 0,
    },
    suites: {
      total_files: parsed?.numTotalTestSuites ?? 0,
      passed_files: parsed?.numPassedTestSuites ?? 0,
      failed_files: parsed?.numFailedTestSuites ?? 0,
    },
    failures: [],
  };

  if (parsed && parsed.testResults) {
    for (const suite of parsed.testResults) {
      for (const test of suite.assertionResults || []) {
        if (test.status === 'failed') {
          report.failures.push({
            suite: path.basename(suite.name),
            test: test.fullName || test.title,
            file: suite.name,
            error: (test.failureMessages || []).join('\n').slice(0, 500),
          });
        }
      }
    }
  }

  // Write report
  fs.writeFileSync(reportPath, JSON.stringify(report, null, 2));

  // Print summary
  console.log(`\n--- Test Report: ${reportFileName} ---`);
  console.log(`Total: ${report.summary.total}`);
  console.log(`Passed: ${report.summary.passed}`);
  console.log(`Failed: ${report.summary.failed}`);
  console.log(`Skipped: ${report.summary.skipped}`);
  console.log(`Duration: ${durationMs}ms`);

  if (report.failures.length > 0) {
    console.log('\nFailures:');
    for (const f of report.failures) {
      console.log(`  - ${f.test} (${f.file})`);
      console.log(`    ${f.error.split('\n')[0]}`);
    }
  }

  console.log(`\nReport saved to: ${reportPath}\n`);

  // Exit with test exit code (non-zero if tests failed)
  process.exit(exitCode);
}

main();
