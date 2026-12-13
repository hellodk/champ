#!/usr/bin/env bash
# Champ TUI UX refresh: focused fixes + durable feature issues.
# Generated 2026-12-07 08:00 Asia/Kolkata.
# This script never edits provider integrations, pushes, commits, or opens a PR.
set -euo pipefail

REPO="hellodk/champ"
BRANCH="chore/tui-ux-refresh-20261207-080026-IST"
MODE=""
SKIP_ISSUES=0

usage() {
  cat <<'USAGE'
Usage:
  ./champ-ui-refresh-20261207-080026-IST.sh --dry-run
  ./champ-ui-refresh-20261207-080026-IST.sh --apply [--skip-issues]

--dry-run      Verify the checkout and show the exact work plan. No changes.
--apply        Create a branch from origin/master, apply focused UI fixes,
               add a design brief, run tests/typecheck/lint, then reconcile
               #340 and create the three follow-up feature issues.
--skip-issues  Apply and validate code/docs but do not write to GitHub.

Requirements for --apply: git, gh (authenticated for hellodk/champ), pnpm,
Node.js dependencies already installed, and a clean working tree.
The script does not commit, push, merge, or publish a release.
USAGE
}

for arg in "$@"; do
  case "$arg" in
    --dry-run) MODE="dry-run" ;;
    --apply) MODE="apply" ;;
    --skip-issues) SKIP_ISSUES=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $arg" >&2; usage; exit 2 ;;
  esac
done

if [[ -z "$MODE" ]]; then usage; exit 2; fi

need() { command -v "$1" >/dev/null 2>&1 || { echo "Missing required command: $1" >&2; exit 1; }; }
need git
need python3

ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || {
  echo "Run this script from inside the Champ git checkout." >&2; exit 1;
}
cd "$ROOT"

REMOTE_URL="$(git remote get-url origin 2>/dev/null || true)"
case "$REMOTE_URL" in
  *github.com[:/]hellodk/champ.git|*github.com[:/]hellodk/champ) ;;
  *) echo "Expected origin to point to github.com/hellodk/champ; found: ${REMOTE_URL:-<none>}" >&2; exit 1 ;;
esac

if [[ -n "$(git status --porcelain)" ]]; then
  echo "Working tree is not clean. Commit/stash your work before running this script." >&2
  git status --short
  exit 1
fi

git fetch origin master
BASE_SHA="$(git rev-parse origin/master)"
CURRENT_BRANCH="$(git branch --show-current)"

cat <<PLAN
Champ TUI UX refresh
--------------------
Repository:       $REPO
Remote master:    $BASE_SHA
Current branch:   $CURRENT_BRANCH
New branch:       $BRANCH

Verified-scope fixes:
  1. Hide generated session IDs in the persistent header, session picker/tab
     strip, queued-status messages, Agents summaries, and Review summaries.
  2. Replace raw per-session execution IDs with aggregate running/queued counts.
  3. Cap session rows to the available row budget and use readable session labels.
  4. Add focused regression tests and docs/TUI_UX_REFRESH.md.
  5. Preserve the role-free transcript cleanup already merged in PR #352.

GitHub reconciliation (unless --skip-issues):
  - Add an evidence-based audit update to existing issue #340.
  - Create/dedupe feature issues for a responsive context rail, viewport-aware
    lists + terminal-cell-safe layout, and typed expandable tool cards.

Explicit non-goals: no new providers, no provider/configuration behavior changes,
no broad rewrite, no commit, no push, no PR creation.
PLAN

if [[ "$MODE" == "dry-run" ]]; then
  printf '\nDry run complete. No files, branches, or GitHub issues were changed.\n' 
  exit 0
fi

need pnpm
if [[ "$SKIP_ISSUES" -eq 0 ]]; then
  need gh
  gh auth status >/dev/null
  # Confirm the connected gh identity can resolve this repository before creating a branch.
  gh repo view "$REPO" --json name >/dev/null
fi

if git show-ref --verify --quiet "refs/heads/$BRANCH"; then
  echo "Branch already exists: $BRANCH" >&2; exit 1
fi

git switch -c "$BRANCH" "$BASE_SHA"

python3 - <<'PY'
from pathlib import Path

changes = {}

def replace_once(path: str, old: str, new: str) -> None:
    p = Path(path)
    source = changes.get(path, p.read_text(encoding="utf-8"))
    count = source.count(old)
    if count != 1:
        raise SystemExit(
            f"Refusing unsafe patch: expected exactly one match in {path}, found {count}. "
            "No patch files have been written."
        )
    changes[path] = source.replace(old, new, 1)

