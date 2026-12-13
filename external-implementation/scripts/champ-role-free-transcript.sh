#!/usr/bin/env bash
set -euo pipefail

# Champ role-free transcript patch + duplicate-safe GitHub issue tracking.
# This script is self-contained: it embeds the patch and issue text; it does
# not require a companion .patch, README, or issue-body file.

REPO="${CHAMP_REPO:-hellodk/champ}"
PARENT_ISSUE="${CHAMP_PARENT_ISSUE:-340}"
MODE="dry-run"
PATCH_ONLY=0

usage() {
  cat <<'USAGE'
Usage: champ-role-free-transcript.sh [--apply] [--patch-only]

Default: dry-run. Checks the patch and, when authenticated GitHub CLI access is
available, inspects existing issues without changing files or GitHub.

--apply       Apply the source/test patch and update GitHub issue tracking.
              If an open TUI/transcript issue already exists (currently #340),
              add one idempotent comment instead of creating a duplicate.
              If no matching open issue exists and no matching issue is already
              present, create a new issue.
--patch-only  Apply the source/test patch but do not access GitHub.
--help        Show this help.

Requirements for --apply: git, GitHub CLI (gh), jq, and an authenticated GitHub
CLI session with access to hellodk/champ. Override the repo with CHAMP_REPO or
the parent ticket with CHAMP_PARENT_ISSUE.

The script changes only:
  src/tui/app.tsx
  test/unit/tui/app.test.tsx

It does not switch branches, commit, push, or run tests.
USAGE
}

while (($#)); do
  case "$1" in
    --apply) MODE="apply" ;;
    --patch-only) MODE="apply"; PATCH_ONLY=1 ;;
    --help|-h) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

command -v git >/dev/null 2>&1 || { echo "git is required." >&2; exit 1; }
ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || {
  echo "Run this script from inside a Champ Git checkout." >&2
  exit 2
}
cd "$ROOT"

if [[ "$MODE" == "apply" && "$PATCH_ONLY" -eq 0 ]]; then
  command -v gh >/dev/null 2>&1 || { echo "GitHub CLI (gh) is required for issue tracking. Use --patch-only to apply without GitHub." >&2; exit 1; }
  command -v jq >/dev/null 2>&1 || { echo "jq is required for duplicate-safe issue lookup. Use --patch-only to apply without GitHub." >&2; exit 1; }
  gh auth status >/dev/null
  gh repo view "$REPO" --json nameWithOwner --jq .nameWithOwner >/dev/null
fi

PATCH_FILE="$(mktemp)"
ISSUE_BODY_FILE="$(mktemp)"
COMMENT_BODY_FILE="$(mktemp)"
cleanup() { rm -f "$PATCH_FILE" "$ISSUE_BODY_FILE" "$COMMENT_BODY_FILE"; }
trap cleanup EXIT

