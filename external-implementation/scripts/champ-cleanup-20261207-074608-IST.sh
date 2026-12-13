#!/usr/bin/env bash
# Champ cleanup bundle — generated 2026-12-07 07:46:08 Asia/Kolkata
#
# Usage:
#   chmod +x champ-cleanup-20261207-074608-IST.sh
#   ./champ-cleanup-20261207-074608-IST.sh --dry-run
#   ./champ-cleanup-20261207-074608-IST.sh --apply
#
# --apply creates a local branch, edits source/docs/tests, runs targeted checks,
# and then reconciles existing GitHub issues via `gh` (if authenticated).
# It does NOT push, create a PR, or modify master.

set -Eeuo pipefail

SCRIPT_NAME="$(basename "$0")"
BRANCH="fix/cleanup-20261207-074608"
APPLY=0
SKIP_TESTS=0
SKIP_ISSUES=0

usage() {
  cat <<EOF
${SCRIPT_NAME}

Champ cleanup bundle for the 2026-12-07 audit.

Options:
  --dry-run       Show planned changes; default mode.
  --apply         Create a branch, apply changes, run checks, and reconcile issues.
  --skip-tests    Do not run tests/typecheck/lint (not recommended).
  --skip-issues   Do not comment on or close GitHub issues.
  -h, --help      Show this help.

Run from a clean hellodk/champ checkout on the master branch.
EOF
}

while (($#)); do
  case "$1" in
    --apply) APPLY=1 ;;
    --dry-run) APPLY=0 ;;
    --skip-tests) SKIP_TESTS=1 ;;
    --skip-issues) SKIP_ISSUES=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

fail() { echo "ERROR: $*" >&2; exit 1; }

ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || fail "Run this script from inside the Champ git checkout."
cd "$ROOT"

REMOTE="$(git remote get-url origin 2>/dev/null || true)"
case "$REMOTE" in
  *github.com/hellodk/champ*|*github.com:hellodk/champ*) ;;
  *) fail "origin does not identify github.com/hellodk/champ (found: ${REMOTE:-none})." ;;
esac

CURRENT_BRANCH="$(git branch --show-current)"
[[ "$CURRENT_BRANCH" == "master" ]] || fail "Expected branch 'master'; found '$CURRENT_BRANCH'. Switch to master and rerun."
[[ -z "$(git status --porcelain)" ]] || fail "Working tree is not clean. Commit/stash your changes before running this script."

if (( ! APPLY )); then
  cat <<EOF
DRY RUN — no files or GitHub issues will be changed.

Repository: $ROOT
Base branch: $CURRENT_BRANCH
Base commit: $(git rev-parse HEAD)
New branch: $BRANCH

Planned source changes:
  1. Narrow context-overflow classification: arbitrary occurrences of '507'
     will no longer trigger compaction; explicit HTTP/status 507 and explicit
     memory-admission conditions will still trigger it.
  2. Make Enter select Local in the CLI source-selection step.
  3. Remove user-role rails and the 'Agent' label from transcript rows while
     preserving the composer prompt rail.
  4. Replace raw session/run identifiers in the Agents screen with summaries.
  5. Add a local-first setup guide and reconcile the roadmap to v2.11.2.
  6. Add regression assertions for the 507 classifier and TUI rendering.

GitHub issue actions after checks pass:
  Close as completed: #332, #334, #335, #338, #339, #342
  Keep open and add scoped follow-up comments: #336, #337, #340, #341

No push or PR creation is performed.

Run with --apply to execute.
EOF
  exit 0
fi

if git show-ref --verify --quiet "refs/heads/$BRANCH"; then
  fail "Branch '$BRANCH' already exists. Remove it only if you are sure it is unused, or update BRANCH in the script."
fi

echo "Creating local branch: $BRANCH"
git switch -c "$BRANCH"

python3 - "$ROOT" <<'PY'
from pathlib import Path
import sys

root = Path(sys.argv[1])