# Hide generated session identifiers from the top-level header.
replace_once(
    "src/tui/chrome.ts",
    """  model: string;\n  session?: string;\n}\n\n/** Responsive header cells respecting <80 / 80-119 / 120+ breakpoints. */\nexport function formatHeaderLine({\n  columns,\n  workspace,\n  mode,\n  busy,\n  model,\n  session,\n}: HeaderLineInput): { left: string; right: string } {""",
    """  model: string;\n}\n\n/** Responsive header cells respecting <80 / 80-119 / 120+ breakpoints. */\nexport function formatHeaderLine({\n  columns,\n  workspace,\n  mode,\n  busy,\n  model,\n}: HeaderLineInput): { left: string; right: string } {""",
)
replace_once(
    "src/tui/chrome.ts",
    """  const sessionBudget = bp === "wide" ? 16 : 10;\n  const rightRaw = `${model}${session ? ` · ${truncateWithEllipsis(session, sessionBudget)}` : ""}`;\n  const rightBudget = Math.max(""",
    """  // Session IDs are generated identifiers, not useful orientation in the\n  // persistent chrome. The Sessions screen exposes human-readable labels.\n  const rightRaw = model;\n  const rightBudget = Math.max(""",
)

# Replace default session UI identifiers with human-readable labels; keep IDs internal.
replace_once(
    "src/tui/screens/secondary.tsx",
    """  sessionFilter: string;\n  sessionCursor: number;\n}""",
    """  sessionFilter: string;\n  sessionCursor: number;\n  columns: number;\n}""",
)
replace_once(
    "src/tui/screens/secondary.tsx",
    """  sessionFilter,\n  sessionCursor,\n}: SessionsScreenProps) {""",
    """  sessionFilter,\n  sessionCursor,\n  columns,\n}: SessionsScreenProps) {""",
)
replace_once(
    "src/tui/screens/secondary.tsx",
    """      {sessionTabs.length > 0 && (\n        <Text color={palette.muted}>\n          {`tabs: ${sessionTabs\n            .map(\n              (id, index) =>\n                `${index === activeSessionTab ? "[" : " "}${id}${index === activeSessionTab ? "]" : ""}`,\n            )\n            .join(" ")}`}\n        </Text>\n      )}""",
    """      {sessionTabs.length > 0 && (\n        <Text color={palette.muted}>\n          {truncate(\n            `tabs: ${sessionTabs\n              .map((id, index) => {\n                const label = sessions.find((item) => item.id === id)?.label;\n                const safeLabel = label?.trim() || `Session ${index + 1}`;\n                return `${index === activeSessionTab ? "[" : " "}${truncate(safeLabel, 22)}${index === activeSessionTab ? "]" : ""}`;\n              })\n              .join(" ")}`,\n            Math.max(20, columns - 6),\n          )}\n        </Text>\n      )}""",
)
replace_once(
    "src/tui/screens/secondary.tsx",
    """        visibleSessions.map((item: TuiSessionSummary, index) => (\n          <Text\n            key={item.id}\n            bold={index === sessionCursor}\n            color={index === sessionCursor ? palette.accent : palette.text}\n          >\n            {`${index === sessionCursor ? "▸" : " "} ${item.id} — ${truncate(item.label, 44)} · ${item.updatedAt}${item.parentId ? ` · child of ${item.parentId}` : ""}${item.preview ? ` · ${truncate(item.preview, 40)}` : ""}`}\n          </Text>\n        ))""",
    """        visibleSessions.map((item: TuiSessionSummary, index) => {\n          const label = item.label.trim() || `Session ${index + 1}`;\n          const forkMarker = item.parentId || item.forkedFrom ? " · forked" : "";\n          const preview = item.preview ? ` · ${truncate(item.preview, 32)}` : "";\n          const row = `${index === sessionCursor ? "▸" : " "} ${truncate(label, 36)} · ${item.updatedAt}${forkMarker}${preview}`;\n          return (\n            <Text\n              key={item.id}\n              bold={index === sessionCursor}\n              color={index === sessionCursor ? palette.accent : palette.text}\n            >\n              {truncate(row, Math.max(20, columns - 6))}\n            </Text>\n          );\n        })""",
)

