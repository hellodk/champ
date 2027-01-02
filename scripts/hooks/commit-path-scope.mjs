#!/usr/bin/env node
/**
 * Classify staged or just-committed paths for Husky hooks.
 *
 * Usage:
 *   node scripts/hooks/commit-path-scope.mjs staged   # git diff --cached
 *   node scripts/hooks/commit-path-scope.mjs head     # git show HEAD
 *
 * Prints one line: rust-cli-only | extension | mixed | empty
 * Exit 0 always (callers interpret the label).
 */

import { execSync } from 'child_process';

const mode = process.argv[2];
if (mode !== 'staged' && mode !== 'head') {
  console.error('usage: commit-path-scope.mjs <staged|head>');
  process.exit(2);
}

function listFiles() {
  if (mode === 'staged') {
    const out = execSync('git diff --cached --name-only --diff-filter=ACMR', {
      encoding: 'utf-8',
    }).trim();
    return out ? out.split('\n').filter(Boolean) : [];
  }
  const out = execSync('git show --name-only --pretty=format: HEAD', {
    encoding: 'utf-8',
  }).trim();
  return out ? out.split('\n').filter(Boolean) : [];
}

const files = listFiles();
if (files.length === 0) {
  console.log('empty');
  process.exit(0);
}

let rustOnly = true;
let hasRust = false;
let hasExtension = false;

for (const f of files) {
  if (f.startsWith('cli-rs/')) {
    hasRust = true;
    continue;
  }
  rustOnly = false;
  hasExtension = true;
}

if (rustOnly && hasRust) {
  console.log('rust-cli-only');
} else if (hasRust && hasExtension) {
  console.log('mixed');
} else {
  console.log('extension');
}