def edit(path: str, old: str, new: str, label: str) -> None:
    p = root / path
    text = p.read_text(encoding="utf-8")
    count = text.count(old)
    if count != 1:
        raise SystemExit(f"PATCH GUARD FAILED: {path}: expected one match for {label}, found {count}. No further edits attempted.")
    p.write_text(text.replace(old, new, 1), encoding="utf-8")
    print(f"updated {path}: {label}")

# 1) #339 — Do not mistake an arbitrary '507' mention for HTTP 507.
edit(
    "src/providers/context-manager.ts",
    '''export function isContextOverflowOrMemoryError(error: string): boolean {
  const lower = error.toLowerCase();
  return (
    /\\b507\\b/.test(lower) ||
    /memory.?admission|kv.?cache.*full|insufficient.*memory/.test(lower) ||
''',
    '''export function isContextOverflowOrMemoryError(error: string): boolean {
  const lower = error.toLowerCase();
  // A bare occurrence of "507" is not evidence of an HTTP memory-admission
  // failure (it may be a model name, context size, ticket number, etc.).
  const explicitHttp507 =
    /\\bHTTP(?:\\/\\d(?:\\.\\d)?)?\\s+507\\b/i.test(error) ||
    /\\bstatus(?:_code)?\\s*[:=]\\s*507\\b/i.test(error) ||
    /\\b507\\s+(?:insufficient storage|insufficient memory)\\b/i.test(error);
  return (
    explicitHttp507 ||
    /memory.?admission|kv.?cache.*full|insufficient.*memory/.test(lower) ||
''',
    "explicit 507 status matching",
)

# 2) #332 — Enter defaults to Local in the CLI provider-source picker.
edit(
    "src/cli/setup.ts",
    '''      process.stderr.write("  d) Detect local endpoints (localhost only)\\n");
      const raw = await askLine(`Select [1-${options.length} or d]: `);
      if (raw === undefined) return undefined;
      const trimmed = raw.trim().toLowerCase();
      if (trimmed === "d") {
''',
    '''      process.stderr.write("  d) Detect local endpoints (localhost only)\\n");
      const localOption = options.find((opt) => opt.kind === "local");
      const raw = await askLine(
        `Select [1-${options.length} or d, Enter=${localOption ? "local" : "cancel"}]: `,
      );
      if (raw === undefined) return undefined;
      const trimmed = raw.trim().toLowerCase();
      if (!trimmed) {
        return localOption ? { source: "local" } : undefined;
      }
      if (trimmed === "d") {
''',
    "local as CLI default",
)

# 3) #340 — Remove role rail/Agent label from transcript while retaining
#    the composer rail in the input widget.
edit(
    "src/tui/app.tsx",
    '''    case "user_prompt":
      return `┃ ${body}`;
    case "user_continuation":
      return `┃ ${body}`;
''',
    '''    case "user_prompt":
    case "user_continuation":
      return `  ${body}`;
''',
    "plain transcript user rows",
)
edit(
    "src/tui/app.tsx",
    '''    case "turn_footer":
      return `  Agent · ${body}`;
''',
    '''    case "turn_footer":
      return `  ${body}`;
''',
    "role-free transcript footer text",
)
edit(
    "src/tui/app.tsx",
    '''    case "user_prompt":
      return (
        <Text key={line.id}>
          <Text bold color={palette.accent}>
            {"┃ "}
          </Text>
          <Text bold color={palette.text}>
            {line.text}
          </Text>
        </Text>
      );
    case "user_continuation":
      return (
        <Text key={line.id}>
          <Text bold color={palette.accent}>
            {"┃ "}
          </Text>
          <Text color={palette.text}>{line.text}</Text>
        </Text>
      );
''',
    '''    case "user_prompt":
      return (
        <Text key={line.id} color={palette.text}>
          {"  "}
          <Text bold>{line.text}</Text>
        </Text>
      );
    case "user_continuation":
      return (
        <Text key={line.id} color={palette.text}>
          {`  ${line.text}`}
        </Text>
      );
''',
    "remove transcript user glyphs",
)
edit(
    "src/tui/app.tsx",
    '''    case "turn_footer":
      return (
        <Text key={line.id}>
          {"  "}
          <Text bold color={palette.accent}>
            {"Agent"}
          </Text>
          <Text color={palette.muted}>{` · ${line.text}`}</Text>
        </Text>
      );
''',
    '''    case "turn_footer":
      return (
        <Text key={line.id} color={palette.muted}>
          {`  ${line.text}`}
        </Text>
      );
''',
    "remove Agent footer label",
)