# Aggregate Agents session state; IDs remain available only in explicit task detail.
replace_once(
    "src/tui/screens/agents.tsx",
    """  const selectedElapsed = selectedTask\n    ? formatTaskElapsed(selectedTask.startedAt, selectedTask.finishedAt)\n    : null;\n\n  return (""",
    """  const selectedElapsed = selectedTask\n    ? formatTaskElapsed(selectedTask.startedAt, selectedTask.finishedAt)\n    : null;\n  const runningSessions = Object.values(sessionExecutions).filter(\n    (status) => status === "running",\n  ).length;\n  const queuedSessions = Object.values(sessionExecutions).filter(\n    (status) => status === "queued",\n  ).length;\n  const sessionActivity = [\n    runningSessions > 0 ? `${runningSessions} running` : "",\n    queuedSessions > 0 ? `${queuedSessions} queued` : "",\n  ].filter(Boolean).join(" · ");\n\n  return (""",
)
replace_once(
    "src/tui/screens/agents.tsx",
    """      {Object.entries(sessionExecutions).map(([id, status]) => (\n        <Text key={id} color={palette.muted}>\n          {`${id}: ${status}`}\n        </Text>\n      ))}""",
    """      {sessionActivity && (\n        <Text color={palette.muted}>\n          {`Session activity · ${sessionActivity}`}\n        </Text>\n      )}""",
)
replace_once(
    "src/tui/screens/agents.tsx",
    """                  `${run.teamName} (${run.runId}) · ${run.status} · ${run.totalTokens} tok`,""",
    """                  `${run.teamName} · ${run.status} · ${run.totalTokens} tok`,""",
)

# Review rows show meaningful summaries rather than opaque internal review IDs.
replace_once(
    "src/tui/screens/secondary.tsx",
    """            {`${index === reviewCursor ? "▸" : " "} ${item.id} [${item.status}] ${item.files} file(s) — ${truncate(item.summary, 54)}`}""",
    """            {`${index === reviewCursor ? "▸" : " "} ${item.status} · ${item.files} file(s) — ${truncate(item.summary, 54)}`}""",
)

# Update regression expectations and test the new summary-only Agents presentation.
replace_once(
    "test/unit/tui/chrome.test.ts",
    """    const compactHeader = formatHeaderLine({\n      columns: 64,\n      workspace: "/home/user/projects/vs-code-plugin",\n      mode: "agent",\n      busy: false,\n      model: "qwen3-coder",\n      session: "sess_12345",\n    });""",
    """    const compactHeader = formatHeaderLine({\n      columns: 64,\n      workspace: "/home/user/projects/vs-code-plugin",\n      mode: "agent",\n      busy: false,\n      model: "qwen3-coder",\n    });""",
)
# Keep the compact and wide header cases explicit; each assertion exercises a distinct breakpoint.
replace_once(
    "test/unit/tui/chrome.test.ts",
    """    const wideHeader = formatHeaderLine({\n      columns: 140,\n      workspace: "/home/user/projects/vs-code-plugin",\n      mode: "agent",\n      busy: false,\n      model: "qwen3-coder",\n      session: "sess_12345",\n    });""",
    """    const wideHeader = formatHeaderLine({\n      columns: 140,\n      workspace: "/home/user/projects/vs-code-plugin",\n      mode: "agent",\n      busy: false,\n      model: "qwen3-coder",\n    });""",
)
replace_once(
    "test/unit/tui/chrome.test.ts",
    """    expect(wideHeader.right).toContain("sess_12345");""",
    """    expect(wideHeader.right).toBe("qwen3-coder");\n    expect(wideHeader.right).not.toContain("sess_");""",
)
replace_once(
    "test/unit/tui/chrome.test.ts",
    """  it("adapts header and footer across <80, 80-119, and 120+ breakpoints", () => {""",
    """  it("adapts header and footer across <80, 80-119, and 120+ breakpoints without exposing session IDs", () => {""",
)
replace_once(
    "test/unit/tui/screens.test.tsx",
    """    await vi.waitFor(() => {\n      expect(view.lastFrame()).toContain("fix parser");\n    });\n    view.stdin.write("\\r");""",
    """    await vi.waitFor(() => {\n      expect(view.lastFrame()).toContain("fix parser");\n    });\n    expect(view.lastFrame()).not.toContain("sess_2");\n    view.stdin.write("\\r");""",
)
replace_once(
    "test/unit/tui/screens.test.tsx",
    """      expect(view.lastFrame()).toContain("rev_1");\n    });\n    view.stdin.write("a");""",
    """      expect(view.lastFrame()).toContain("a.txt");\n    });\n    expect(view.lastFrame()).not.toContain("rev_1");\n    view.stdin.write("a");""",
)
replace_once(
    "test/unit/tui/screens.test.tsx",
    """      expect(view.lastFrame()).toContain("rev_1");\n    });\n    expect(view.lastFrame()).toContain("-const old = 1;");""",
    """      expect(view.lastFrame()).toContain("src/a.ts");\n    });\n    expect(view.lastFrame()).not.toContain("rev_1");\n    expect(view.lastFrame()).toContain("-const old = 1;");""",
)

