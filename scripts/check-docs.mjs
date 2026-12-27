#!/usr/bin/env node
/**
 * Lightweight docs hygiene check (zero external dependencies):
 * 1. Validates all relative markdown links across README.md and docs/** /*.md
 * 2. Ensures every markdown file under docs/ (excluding docs/archive/) is
 *    referenced from docs/README.md or docs/plans/README.md.
 */
import fs from "node:fs";
import path from "node:path";

const ROOT = process.cwd();
const DOCS_DIR = path.join(ROOT, "docs");
const ARCHIVE_DIR = path.join(DOCS_DIR, "archive");

function walkMarkdown(dir) {
  const results = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...walkMarkdown(full));
    } else if (entry.isFile() && entry.name.endsWith(".md")) {
      results.push(full);
    }
  }
  return results.sort();
}

function extractRelativeTargets(filePath) {
  const text = fs.readFileSync(filePath, "utf8");
  const targets = [];
  const regex = /\[[^\]]*\]\(([^)]+)\)/g;
  let match;
  while ((match = regex.exec(text)) !== null) {
    const raw = match[1].trim();
    if (
      raw.startsWith("http://") ||
      raw.startsWith("https://") ||
      raw.startsWith("mailto:") ||
      raw.startsWith("#")
    ) {
      continue;
    }
    const filePart = raw.split("#", 1)[0];
    if (filePart) targets.push({ raw, resolved: path.resolve(path.dirname(filePath), filePart) });
  }
  return targets;
}

const allMarkdown = [path.join(ROOT, "README.md"), ...walkMarkdown(DOCS_DIR)];
const brokenLinks = [];

for (const file of allMarkdown) {
  for (const { raw, resolved } of extractRelativeTargets(file)) {
    if (!fs.existsSync(resolved)) {
      brokenLinks.push(`${path.relative(ROOT, file)} -> ${raw}`);
    }
  }
}

const indexFiles = [
  path.join(DOCS_DIR, "README.md"),
  path.join(DOCS_DIR, "plans", "README.md"),
];
const indexedTargets = new Set();
for (const idx of indexFiles) {
  indexedTargets.add(idx);
  for (const { resolved } of extractRelativeTargets(idx)) {
    indexedTargets.add(resolved);
  }
}

const orphans = walkMarkdown(DOCS_DIR)
  .filter((f) => !f.startsWith(ARCHIVE_DIR + path.sep))
  .filter((f) => !indexedTargets.has(f))
  .map((f) => path.relative(ROOT, f));

if (brokenLinks.length > 0) {
  console.error("Broken relative links:");
  for (const b of brokenLinks) console.error(`  - ${b}`);
}
if (orphans.length > 0) {
  console.error("Unindexed docs (link in docs/README.md or docs/plans/README.md):");
  for (const o of orphans) console.error(`  - ${o}`);
}

if (brokenLinks.length > 0 || orphans.length > 0) {
  process.exit(1);
}

console.log(`Docs check passed: ${allMarkdown.length} files, 0 broken links, 0 orphaned docs.`);