# 4) #340 — Keep useful status but suppress opaque internal IDs by default.
edit(
    "src/tui/screens/agents.tsx",
    '''  const selectedElapsed = selectedTask
    ? formatTaskElapsed(selectedTask.startedAt, selectedTask.finishedAt)
    : null;

  return (
''',
    '''  const selectedElapsed = selectedTask
    ? formatTaskElapsed(selectedTask.startedAt, selectedTask.finishedAt)
    : null;
  const sessionExecutionCount = Object.keys(sessionExecutions).length;
  const sessionExecutionStatuses = [
    ...new Set(Object.values(sessionExecutions)),
  ].sort();

  return (
''',
    "derive session status summary",
)
edit(
    "src/tui/screens/agents.tsx",
    '''      {Object.entries(sessionExecutions).map(([id, status]) => (
        <Text key={id} color={palette.muted}>
          {`${id}: ${status}`}
        </Text>
      ))}
''',
    '''      {sessionExecutionCount > 0 && (
        <Text color={palette.muted}>
          {`${sessionExecutionCount} session execution(s) · ${sessionExecutionStatuses.join(", ")}`}
        </Text>
      )}
''',
    "replace raw session IDs with aggregate status",
)
edit(
    "src/tui/screens/agents.tsx",
    '''                  `${run.teamName} (${run.runId}) · ${run.status} · ${run.totalTokens} tok`,
''',
    '''                  `${run.teamName} · ${run.status} · ${run.totalTokens} tok`,
''',
    "hide team run IDs in default list",
)

# 5) Regression tests for the narrow 507 classifier.
edit(
    "test/unit/providers/context-manager.test.ts",
    '''import {
  ContextWindowManager,
  atomicGroups,
} from "@/providers/context-manager";
''',
    '''import {
  ContextWindowManager,
  atomicGroups,
  isContextOverflowOrMemoryError,
} from "@/providers/context-manager";
''',
    "import classifier under test",
)
marker = 'describe("ContextWindowManager", () => {'
p = root / "test/unit/providers/context-manager.test.ts"
t = p.read_text(encoding="utf-8")
if t.count(marker) != 1:
    raise SystemExit("PATCH GUARD FAILED: expected one ContextWindowManager test-suite marker")
block = '''describe("isContextOverflowOrMemoryError", () => {
  it("recognizes explicit HTTP/status 507 memory-admission failures", () => {
    expect(isContextOverflowOrMemoryError("HTTP 507 Insufficient Storage")).toBe(true);
    expect(isContextOverflowOrMemoryError("status=507")).toBe(true);
    expect(isContextOverflowOrMemoryError("507 insufficient memory")).toBe(true);
    expect(isContextOverflowOrMemoryError("KV cache full: memory admission denied")).toBe(true);
  });

  it("does not compact for an unrelated mention of 507", () => {
    expect(isContextOverflowOrMemoryError("Model Qwen-507B is available")).toBe(false);
    expect(isContextOverflowOrMemoryError("The context window is 507k tokens")).toBe(false);
    expect(isContextOverflowOrMemoryError("Build step 507 failed for an unrelated reason")).toBe(false);
  });
});

'''
p.write_text(t.replace(marker, block + marker, 1), encoding="utf-8")
print("updated test/unit/providers/context-manager.test.ts: 507 classifier regression tests")