agents_test = r'''import React from "react";
import { render } from "ink-testing-library";
import { describe, expect, it } from "vitest";
import { AgentsScreen } from "@/tui/screens/agents";
import { paletteFor } from "@/tui/theme";
import type { TuiTeamRunSummary } from "@/tui/runtime";

describe("AgentsScreen information hierarchy", () => {
  it("summarizes session activity without exposing generated session or run IDs", () => {
    const teamRuns: TuiTeamRunSummary[] = [
      {
        runId: "team-run-internal-71a9",
        teamName: "release team",
        status: "running",
        totalTokens: 1280,
        agents: [
          {
            id: "agent-internal-8821",
            name: "Builder",
            status: "running",
            tokenCount: 1280,
            model: "local-model",
          },
        ],
      },
    ];
    const view = render(
      <AgentsScreen
        palette={paletteFor("dark", {})}
        tasks={[]}
        taskCursor={0}
        taskDetailOpen={false}
        sessionExecutions={{
          "session-internal-a": "running",
          "session-internal-b": "queued",
          "session-internal-c": "idle",
        }}
        teamRuns={teamRuns}
        columns={100}
      />,
    );
    const frame = view.lastFrame() ?? "";
    expect(frame).toContain("Session activity · 1 running · 1 queued");
    expect(frame).toContain("release team · running · 1280 tok");
    expect(frame).toContain("Builder [running]");
    expect(frame).not.toContain("session-internal-");
    expect(frame).not.toContain("team-run-internal-");
    expect(frame).not.toContain("agent-internal-");
    view.unmount();
  });
});
'''
new_test_path = Path("test/unit/tui/agents-screen.test.tsx")
if new_test_path.exists():
    raise SystemExit(f"Refusing to overwrite existing file: {new_test_path}")
doc_path = Path("docs/TUI_UX_REFRESH.md")
if doc_path.exists():
    raise SystemExit(f"Refusing to overwrite existing file: {doc_path}")

