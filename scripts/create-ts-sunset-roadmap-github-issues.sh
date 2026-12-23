#!/usr/bin/env bash
# Create (or skip) GitHub epics for docs/plans/TS_SUNSET_UX_README_PLAN.md §13
#
# Usage:
#   ./scripts/create-ts-sunset-roadmap-github-issues.sh              # dry-run
#   ./scripts/create-ts-sunset-roadmap-github-issues.sh --apply
#
# Requirements: gh CLI authenticated with issue write access

set -Eeuo pipefail

REPO="${CHAMP_GITHUB_REPO:-hellodk/champ}"
APPLY=0
ISSUE_LIMIT=500

usage() {
  cat <<'EOF'
create-ts-sunset-roadmap-github-issues.sh

Idempotent sync of TS-sunset program epics (champ-roadmap-id markers).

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

PLAN_LINK="https://github.com/hellodk/champ/blob/master/docs/plans/TS_SUNSET_UX_README_PLAN.md"

BODY_525="$(cat <<BODY
## Goal

Remove \`champ-ts\`, \`CHAMP_USE_TS_CLI\`, Ink TUI, and \`cli-rs\` \`ts_delegate\` for **v3.0.0**.

## Depends on

- [#526](https://github.com/hellodk/champ/issues/526) Ratatui P0 parity
- [#527](https://github.com/hellodk/champ/issues/527) rust-zero-delegate gates + deletion

## Acceptance

Plan **§7–8** Phase B (I.5–I.8): no user-facing Node CLI; README migration section is historical only.

**Plan:** [docs/plans/TS_SUNSET_UX_README_PLAN.md](${PLAN_LINK})

<!-- champ-roadmap-id: ts-cli-sunset-v3 -->
BODY
)"

BODY_526="$(cat <<BODY
## Goal

Ratatui is the **only** documented terminal UI; new Rust-only installs complete an afternoon session without Ink.

## Scope (P0)

Chat + tool cards + approvals, sessions list/resume, models/route display, core settings — see plan **§6** table.

## Tests / QA

Share RPC fixtures with integration tests; manual QA matrix 60–140 cols × 20–40 rows (plan **§6** T.5).

**Plan:** [docs/plans/TS_SUNSET_UX_README_PLAN.md](${PLAN_LINK})

<!-- champ-roadmap-id: ratatui-p0-parity -->
BODY
)"

BODY_527="$(cat <<BODY
## Goal

Zero Node delegate on index/LSP/MCP/plugin hot paths; delete \`ts_delegate\` in v3.

## Delivered (partial)

- \`cli-rs/tests/zero_ts_delegate_gate.rs\`
- \`test/integration/rust-no-ts-delegate.integration.test.ts\`
- Rust-default \`install.sh\` with deprecation notice (PR #524)

## Remaining

Plan **§5** R.3–R.5: headless LSP loop completion, provider wizard, remove delegate module.

**Plan:** [docs/plans/TS_SUNSET_UX_README_PLAN.md](${PLAN_LINK})

<!-- champ-roadmap-id: rust-zero-delegate -->
BODY
)"

BODY_528="$(cat <<BODY
## Goal

README is the single user entrypoint: category comparison (no third-party product names), Rust-first install/quickstart, \`champ-ts\` migration timeline.

## Delivered

PR #524 — \`README.md\` sections *How Champ compares*, *Who should use Champ*, *Engineering roadmap*, *Migration from champ-ts*; \`test/unit/docs/readme-comprehensive.test.ts\`.

## Close when

Product owner signs off; keep [IMPLEMENTATION_PLAN.md](https://github.com/hellodk/champ/blob/master/docs/IMPLEMENTATION_PLAN.md) §4 in sync.

**Plan:** [docs/plans/TS_SUNSET_UX_README_PLAN.md](${PLAN_LINK})

<!-- champ-roadmap-id: readme-ga-positioning -->
BODY
)"

echo "Repository: $REPO"
echo "Mode: $([[ "$APPLY" -eq 1 ]] && echo APPLY || echo DRY-RUN)"
echo "Existing issues loaded: $(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1], encoding="utf-8"))))' "$EXISTING_FILE")"
echo

create_issue_once "<!-- champ-roadmap-id: ts-cli-sunset-v3 -->" \
  "Epic: Sunset champ-ts and Ink TUI for v3.0" "$BODY_525" "enhancement"

create_issue_once "<!-- champ-roadmap-id: ratatui-p0-parity -->" \
  "Epic: Ratatui P0 screen parity (chat, approvals, sessions)" "$BODY_526" "enhancement"

create_issue_once "<!-- champ-roadmap-id: rust-zero-delegate -->" \
  "Epic: Remove ts_delegate; rust-only integration gate" "$BODY_527" "enhancement"

create_issue_once "<!-- champ-roadmap-id: readme-ga-positioning -->" \
  "Epic: README comparison, quickstart, sunset copy" "$BODY_528" "enhancement"

echo
if (( APPLY )); then
  echo "Done. Re-run without --apply to verify (expect SKIP for each)."
else
  echo "Dry run complete. Re-run with --apply to create any missing issues."
fi