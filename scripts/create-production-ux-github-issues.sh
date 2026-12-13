#!/usr/bin/env bash
# Create (or skip) GitHub issues for docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md
#
# Usage:
#   chmod +x scripts/create-production-ux-github-issues.sh
#   ./scripts/create-production-ux-github-issues.sh              # dry-run (default)
#   ./scripts/create-production-ux-github-issues.sh --apply      # create missing issues
#   ./scripts/create-production-ux-github-issues.sh --apply --limit 1000
#
# Requirements: gh CLI authenticated with issue write access to hellodk/champ

set -Eeuo pipefail

REPO="${CHAMP_GITHUB_REPO:-hellodk/champ}"
APPLY=0
ISSUE_LIMIT=500

usage() {
  cat <<'EOF'
create-production-ux-github-issues.sh

Syncs GitHub issues for the Production UX implementation plan. Idempotent:
issues are matched by <!-- champ-roadmap-id: ... --> in the body, or by exact title.

Options:
  --apply       Create issues that are not already on GitHub
  --dry-run     Print actions only (default)
  --limit N     gh issue list page size (default 500)
  -h, --help    Show this help
EOF
}

while (($#)); do
  case "$1" in
    --apply) APPLY=1 ;;
    --dry-run) APPLY=0 ;;
    --limit) shift; ISSUE_LIMIT="${1:?--limit requires a number}" ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

command -v gh >/dev/null 2>&1 || {
  echo "ERROR: gh CLI not found. Install https://cli.github.com/" >&2
  exit 1
}

if ! gh auth status >/dev/null 2>&1; then
  echo "ERROR: gh is not authenticated. Run: gh auth login" >&2
  exit 1
fi

EXISTING_FILE="$(mktemp)"
trap 'rm -f "$EXISTING_FILE"' EXIT
gh issue list --repo "$REPO" --state all --limit "$ISSUE_LIMIT" --json number,title,body,state >"$EXISTING_FILE"

find_issue() {
  local marker="$1"
  local title="$2"
  MARKER="$marker" TITLE="$title" python3 - "$EXISTING_FILE" <<'PY'
import json, os, sys
marker = os.environ["MARKER"]
title = os.environ["TITLE"]
path = sys.argv[1]
with open(path, encoding="utf-8") as f:
    issues = json.load(f)
for i in issues:
    body = i.get("body") or ""
    if marker and marker in body:
        print(json.dumps({"number": i["number"], "title": i["title"], "state": i["state"], "match": "marker"}))
        sys.exit(0)
    if i.get("title") == title:
        print(json.dumps({"number": i["number"], "title": i["title"], "state": i["state"], "match": "title"}))
        sys.exit(0)
sys.exit(1)
PY
}

create_issue_once() {
  local marker="$1"
  local title="$2"
  local body="$3"
  local labels="${4:-}"

  local found=""
  if found="$(find_issue "$marker" "$title" 2>/dev/null)"; then
    local num state match
    num="$(printf '%s' "$found" | python3 -c 'import json,sys; print(json.load(sys.stdin)["number"])')"
    state="$(printf '%s' "$found" | python3 -c 'import json,sys; print(json.load(sys.stdin)["state"])')"
    match="$(printf '%s' "$found" | python3 -c 'import json,sys; print(json.load(sys.stdin)["match"])')"
  echo "SKIP  #$num ($state, matched by $match): $title"
    return 0
  fi

  if (( ! APPLY )); then
    echo "CREATE (dry-run): $title"
    echo "  marker: ${marker:-none}"
    return 0
  fi

  local -a label_args=()
  if [[ -n "$labels" ]]; then
    IFS=',' read -ra _labs <<<"$labels"
    for lab in "${_labs[@]}"; do
      label_args+=(--label "$lab")
    done
  fi

  local url
  url="$(gh issue create --repo "$REPO" --title "$title" --body "$body" "${label_args[@]}")"
  echo "CREATED $url"
}

# --- Issue bodies (keep in sync with docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md) ---

BODY_361="$(cat <<'BODY'
## Problem
Local champ helper scripts (champ-*.sh) created in the repo root are showing up as untracked noise.