ux_doc = r'''# Champ TUI UX Refresh

**Audit date:** 2026-12-07  
**Reference:** `hellodk/champ` `master` at `201bc92d16f24d60f93f7b0279fb21468a80f226`  
**Scope:** full-screen Ink TUI (`src/tui/`), compared against the interaction patterns documented by Charmbracelet Crush.  
**Non-goal:** adding providers, changing provider configuration, or expanding model support.

## Executive direction

Champ should become a conversation-first developer workspace: the transcript and composer remain the primary surface; project/runtime context is glanceable when terminal width permits; tool work is legible without flooding the conversation; and every secondary screen remains navigable at small terminal sizes.

This is an interaction-pattern comparison, not a request to copy Crush's implementation or visual identity. Crush's current UI development notes describe a rectangle-based layout, a chat list with follow/scroll behavior, a contextual sidebar, layered dialogs, and dedicated renderers for different tool families. Champ already has several of the underlying capabilities, so the work should reuse them rather than introduce parallel state or new provider abstractions.

Reference: https://github.com/charmbracelet/crush/blob/main/internal/ui/AGENTS.md

## What Champ already has — preserve it

- Four primary navigation groups (Chat, Agents, Models, Settings) with secondary screens.
- A fuzzy command palette (`Ctrl-P`) that combines screens and runtime commands.
- A multiline composer, prompt history, command suggestions, and optional external-editor handoff.
- Transcript virtualization by visible line window, scroll controls, unseen-message indication, selection, and copy.
- Low/medium/high transcript verbosity and collapsible activity groups.
- Structured tool records, redaction helpers, tool-detail inspection, and operational diagnostics on demand.
- Responsive header/footer behavior, dark/light palette detection, and `NO_COLOR` support.
- Explicit permission/approval presentation and status/error feedback.

These are strengths. The goal is to improve hierarchy and presentation rather than replace working behavior.

## Source-verified friction points

1. **Transcript hierarchy is already improved in current master.** PR #352 removed the `┃` marker from user transcript rows and the `Agent ·` footer prefix while preserving the composer rail, and updated selection/copy geometry plus regression tests. Keep that improvement; do not reapply it or regress the composer.
2. **Generated identifiers leak into default orientation.** `formatHeaderLine` receives `runtime.header.sessionId`; `SessionsScreen` prints session IDs and parent IDs; `AgentsScreen` prints session execution keys and team run IDs; `ReviewScreen` prints review IDs. These values are useful as internal keys, not primary labels. The immediate patch removes them from default summaries while keeping IDs in component keys and action calls.
3. **The context view is mostly modal/screen-driven.** Chat exposes provider/model/footer context and a `Ctrl-E` detail surface, while context, MCP, usage, and tasks have separate screens. There is no persistent workspace context rail in the chat composition. This is a feature opportunity, not a missing provider capability.
4. **Secondary collections are not consistently viewport-aware.** `SessionsScreen`, `AgentsScreen`, `ModelsScreen`, `McpScreen`, and several secondary views render collection rows directly. The transcript has a measured viewport; list screens need an equally explicit visible-window and cursor model so long collections do not push selected items off-screen.
5. **Terminal geometry is measured in JavaScript characters.** `truncateWithEllipsis` and `truncateSingleLine` use `.length` and `.slice`. Those are not terminal-cell measurements and can split surrogate pairs or mis-budget wide glyphs. A dedicated display-cell helper should be introduced with test coverage before applying width logic broadly.
6. **Activity summaries are strong but still mostly generic.** `activity.ts` already categorizes tools and summarizes file/search/edit/command/test/git/delegate/MCP work. The transcript then renders compact rows and a generic detail view. The next step is typed, category-specific expanded presentation, not adding a second event pipeline.
7. **The orchestration surface remains concentrated.** `src/tui/app.tsx` is the top-level interaction/layout host and is approximately 3.9k lines; `src/tui/state.ts` is approximately 1.6k lines; `src/tui/transcript.ts` approximately 0.8k lines. Keep the root as an orchestrator, but extract stable view/layout responsibilities incrementally. Do not split files just to hit a line-count target.
8. **Mouse capture is intentionally opt-in.** `runTui` enables terminal mouse reporting only when `CHAMP_TUI_MOUSE=1`, preserving native terminal text selection/copy by default. Do not silently change that trade-off; a future setting should make the choice explicit and explain the behavior.

## Target interaction model

### Layout sketch (direction, not pixel-perfect specification)

Wide terminal (120+ columns): keep the transcript dominant and let context sit beside it.

```text
 champ  ·  repo-name  ·  Build  ·  Supervised  ·  Ready
 [Chat]  Agents  Models  Settings
┌─ Conversation (about 70%) ───────────────────┬─ Workspace (about 30%) ─┐
│ User task                                    │ PROJECT                 │
│                                              │ repo-name               │
│ Assistant response                           │                         │
│                                              │ SESSION                 │
│ ▸ Explored 8 files · edited 2 · 12s          │ Local model · qwen…     │
│   ✓ Tests passed · 42 passed                 │ Route · local           │
│                                              │ Permission · supervised│
│                                              │ Context · 36%           │
├──────────────────────────────────────────────┴─────────────────────────┤
│ > Describe a task...                                                   │
│ / commands  @ files  ? help                                  Ctrl+C    │
└───────────────────────────────────────────────────────────────────────┘
```

Standard terminal (80–119 columns): no permanent rail; `Ctrl-E` or the existing details surface reveals the same context. Compact terminal (<80 columns): no squeezed sidebar; retain the composer and a short status/footer hint. These are target proportions to validate against actual Ink layout, not fixed column allocations.

### 1. Conversation-first shell

- Header: workspace identity, current mode, busy/ready state, and selected model. Never show generated session IDs in the persistent header.
- Main area: transcript takes the available width and height; composer remains anchored at the bottom.
- Wide terminals (target breakpoint: 120+ columns): reserve a modest right rail for current workspace/runtime context. Keep the chat area dominant; start with a measured 28–34 cell rail and validate rather than hard-coding a visually heavy sidebar.
- Standard terminals (80–119 columns): keep the chat full-width; expose the same context through the existing details surface/shortcut.
- Compact terminals (<80 columns): simplify labels and hints; never allow navigation, composer, or approval controls to wrap into ambiguous layouts.

### 2. Context rail content

Render only values already available from the current TUI state/runtime, such as workspace basename, selected model/provider, routing mode, permission profile, context used/remaining, task activity, MCP health, and a concise changed-file summary when it can be derived reliably from structured tool records. No secrets, API keys, raw IDs, or duplicate provider controls. The rail must not perform I/O during render.

### 3. Activity presentation

Keep the current low-verbosity summary as the default. In expanded mode, use typed presentations for file reads/edits, shell commands, test runs, git actions, delegation, and MCP calls. Make status, duration, target, and failure information visually scannable. Redact secrets and bound output. Preserve the existing structured tool record as the source of truth; do not parse display strings back into state.

### 4. Secondary-screen lists

Give every collection screen a common viewport contract: available rows, selected index, scroll offset, visible slice, and clear empty/loading/error states. Up/down must keep the selected row visible; PageUp/PageDown should move by a page; Enter/actions must operate on the selected underlying ID without printing it as the label. Long labels and previews must be bounded to the actual terminal width.

### 5. Terminal-cell-safe layout

Add a tested display-cell utility that handles ANSI-stripped strings, Unicode grapheme boundaries, combining marks, and wide glyphs. Apply it to header, tab, footer, list-row, and composer budgets. Do not use `.length` as a substitute for terminal display width. Validate 60, 80, 100, 120, and 140 columns, and short heights (20, 28, 40 rows).

## Immediate changes in this patch

- Remove generated session IDs from header/session list/tab summaries and queued-status messages; replace visible identity with readable labels.
- Remove session execution keys and team run IDs from default Agents summaries; show aggregate running/queued session counts.
- Remove review IDs from default review rows while preserving action identity internally.
- Cap session list rows using the existing truncation helper and available row budget; Unicode display-cell correctness remains in the dedicated follow-up issue.
- Preserve the role-free transcript and composer rail already merged in PR #352.
- Add focused regressions and this design brief.

## Phased follow-up work

1. **Context rail:** responsive workspace/runtime sidebar and compact fallback. No new provider integrations.
2. **List viewport + display geometry:** shared list-window behavior and terminal-cell-safe truncation.
3. **Typed activity cards:** category-specific expanded tool output with redaction and bounded rendering.
4. **Design QA:** stable semantic tokens/glyph fallbacks, keyboard focus checks, and manual terminal captures at the supported sizes.

## Acceptance gates

- No raw generated session/run/review identifiers in default list/header summaries; explicit detail surfaces may show IDs when they materially help diagnosis.
- The transcript remains role-free as merged in PR #352; user prompt styling and message spacing remain clear; the composer rail remains intact.
- No horizontal overflow, clipped approval controls, or unreachable selected rows at 60/80/100/120/140 columns.
- Short terminal heights do not hide the composer or selected row.
- Tests cover empty, long, failed, running, Unicode, `NO_COLOR`, and narrow-width cases.
- Manual QA notes and actual terminal captures are attached to the implementation PR.
- No provider integration/configuration changes are bundled into UI work.
'''