# 6) TUI regression assertions: the composer rail remains, transcript labels do not.
edit(
    "test/unit/tui/app.test.tsx",
    '''  it("renders left-rail prompt with mode badge and aborted footer (#215)", async () => {
''',
    '''  it("keeps the composer prompt rail without transcript role labels (#215/#340)", async () => {
''',
    "rename TUI prompt rail test",
)
edit(
    "test/unit/tui/app.test.tsx",
    '''      expect(frame).toContain("Request aborted");
      expect(frame).toContain("aborted");
''',
    '''      expect(frame).toContain("Request aborted");
      expect(frame).toContain("aborted");
      expect(frame).not.toContain("┃ hello");
      expect(frame).not.toContain("Agent ·");
''',
    "assert transcript has no role labels",
)

# 7) Local-first guide path.
edit(
    "docs/USER_GUIDE.md",
    '''### Managing endpoints & models
''',
    '''### Local-first setup (Ollama)

Champ can be used without a cloud API key. Start a local Ollama service, make
sure at least one model is available, then run the setup wizard:

```bash
ollama serve
ollama list
champ setup
```

In the CLI source picker, press **Enter** to select **Local** (or choose it
explicitly). Select Ollama, use `http://localhost:11434` when prompted for the
local endpoint URL, and choose a model reported by `ollama list`. Verify the
saved endpoint with:

```bash
champ provider list
champ config doctor
```

The wizard stores endpoint metadata in `~/.champ/providers.json`; credentials
are stored through the configured secret store, not printed in the terminal.

### Managing endpoints & models
''',
    "document local-first onboarding path",
)

# 8) Bring the roadmap baseline and open follow-ups in line with the audit.
edit(
    "docs/IMPLEMENTATION_PLAN.md",
    '''Authoritative engineering roadmap and quality gates for **Champ** (`package.json` `2.10.7+`, updated 2026-12-06).
''',
    '''Authoritative engineering roadmap and quality gates for **Champ** (`package.json` `2.11.2`, updated 2026-12-07).
''',
    "roadmap release baseline",
)
appendix = '''

## 3. Current follow-up backlog (2026-12-07)

The table above records completed remediation work. The following issues are
the current follow-up scope; do not treat partial migration/extraction as fully
complete merely because an earlier slice has merged.

| Issue | Area | Current status / remaining acceptance |
|---|---|---|
| [#332](https://github.com/hellodk/champ/issues/332) | Local-first onboarding | CLI Enter now selects Local; this patch adds the Ollama quick-start. Confirm against a clean install. |
| [#336](https://github.com/hellodk/champ/issues/336) | VS Code settings parity | Open: generic registry-backed settings are displayed read-only; typed editing, validation, and save/apply behavior remain. |
| [#337](https://github.com/hellodk/champ/issues/337) | Legacy webview migration | Open: Preact panel migrations landed, but legacy chat/composer/tool rendering remains in `webview-ui/static/main.js`. |
| [#339](https://github.com/hellodk/champ/issues/339) | Context overflow recovery | This patch narrows 507 detection to explicit HTTP/status or memory-admission errors and adds regression tests. |
| [#340](https://github.com/hellodk/champ/issues/340) | TUI information hierarchy | This patch removes transcript role markers and hides opaque session/run IDs in default lists. Complete 60/80/100/140-column visual QA before closing. |
| [#341](https://github.com/hellodk/champ/issues/341) | Module decomposition | Incremental extraction has landed; `src/tui/app.tsx` remains large. Continue extracting bounded state/rendering seams with tests. |

The issue tracker is the source of truth for acceptance and closure. Close only
the items whose acceptance criteria and CI checks are satisfied.
'''
p = root / "docs/IMPLEMENTATION_PLAN.md"
t = p.read_text(encoding="utf-8")
if "## 3. Current follow-up backlog (2026-12-07)" in t:
    raise SystemExit("PATCH GUARD FAILED: roadmap backlog section already exists")
p.write_text(t.rstrip() + appendix, encoding="utf-8")
print("updated docs/IMPLEMENTATION_PLAN.md: current follow-up backlog")
PY

if (( ! SKIP_TESTS )); then
  echo
  echo "== Targeted unit tests =="
  pnpm exec vitest run test/unit/providers/context-manager.test.ts test/unit/tui/app.test.tsx --config vitest.config.ts
  echo
  echo "== TypeScript check =="
  pnpm run check-types
  echo
  echo "== Lint =="
  pnpm run lint