## Acceptance criteria
- `.gitignore` ignores `champ-*.sh` scripts in the repo root.
- Existing unrelated ignore rules remain unchanged.
- A unit test verifies the ignore rule is present.

## Tests required
- [ ] Unit test confirms `.gitignore` contains champ-*.sh rule

## Implementation plan
See `docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md` → P0 / #361.

<!-- champ-roadmap-id: docs-ignore-local-helper-scripts -->
BODY
)"

BODY_360="$(cat <<'BODY'
## Problem
When the release installer fails (e.g. network/GitHub release asset issues), users need a documented fallback to install/update the champ CLI by cloning the repo.

## Acceptance criteria
- README install section includes a clone-based fallback when the installer fails.
- README includes update instructions for the clone-based install.
- Instructions use pnpm (no npm).
- A unit test verifies README contains the fallback instructions.

## Tests required
- [ ] Unit test confirms README documents clone-based install/update fallback

## Implementation plan
See `docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md` → P0 / #360.

<!-- champ-roadmap-id: docs-readme-clone-install-fallback -->
BODY
)"

BODY_357="$(cat <<'BODY'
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

## Implementation plan
See `docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md` → P1 (blocker for TUI polish).

<!-- champ-roadmap-id: tui-viewport-navigation-and-cell-width -->
BODY
)"

BODY_340="$(cat <<'BODY'
## Problem

The TUI has a cleaner primary navigation and Settings experience, but the remaining Models and Agents views and responsive transcript chrome need a final usability pass. Internal identifiers and operational detail should be available when requested, not dominate the default developer workflow.

## Scope

1. Review Models and Agents screens for raw IDs, session identifiers, task IDs, and unhelpful model metadata in the default view.
2. Present a compact primary status and routing summary, with explicit drill-down for technical details.
3. Review the `turn_footer` agent annotation and other persistent transcript chrome for signal-to-noise.
4. Validate layout and keyboard navigation at terminal widths of 60, 80, 100, and 140 columns, including long model names and empty/error states.
5. Keep diagnostics and operational status accessible on demand without returning them to the default Chat transcript.

## Acceptance criteria

- Default Models and Agents views do not expose raw internal IDs unless the user opens a detail view.
- Model routing, endpoint health, agent status, and task outcome remain understandable without reading implementation identifiers.
- Chat transcript remains focused on conversation output; operational diagnostics are on-demand.
- No horizontal overflow or clipped critical controls at the supported terminal widths.
- Keyboard navigation, selection, and focus are tested at each breakpoint.
- Snapshot/component tests cover normal, empty, loading, failure, and long-content states.
- Manual visual QA notes are attached to the implementation PR for the specified terminal widths.

## Implementation plan
Depends on #357. See `docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md` → P2.

<!-- champ-roadmap-id: tui-final-ux-polish -->
BODY
)"

BODY_358="$(cat <<'BODY'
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

Crush UI development notes: https://github.com/charmbracelet/crush/blob/main/internal/ui/AGENTS.md

## Implementation plan
See `docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md` → P3.

<!-- champ-roadmap-id: tui-typed-expandable-tool-cards -->
BODY
)"

BODY_356="$(cat <<'BODY'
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

## Implementation plan
Depends on #357 and #340. See `docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md` → P4.

<!-- champ-roadmap-id: tui-workspace-context-rail -->
BODY
)"

BODY_341="$(cat <<'BODY'
## Problem

Several high-change orchestration modules have accumulated unrelated responsibilities. Large files increase review cost, make ownership unclear, and make regressions harder to isolate. A broad rewrite would be risky; decomposition must be incremental and behavior-preserving.

## Candidate boundaries

- `src/tui/app.tsx`: keyboard routing, screen controllers, view composition.
- `src/agent/team-runner.ts`: run lifecycle, worktree/permission lifecycle, agent scheduling.
- `src/cli.ts`: command routing, setup/config handlers, runtime composition.
- `src/extension.ts`: activation, command registration, provider/configuration services, webview lifecycle.

## Scope and implementation approach