cat >"$PATCH_FILE" <<'PATCH'
diff --git a/src/tui/app.tsx b/src/tui/app.tsx
index a7c45dba8599df3697745fc0328e6ebc53359d5a..0000000000000000000000000000000000000000 100644
--- a/src/tui/app.tsx
+++ b/src/tui/app.tsx
@@ -212,9 +212,9 @@ function lineDisplayText(line: TurnTranscriptLine): string {
     case "spacer":
       return " ";
     case "user_prompt":
-      return `┃ ${body}`;
+      return `  ${body}`;
     case "user_continuation":
-      return `┃ ${body}`;
+      return `  ${body}`;
     case "assistant_first":
       return `  ${body}`;
     case "activity_running":
@@ -228,8 +228,8 @@ function lineDisplayText(line: TurnTranscriptLine): string {
     case "activity_detail":
     case "reasoning":
       return `      ${body}`;
     case "turn_footer":
-      return `  Agent · ${body}`;
+      return `  ${body}`;
     case "error":
     case "notice":
     default:
@@ -256,22 +256,18 @@ function renderTurnLine(
     case "spacer":
       return <Text key={line.id}> </Text>;
     case "user_prompt":
       return (
         <Text key={line.id}>
-          <Text bold color={palette.accent}>
-            {"┃ "}
-          </Text>
+          {"  "}
           <Text bold color={palette.text}>
             {line.text}
           </Text>
         </Text>
       );
     case "user_continuation":
       return (
-        <Text key={line.id}>
-          <Text bold color={palette.accent}>
-            {"┃ "}
-          </Text>
-          <Text color={palette.text}>{line.text}</Text>
+        <Text key={line.id} color={palette.text}>
+          {"  "}
+          {line.text}
         </Text>
       );
@@ -343,13 +339,10 @@ function renderTurnLine(
         </Text>
       );
     case "turn_footer":
       return (
-        <Text key={line.id}>
+        <Text key={line.id} color={palette.muted}>
           {"  "}
-          <Text bold color={palette.accent}>
-            {"Agent"}
-          </Text>
-          <Text color={palette.muted}>{` · ${line.text}`}</Text>
+          {line.text}
         </Text>
       );
     case "error":
diff --git a/test/unit/tui/app.test.tsx b/test/unit/tui/app.test.tsx
index 7ac26dcfb503899fdd58048a94703c63463cb8a0..0000000000000000000000000000000000000000 100644
--- a/test/unit/tui/app.test.tsx
+++ b/test/unit/tui/app.test.tsx
@@ -139,1 +139,31 @@ describe("Ink TUI", () => {
+  it("renders conversation text without user or assistant role prefixes", async () => {
+    const adapter = runtime({
+      submit: vi.fn(async (_text, hooks) => {
+        hooks.onText?.("A direct answer.");
+        hooks.onDone?.({ tools: 0, inputTokens: 12, outputTokens: 7 });
+        return { text: "A direct answer.", aborted: false };
+      }),
+    });
+    const view = render(<App runtime={adapter} />);
+    await waitReady(view);
+
+    // The composer keeps its own prompt rail; only transcript rows lose it.
+    expect(view.lastFrame() ?? "").toContain("┃");
+    view.stdin.write("hello from the user");
+    view.stdin.write("\r");
+    await vi.waitFor(() => {
+      const frame = view.lastFrame() ?? "";
+      expect(frame).toContain("hello from the user");
+      expect(frame).toContain("A direct answer.");
+    });
+
+    const rows = (view.lastFrame() ?? "").split("\n");
+    const userRow = rows.find((row) => row.includes("hello from the user")) ?? "";
+    const assistantRow = rows.find((row) => row.includes("A direct answer.")) ?? "";
+    expect(userRow.trim()).toBe("hello from the user");
+    expect(assistantRow.trim()).toBe("A direct answer.");
+    expect(userRow).not.toContain("┃");
+    expect(assistantRow).not.toContain("Agent ·");
+  });
+
   it("collapses tool output and expands it with Ctrl-E (#193)", async () => {
@@ -391,5 +421,6 @@ describe("Ink TUI", () => {
       const frame = view.lastFrame() ?? "";
       expect(frame).toContain("Request aborted");
       expect(frame).toContain("aborted");
+      expect(frame).not.toContain("Agent ·");
     });
   });
PATCH

cat >"$COMMENT_BODY_FILE" <<'BODY'
<!-- champ-review-comment-id: role-free-transcript -->

## Concrete transcript requirement

Please include this behavior in the TUI polish tracked by this issue:

- Remove the visible `┃` role marker from user-message transcript rows.
- Remove the `Agent ·` role prefix from turn-footer metadata while preserving useful metadata values.
- Render user and assistant prose on the same left alignment, using natural spacing and subtle typography rather than role labels or role-specific markers.
- Keep the composer/input prompt rail and its mode/model hints unchanged; that rail belongs to the input control, not the conversation transcript.
- Keep execution feedback intact: running activity, collapsed tool summaries, expandable details, reasoning, approvals, errors, and test-result summaries must remain visible and functional.
- Update selection/copy text geometry to match the newly painted rows.
- Do not change LLM protocol roles, conversation history, tool execution, or internal turn/activity state.

### Regression coverage

Add/retain Ink tests proving that user and assistant transcript rows contain no role marker/prefix, footer metadata has no `Agent ·` prefix, the composer rail remains, and activity details plus selection/copy still work.
BODY

cat >"$ISSUE_BODY_FILE" <<'BODY'
## Problem

The Chat transcript still uses role-specific presentation (`┃` on user rows and `Agent ·` on turn-footer metadata). The conversation should read as one clean transcript rather than a role-labelled chat log.

## Required behavior

- Remove the visible `┃` role marker from user-message transcript rows.
- Remove the `Agent ·` role prefix from turn-footer metadata while preserving useful metadata values.
- Render user and assistant prose on the same left alignment, using natural spacing and subtle typography rather than role labels or role-specific markers.
- Keep the composer/input prompt rail and its mode/model hints unchanged; that rail belongs to the input control, not the conversation transcript.
- Keep execution feedback intact: running activity, collapsed tool summaries, expandable details, reasoning, approvals, errors, and test-result summaries must remain visible and functional.
- Update selection/copy text geometry to match the newly painted rows.
- Do not change LLM protocol roles, conversation history, tool execution, or internal turn/activity state.

## Acceptance criteria

- User and assistant message bodies render with no role labels, role glyphs, or role-specific indentation.
- Footer metadata has no `Agent ·` prefix, but useful values remain available at high verbosity and on failed/aborted turns.
- The composer retains its prompt rail and mode/model metadata.
- Tool activity, expand/collapse, approvals, errors, test summaries, and selection/copy continue to work.
- Regression tests cover the changed rendering and preserved composer rail.
- Targeted tests, typecheck, and lint pass.

<!-- champ-review-id: role-free-transcript -->
BODY

if git apply --reverse --check "$PATCH_FILE" >/dev/null 2>&1; then
  PATCH_STATE="already-applied"
elif git apply --check "$PATCH_FILE" >/dev/null 2>&1; then
  PATCH_STATE="ready"
else
  echo "Patch does not apply cleanly to this checkout." >&2
  echo "No source files have been changed. Check the current branch and local edits." >&2
  exit 1
fi

if [[ "$PATCH_STATE" == "already-applied" ]]; then
  echo "Source patch: already applied (no source changes needed)."
else
  echo "Source patch: applies cleanly to src/tui/app.tsx and test/unit/tui/app.test.tsx."
fi

ISSUE_ACTION="skipped"
ALL_ISSUES_JSON=""
TARGET_ISSUE=""

if [[ "$PATCH_ONLY" -eq 0 ]]; then
  if [[ "$MODE" == "apply" ]]; then
    # Inspect the full available issue list before writing. Do not assume that
    # issue numbers are sequential or that a new issue number is still free.
    ALL_ISSUES_JSON="$(gh issue list --repo "$REPO" --state all --limit 1000 --json number,title,body,state,url)"
  elif command -v gh >/dev/null 2>&1 && command -v jq >/dev/null 2>&1; then
    gh auth status >/dev/null 2>&1 || true
    if gh repo view "$REPO" --json nameWithOwner --jq .nameWithOwner >/dev/null 2>&1; then
      ALL_ISSUES_JSON="$(gh issue list --repo "$REPO" --state all --limit 1000 --json number,title,body,state,url 2>/dev/null || true)"
    fi
  fi

  if [[ -n "$ALL_ISSUES_JSON" ]]; then
    TARGET_ISSUE="$(jq -r --arg parent "$PARENT_ISSUE" '
      [ .[]
        | select((.state | ascii_downcase) == "open")
        | select(
            (.number == ($parent | tonumber)) or
            (((.title // "") + " " + (.body // "")) | test("tui information hierarchy|transcript chrome|role-free transcript|turn_footer"; "i"))
          )
      ]
      | sort_by(if .number == ($parent | tonumber) then 0 else 1 end)
      | .[0].number // empty
    ' <<<"$ALL_ISSUES_JSON")"
  fi

  if [[ -z "$ALL_ISSUES_JSON" ]]; then
    ISSUE_ACTION="not inspected (GitHub CLI, authentication, or repository access is required)"
  elif [[ -n "$TARGET_ISSUE" ]]; then
    if [[ "$MODE" == "apply" ]]; then
      COMMENTS_JSON="$(gh issue view "$TARGET_ISSUE" --repo "$REPO" --json comments)"
      if jq -e --arg marker 'champ-review-comment-id: role-free-transcript' \
        'any(.comments[]?; ((.body // "") | contains($marker)))' <<<"$COMMENTS_JSON" >/dev/null; then
        ISSUE_ACTION="existing issue #${TARGET_ISSUE} already has the role-free transcript note"
      else
        gh issue comment "$TARGET_ISSUE" --repo "$REPO" --body-file "$COMMENT_BODY_FILE"
        ISSUE_ACTION="added role-free transcript requirement to existing issue #${TARGET_ISSUE}"
      fi
    else
      ISSUE_ACTION="would add a duplicate-safe comment to existing issue #${TARGET_ISSUE}; no new issue would be created"
    fi
  else
    # No open matching item. Check all open/closed issue bodies before creating.
    EXISTING_MARKER="$(jq -r '
      [ .[] | select(((.title // "") + " " + (.body // "")) | test("champ-review-id: role-free-transcript"; "i")) ]
      | .[0] | if . then "#\(.number) [\(.state)] \(.title)" else empty end
    ' <<<"$ALL_ISSUES_JSON")"

    if [[ -n "$EXISTING_MARKER" ]]; then
      ISSUE_ACTION="found existing tracked item ${EXISTING_MARKER}; no duplicate will be created"
    elif [[ "$MODE" == "apply" ]]; then
      gh issue create --repo "$REPO" \
        --title "TUI: remove role markers from the conversation transcript" \
        --body-file "$ISSUE_BODY_FILE"
      ISSUE_ACTION="created a new role-free transcript issue"
    else
      ISSUE_ACTION="would create a role-free transcript issue because no matching open issue was found"
    fi
  fi
fi

if [[ "$MODE" == "dry-run" ]]; then
  echo
  echo "DRY RUN: no source files or GitHub issues/comments were changed."
  echo "Issue inspection: ${ISSUE_ACTION}"
  echo "Run with --apply to apply the patch and update issue tracking."
  echo "Run with --patch-only to apply only the source/test patch."
  exit 0
fi

if [[ "$PATCH_STATE" == "ready" ]]; then
  git apply "$PATCH_FILE"
  echo "Applied patch to src/tui/app.tsx and test/unit/tui/app.test.tsx."
else
  echo "Skipped source patch because it is already applied."
fi

if [[ "$PATCH_ONLY" -eq 0 ]]; then
  echo "Issue tracking: ${ISSUE_ACTION}."
else
  echo "GitHub issue tracking skipped by --patch-only."
fi

echo
echo "Next verification commands:"
echo "  pnpm exec vitest run test/unit/tui/app.test.tsx test/unit/tui/transcript.test.ts"
echo "  pnpm typecheck"
echo "  pnpm lint"
echo "Review changes with: git diff -- src/tui/app.tsx test/unit/tui/app.test.tsx"
echo "No commit or push was created."