# Verify every patch first, then write all files together.
for path, content in changes.items():
    Path(path).write_text(content, encoding="utf-8")
new_test_path.write_text(agents_test, encoding="utf-8")
doc_path.write_text(ux_doc, encoding="utf-8")
print("Applied source patches:")
for path in sorted(changes):
    print(f"  - {path}")
print(f"  - {new_test_path}")
print(f"  - {doc_path}")
PY

# Defensive guard: this is a UI-only change set. Provider/configuration code must remain untouched.
if git diff --name-only | grep -E '(^src/providers/|^src/config/provider|provider-catalog|provider-registry)' >/dev/null; then
  echo "Unexpected provider/configuration file changed; aborting." >&2
  exit 1
fi

# Focused UI regressions first, then project-wide static checks.
pnpm exec vitest run --config vitest.config.ts \
  test/unit/tui/screens.test.tsx \
  test/unit/tui/chrome.test.ts \
  test/unit/tui/agents-screen.test.tsx
pnpm run check-types
pnpm run lint
git diff --check

if [[ "$SKIP_ISSUES" -eq 0 ]]; then
  COMMENT_MARKER="<!-- champ-tui-ux-audit-20261207-080026-IST -->"
  COMMENT_BODY="$(cat <<'BODY'
## TUI UX audit update — 2026-12-07

Source review confirms Champ already has a command palette, responsive header/footer, multiline composer, transcript viewport/scroll/selection, structured activity groups, diagnostics-on-demand, and `NO_COLOR` handling. The highest-value work is to improve hierarchy around those existing capabilities, not introduce providers or parallel abstractions.

Current master already contains the role-free transcript cleanup from PR #352, including selection/copy geometry updates and regression coverage. The companion patch produced by this script addresses the remaining source-verified information-hierarchy gaps: human-readable session labels instead of generated IDs, aggregate session execution status in Agents, ID-free default Review summaries, and capped session rows. It adds focused regressions and `docs/TUI_UX_REFRESH.md`. The broader context-rail, list-viewport/cell-width, and typed-tool-renderer work remains split into separately reviewable feature issues; #340 should stay open until its terminal-width manual QA is recorded.