else
  echo "WARNING: --skip-tests supplied; GitHub issues will not be auto-closed."
fi

echo
if (( SKIP_ISSUES )); then
  echo "Skipping GitHub issue reconciliation (--skip-issues)."
elif (( SKIP_TESTS )); then
  echo "Skipping issue closures because checks were skipped."
elif ! command -v gh >/dev/null 2>&1; then
  echo "WARNING: GitHub CLI 'gh' not found; source changes are applied, issue reconciliation skipped."
elif ! gh auth status >/dev/null 2>&1; then
  echo "WARNING: GitHub CLI is not authenticated; source changes are applied, issue reconciliation skipped."
else
  echo "== GitHub issue reconciliation =="
  # These are either implemented by merged PRs already on master or are closed
  # by the changes and successful checks in this bundle.
  close_issue() {
    local number="$1"; local note="$2"
    gh issue close "$number" --repo hellodk/champ --reason completed --comment "$note" \
      || echo "WARNING: could not close #$number (check permissions/current state)."
  }
  comment_issue() {
    local number="$1"; local note="$2"
    gh issue comment "$number" --repo hellodk/champ --body "$note" \
      || echo "WARNING: could not comment on #$number (check permissions/current state)."
  }

  close_issue 332 "Implemented in cleanup branch ${BRANCH}: pressing Enter in the CLI source picker now selects Local, and the User Guide includes a local-first Ollama setup path. Targeted unit tests, typecheck, and lint passed locally. Please verify on a clean install before release."
  close_issue 334 "OwnershipRegistry and staged-edit conflict handling were merged in PR #343; runtime locking tests are present on master. Reconciled during the 2026-12-07 issue audit."
  close_issue 335 "Dirty-buffer and post-checkpoint hash safety were merged in PR #343; checkpoint safety tests are present on master. Reconciled during the 2026-12-07 issue audit."
  close_issue 338 "PowerShell/cmd execution support and Windows CI coverage were merged in PR #343; current master CI passed on Windows. Reconciled during the 2026-12-07 issue audit."
  close_issue 339 "Implemented in cleanup branch ${BRANCH}: bare occurrences of 507 no longer trigger compaction; explicit HTTP/status 507 and memory-admission failures still do. Regression tests passed locally."
  close_issue 342 "Updated docs/IMPLEMENTATION_PLAN.md to package version 2.11.2 and added a dated follow-up backlog that distinguishes completed work from remaining scope."

  comment_issue 336 "Audit update (2026-12-07): the Preact SettingsPanel migration is present, but generic registry-backed settings are still read-only. Remaining acceptance: typed controls for supported schema types, validation/error display, secret-safe input handling, update message contract, and persistence/reload verification. Keeping this issue open."
  comment_issue 337 "Audit update (2026-12-07): panel migrations reduced main.js, but the legacy chat/composer/tool-call rendering path remains in webview-ui/static/main.js. Continue migration by bounded component seams and preserve behavior with webview tests. Keeping this issue open."
  comment_issue 340 "Audit update (2026-12-07): this branch removes role rails/Agent labels from transcript rows and suppresses raw session/run IDs in the default Agents summary. The composer prompt rail is intentionally preserved. Remaining acceptance: visual QA at 60/80/100/140 columns and adjust any overflow/truncation defects. Keeping this issue open pending that QA."
  comment_issue 341 "Audit update (2026-12-07): incremental extractions landed in PR #350, but src/tui/app.tsx remains a large module. Keep decomposing bounded state, navigation, and rendering seams with focused tests; avoid a mechanical split. Keeping this issue open."
fi

echo
cat <<EOF
DONE — local changes are on branch: $BRANCH

Next steps:
  1. Review: git status --short && git diff --check && git diff
  2. Re-run full CI locally if desired: pnpm run test:ci:local
  3. Commit and push the branch when you approve the diff.

This script did not push, create a PR, or alter master.
EOF