1. Establish file-size/responsibility baselines and identify seams with stable inputs/outputs.
2. Extract one cohesive responsibility at a time into a module with an explicit interface.
3. Keep orchestration modules as thin composition layers; do not create generic abstractions without multiple real callers.
4. Move tests with the extracted behavior and retain integration tests at the public boundary.
5. Avoid simultaneous large-file rewrites and avoid unrelated behavior changes in extraction PRs.

## Acceptance criteria

- Each extraction PR has a narrow stated responsibility and a measurable reduction in coupling or direct dependencies.
- Public behavior, CLI flags, extension commands, event contracts, and persisted configuration remain backward-compatible unless separately approved.
- Unit tests cover the extracted module and existing integration/E2E tests remain green.
- No circular imports are introduced; dependency direction is documented where non-obvious.
- No file is split solely to meet a line-count target; each new module has one cohesive responsibility.
- The roadmap records completed extractions and the remaining boundaries.

## Non-goals

- A wholesale rewrite of the CLI, TUI, agent runtime, or extension.
- Renaming public APIs or changing behavior as part of structural extraction.

## Implementation plan
See `docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md` → P5.

<!-- champ-roadmap-id: incremental-core-module-decomposition -->
BODY
)"

BODY_336="$(cat <<'BODY'
## Context

Champ has shared onboarding logic and a central settings registry, while parts of the VS Code webview still use a legacy DOM-rendering path. The CLI/TUI and extension should expose the same configuration semantics, safety explanations, and local-first setup path without maintaining separate sources of truth.

## Scope

1. Wire `SETTINGS_REGISTRY` from `src/config/settings-registry.ts` through the extension host/webview bridge.
2. Replace the legacy `renderOnboardingPanel()` flow in `webview-ui/static/main.js` with typed Preact components under `webview-ui/src/`.
3. Reuse the shared onboarding model and verification states for the four stages: inference source, provider connection, model selection, and security/execution.
4. Bring settings controls into parity: categories, search, inline editing, advanced settings, validation, secret handling, and help/consequence descriptions.
5. Keep secret material in the extension's secure storage path; never send API keys to the webview as ordinary state or persist them in webview storage.
6. Preserve existing configuration and migration behavior for users upgrading from prior versions.

## Acceptance criteria

- A clean-install VS Code user can complete the same local-first onboarding workflow available in the CLI/TUI.
- Onboarding uses the shared definitions and validation rules; no duplicated provider/configuration policy is introduced in the webview.
- Settings displayed in VS Code are generated from `SETTINGS_REGISTRY` or a typed bridge derived from it.
- Secret values are never returned to the webview after save and never appear in logs, diagnostics, or exported settings.
- Existing `~/.champ` configuration and stored credentials remain usable after upgrade.
- Component tests cover every onboarding stage, validation errors, unavailable endpoints, partial provider verification, settings search, advanced controls, and secret redaction.
- `pnpm run build:webview`, `pnpm run test:unit`, `pnpm run test:integration`, and the VS Code packaging step pass.
- CLI, TUI, and VS Code documentation describe the same configuration behavior.

## Out of scope

- Adding provider integrations. This is a parity and architecture task over the currently supported local runtimes and curated cloud providers only.

## Implementation plan
See `docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md` → P6.

<!-- champ-roadmap-id: vscode-onboarding-settings-parity -->
BODY
)"

BODY_337="$(cat <<'BODY'
## Problem

`webview-ui/static/main.js` still owns legacy DOM rendering and event handling for parts of the chat experience. This makes UI behavior harder to test, increases coupling between message routing and rendering, and creates a second implementation style alongside `webview-ui/src/`.

## Scope

Migrate the remaining UI responsibilities in small, reviewable slices, including:
- Chat composer and input interactions
- Tool-call cards and tool result rendering
- Message editing and related controls
- Any remaining DOM-built onboarding/settings panels not covered by the dedicated parity issue

Keep the VS Code host bridge responsible for message transport and lifecycle; keep rendering and component state in typed UI modules.

## Acceptance criteria

- Each migrated area is implemented in `webview-ui/src/` with typed props/state and component-level tests.
- `webview-ui/static/main.js` no longer contains the migrated DOM construction/rendering logic.
- Host-to-webview message contracts are typed and validated at the boundary.
- Keyboard accessibility, focus behavior, streaming updates, cancellation, and error states remain unchanged or improve.
- `pnpm run build:webview` produces deterministic output and `test/unit/webview/build-sync.test.ts` remains green.
- No one-shot rewrite: each PR migrates one bounded UI area and preserves behavior with tests.