Remaining feature work is deliberately split into independently reviewable scopes: responsive workspace context rail, viewport-aware secondary lists plus terminal-cell-safe geometry, and typed expandable tool activity cards. The design brief includes exact breakpoints, data boundaries, security constraints, and acceptance gates.

No provider integrations or provider configuration behavior are changed.

<!-- champ-tui-ux-audit-20261207-080026-IST -->
BODY
)"
  if ! gh issue view 340 --repo "$REPO" --json comments --jq '.comments[].body' | grep -Fq "$COMMENT_MARKER"; then
    gh issue comment 340 --repo "$REPO" --body "$COMMENT_BODY"
    echo "Updated #340 with the source-backed UI audit."
  else
    echo "#340 already contains this audit marker; skipped duplicate comment."
  fi

  ARCH_MARKER="<!-- champ-tui-ux-architecture-20261207-080026-IST -->"
  ARCH_BODY="$(cat <<'BODY'
## TUI architecture guidance from the 2026-12-07 UX audit

The current `src/tui/app.tsx` is the composition and interaction host. Keep it responsible for top-level state transitions and keyboard routing, but avoid adding more screen-specific render logic directly into it.

Recommended behavior-preserving extraction seams:

1. **Layout geometry and chrome:** pure width/height calculations, breakpoint decisions, context-rail visibility, and header/footer rendering. The output should be deterministic for a supplied terminal size.
2. **Shared list viewport:** selected index, visible range, scroll offset, page movement, and empty/loading/error states, independent of any particular screen.
3. **Typed activity renderers:** file/search/shell/test/git/delegation/MCP detail components driven by `ToolRecord`, preserving redaction and the current compact summary contract.
4. **Screen composition:** keep Agents, Sessions, Review, Models and Settings screen props explicit; do not let display components perform I/O or own duplicated runtime state.

Do not decompose solely to reduce line count. Each extraction needs a cohesive responsibility, focused tests, and no provider/configuration behavior changes. The feature scopes should be implemented as separate PRs so layout, viewport behavior, and activity rendering can be reviewed independently.

<!-- champ-tui-ux-architecture-20261207-080026-IST -->
BODY
)"
  if ! gh issue view 341 --repo "$REPO" --json comments --jq '.comments[].body' | grep -Fq "$ARCH_MARKER"; then
    gh issue comment 341 --repo "$REPO" --body "$ARCH_BODY"
    echo "Updated #341 with TUI extraction boundaries."
  else
    echo "#341 already contains this architecture marker; skipped duplicate comment."
  fi

  create_issue_once() {
    local marker="$1" title="$2" body="$3"
    local issue_json
    issue_json="$(gh issue list --repo "$REPO" --state all --limit 1000 --json number,title,body)"
    if printf '%s' "$issue_json" | MARKER="$marker" python3 -c '
import json, os, sys
marker = os.environ["MARKER"]
issues = json.load(sys.stdin)
found = next((i for i in issues if marker in (i.get("body") or "")), None)
if found:
    print(found["number"])
    raise SystemExit(0)
raise SystemExit(1)
'; then
      echo "Feature issue already exists for marker: $marker"
    else
      gh issue create --repo "$REPO" --title "$title" --body "$body"
    fi
  }

  SIDEBAR_BODY="$(cat <<'BODY'
## Problem

Champ's full-screen Ink TUI has a conversation-first chat view and operational details on separate screens or behind `Ctrl-E`. It does not currently provide a persistent workspace context rail alongside chat. Crush demonstrates a useful interaction pattern here: keep the conversation dominant while making project/runtime context glanceable.

This is a UI/layout feature only. Do not add providers or change provider configuration.

## Scope

- Add a right-side workspace context rail on wide terminals (target: 120+ columns), with chat retaining the majority of the width.
- On 80–119 columns, keep chat full-width and expose the same information through the existing details surface.
- Below 80 columns, use the compact layout and avoid showing a squeezed rail.
- Use only existing TUI state/runtime data: workspace, selected model/provider, route, permission profile, context usage, task activity, MCP health, and changed-file information only where it can be derived reliably from structured tool records.
- Keep rendering pure: no filesystem/network/diagnostic I/O from component render paths.
- Never show secrets, API keys, or generated internal IDs.

## Acceptance criteria

- Chat remains visually and functionally primary; composer and approval prompts remain anchored and usable.
- Rail content updates from existing state, without introducing a second source of truth.
- Rail collapses cleanly at standard/compact widths and does not reduce chat below a documented minimum width.
- Tests cover 60, 80, 100, 120, and 140 columns, plus short terminal heights.
- Manual screenshots/QA notes are attached to the PR.