## Non-goals

- Redesigning the entire visual system.
- Changing provider APIs or expanding provider support.

## Implementation plan
Depends on #336. See `docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md` → P7.

<!-- champ-roadmap-id: webview-legacy-dom-migration -->
BODY
)"

BODY_EPIC="$(cat <<'BODY'
## Goal

Track completion of **terminal TUI polish**, **VS Code webview parity**, and **docs/hygiene** needed for production-grade UX across CLI and extension.

**Authoritative implementation order:** [`docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md`](https://github.com/hellodk/champ/blob/master/docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md)

## Child issues

- [ ] #361 — Ignore local `champ-*.sh` helper scripts
- [ ] #360 — README clone-based install/update fallback
- [ ] #357 — TUI viewport navigation + terminal-cell width (**blocker**)
- [ ] #340 — TUI information hierarchy (Models/Agents/narrow terminals)
- [ ] #358 — TUI typed expandable tool activity cards
- [ ] #356 — TUI responsive workspace context rail
- [ ] #341 — Incremental orchestration-module decomposition
- [ ] #336 — VS Code onboarding & settings parity
- [ ] #337 — Legacy webview DOM → Preact migration

## Exit criteria

- All child issues closed with CI green and manual QA checklist (plan §5) attached to the final PR.
- `docs/IMPLEMENTATION_PLAN.md` updated to reference completed milestone.

## Already done (do not reopen)

- #332 — Local-first onboarding
- #339 — Context overflow recovery

<!-- champ-roadmap-id: production-ux-milestone -->
BODY
)"

echo "Repository: $REPO"
echo "Mode: $([[ "$APPLY" -eq 1 ]] && echo APPLY || echo DRY-RUN)"
echo "Existing issues loaded: $(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1], encoding="utf-8"))))' "$EXISTING_FILE")"
echo

# Order: epic first (optional), then P0→P7
create_issue_once "<!-- champ-roadmap-id: production-ux-milestone -->" \
  "Milestone: Production UX & parity (TUI + VS Code)" "$BODY_EPIC" "enhancement"

create_issue_once "<!-- champ-roadmap-id: docs-ignore-local-helper-scripts -->" \
  "Ignore local champ-*.sh helper scripts" "$BODY_361"

create_issue_once "<!-- champ-roadmap-id: docs-readme-clone-install-fallback -->" \
  "README: add clone-based install/update fallback for champ CLI" "$BODY_360"

create_issue_once "<!-- champ-roadmap-id: tui-viewport-navigation-and-cell-width -->" \
  "TUI: Make secondary lists viewport-aware and terminal-cell safe" "$BODY_357"

create_issue_once "<!-- champ-roadmap-id: tui-final-ux-polish -->" \
  "Finalize TUI information hierarchy for Models, Agents, and narrow terminals" "$BODY_340" "enhancement"

create_issue_once "<!-- champ-roadmap-id: tui-typed-expandable-tool-cards -->" \
  "TUI: Add typed expandable tool activity cards" "$BODY_358"

create_issue_once "<!-- champ-roadmap-id: tui-workspace-context-rail -->" \
  "TUI: Add a responsive workspace context rail" "$BODY_356"

create_issue_once "<!-- champ-roadmap-id: incremental-core-module-decomposition -->" \
  "Reduce orchestration-module concentration through incremental extraction" "$BODY_341"

create_issue_once "<!-- champ-roadmap-id: vscode-onboarding-settings-parity -->" \
  "Bring VS Code onboarding and settings in line with the shared Champ configuration model" "$BODY_336" "enhancement"

create_issue_once "<!-- champ-roadmap-id: webview-legacy-dom-migration -->" \
  "Incrementally migrate remaining legacy webview DOM code into typed Preact modules" "$BODY_337"

echo
if (( APPLY )); then
  echo "Done. Re-run without --apply to verify all issues are present (expect SKIP for each)."
else
  echo "Dry run complete. Re-run with --apply to create any missing issues."
fi