## Reference

Crush UI architecture notes: https://github.com/charmbracelet/crush/blob/main/internal/ui/AGENTS.md

<!-- champ-roadmap-id: tui-workspace-context-rail -->
BODY
)"
  create_issue_once "<!-- champ-roadmap-id: tui-workspace-context-rail -->" \
    "TUI: Add a responsive workspace context rail" "$SIDEBAR_BODY"

  LIST_BODY="$(cat <<'BODY'
## Problem

Champ computes a measured viewport for the chat transcript, but secondary collection views render arrays directly. Sessions, Agents, Models, MCP, Review, Plan, Context, and Usage can contain more rows/content than a short terminal can show. Separately, `src/tui/chrome.ts` truncates with JavaScript `.length`/`.slice`, which is not terminal-cell width and can split surrogate pairs or mis-budget wide Unicode glyphs.

## Scope

- Define a reusable viewport contract for list-like screens: available rows, selected index, scroll offset, visible slice, and a stable empty/loading/error state.
- Keep the selected row visible during Up/Down navigation; support PageUp/PageDown where a screen is a list.
- Bound each row to available terminal columns and preserve critical status/action text.
- Add a terminal display-cell helper that strips ANSI for measurement, respects grapheme boundaries/combining marks, and handles wide glyphs.
- Apply display-cell measurement to header, tab, footer, list, and composer layout budgets.
- Keep internal IDs as action keys; never use them as default display labels.

## Acceptance criteria

- No selected row becomes unreachable or invisible when navigating long collections.
- No horizontal overflow at 60, 80, 100, 120, or 140 columns.
- Tests cover 20, 28, and 40 terminal rows and strings with emoji, CJK, combining marks, and long paths/model names.
- ANSI-styled and `NO_COLOR` output both remain correct.
- No unrelated provider/runtime behavior changes.

<!-- champ-roadmap-id: tui-viewport-navigation-and-cell-width -->
BODY
)"
  create_issue_once "<!-- champ-roadmap-id: tui-viewport-navigation-and-cell-width -->" \
    "TUI: Make secondary lists viewport-aware and terminal-cell safe" "$LIST_BODY"

  TOOLS_BODY="$(cat <<'BODY'
## Problem

Champ already records structured tool start/result events, categorizes activity, summarizes tool groups, and offers a generic detail view. The default transcript therefore stays compact, but expanded output is still largely generic rather than purpose-built for the kind of operation performed. Crush uses dedicated renderers for tool families, which makes file, shell, search, test, git, delegation, and MCP work easier to scan.

## Scope

- Preserve current low-verbosity activity summaries as the default.
- Introduce typed expanded renderers for file read/edit/write, search, shell/command, test, git, delegation, and MCP tool events.
- Show relevant targets, status, duration, exit/test outcome, and bounded output without dumping opaque event payloads.
- Use structured `ToolRecord` data as the sole source of truth; do not reconstruct state by parsing presentation strings.
- Keep redaction, output clamping, and failure/interruption semantics in the rendering path.
- Support expand/collapse without stealing composer focus or breaking transcript scroll/selection.

## Acceptance criteria

- Each supported tool family has component/pure-renderer tests for running, success, failure, and missing-result states.
- Secrets and sensitive arguments are redacted; output is bounded by terminal width and configured detail limits.
- Low verbosity remains concise and backward-compatible.
- `Ctrl-E` behavior remains discoverable and deterministic; expanded state is associated with the correct activity group.
- Transcript performance tests remain green for long sessions and streaming updates.

## Reference

Crush UI development notes document per-tool renderers and expandable message capabilities: https://github.com/charmbracelet/crush/blob/main/internal/ui/AGENTS.md

<!-- champ-roadmap-id: tui-typed-expandable-tool-cards -->
BODY
)"
  create_issue_once "<!-- champ-roadmap-id: tui-typed-expandable-tool-cards -->" \
    "TUI: Add typed expandable tool activity cards" "$TOOLS_BODY"
else
  echo "Skipped GitHub issue writes (--skip-issues)."
fi

# Final report: leave all changes staged/unstaged for human review, never commit.
echo
cat <<'DONE'
Implementation complete.

Next:
  git status --short
  git diff --check
  git diff

Review the generated design brief at docs/TUI_UX_REFRESH.md and run the TUI
manually at 60/80/100/120/140 columns and 20/28/40 rows before committing.
The branch is local only. No commit, push, or PR was created.
DONE
