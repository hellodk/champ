#!/usr/bin/env bash
# Create (or skip) GitHub issues for W-WV / W-VERIFY follow-ups (status Dec 2026).
#
# Usage:
#   ./scripts/create-w-wv-pending-github-issues.sh              # dry-run
#   ./scripts/create-w-wv-pending-github-issues.sh --apply
#
# Pure-curl equivalent (no gh): scripts/create-w-wv-pending-github-issues.curl
#
# Requirements: gh CLI authenticated with issue write access

set -Eeuo pipefail

REPO="${CHAMP_GITHUB_REPO:-hellodk/champ}"
APPLY=0
ISSUE_LIMIT=500

usage() {
  cat <<'EOF'
create-w-wv-pending-github-issues.sh

Idempotent sync of W-WV / W-VERIFY tracking issues (champ-roadmap-id markers).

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
PR_592="https://github.com/hellodk/champ/pull/592"

BODY_SHELL="$(cat <<BODY
## Goal

Finish **W-WV W.1** by moving layout/header/action-bar and composer input wiring out of \`webview-ui/static/main.js\` into typed \`webview-ui/src/\` modules on \`window.ChampPanels\`.

## Context

PR [#592](${PR_592}) landed V.3 line budget (&lt;1500) for the extension message router and stream paths; \`main.js\` still owns shell bootstrap (~header, tabs, action bar, composer send/history/attachments, skill \`/\` autocomplete).

## Acceptance

- \`main.js\` delegates shell/composer bootstrap; \`test/unit/webview/build-sync.test.ts\` assertions updated
- No behavior change in manual smoke: send, queue, slash skills, paste/drop images
- Plan table W.1 marked done

**Plan:** [TS_SUNSET_UX_README_PLAN.md](${PLAN_LINK}) §8 W-WV

<!-- champ-roadmap-id: w-wv-mainjs-shell-bootstrap -->
BODY
)"

BODY_W3="$(cat <<BODY
## Goal

**W-WV W.3** — ensure API keys and credential material never cross extension→webview \`postMessage\` payloads.

## Scope

- Extend unit tests beyond \`SettingsPanel\` redaction: \`collectCurrentSettingValues\`, \`createSettingsRegistry\`, provider/onboarding bridges
- Static regression: grep or AST guard on \`ExtensionToWebviewMessage\` builders in \`src/ui/messages.ts\`

## Acceptance

- New test file under \`test/unit/webview/\` or \`test/unit/ui/\` fails if a sensitive value is serialized to the webview

**Plan:** [TS_SUNSET_UX_README_PLAN.md](${PLAN_LINK}) §8 W-WV W.3

<!-- champ-roadmap-id: w-wv-postmessage-secrets -->
BODY
)"

BODY_V2="$(cat <<BODY
## Goal

**W-VERIFY V.2** — CI enforces V.3 \`main.js\` line budget (1500 lines), not the interim 2800-line waiver.

## Scope

- Tighten \`MAIN_JS_LINE_BUDGET\` in \`test/unit/webview/build-sync.test.ts\`
- Optional: document \`# champ-mainjs-budget\` waiver process in plan §8 V.2

## Depends on

PR [#592](${PR_592}) (or successor) keeping \`main.js\` under budget

**Plan:** [TS_SUNSET_UX_README_PLAN.md](${PLAN_LINK}) §8 W-VERIFY V.2

<!-- champ-roadmap-id: w-verify-mainjs-budget-1500 -->
BODY
)"

BODY_V1="$(cat <<BODY
## Goal

**W-VERIFY V.1** — manual QA sign-off before closing terminal parity epic [#526](https://github.com/hellodk/champ/issues/526).

## Checklist

Use [W-VERIFY_V1_CHECKLIST.md](https://github.com/hellodk/champ/blob/master/docs/plans/W-VERIFY_V1_CHECKLIST.md) and [PRODUCTION_UX_IMPLEMENTATION_PLAN.md](https://github.com/hellodk/champ/blob/master/docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md) §5.

## Owner

Human product verification; attach artifact (notes/screenshots) when closing.

**Plan:** [TS_SUNSET_UX_README_PLAN.md](${PLAN_LINK}) §8 W-VERIFY V.1

<!-- champ-roadmap-id: w-verify-manual-qa -->
BODY
)"

BODY_337="$(cat <<BODY
## Goal

Complete [#337](https://github.com/hellodk/champ/issues/337) — delete legacy \`main.js\` chat shell after Preact owns layout, composer, and message routing.

## Depends on

- W-WV W.1 shell bootstrap extraction
- Stable \`components.js\` load order and \`build-sync\` parity tests

## Acceptance

- \`webview-ui/static/main.js\` removed or reduced to a thin VS Code API bootstrap
- E2E webview tests green

**Plan:** [PRODUCTION_UX_IMPLEMENTATION_PLAN.md](https://github.com/hellodk/champ/blob/master/docs/PRODUCTION_UX_IMPLEMENTATION_PLAN.md) #337

<!-- champ-roadmap-id: w-wv-mainjs-retirement -->
BODY
)"

BODY_MERGE="$(cat <<BODY
## Goal

Land **W-WV W.1 / W.2** metrics on \`master\`: merge PR [#592](${PR_592}) after review.

## Done when

- PR merged; \`main.js\` &lt;1500 lines; \`chat-view-provider.ts\` &lt;1800 with \`webview-message-router.ts\`
- [IMPLEMENTATION_PLAN.md](https://github.com/hellodk/champ/blob/master/docs/IMPLEMENTATION_PLAN.md) §4 W-WV row updated

<!-- champ-roadmap-id: w-wv-merge-pr-592 -->
BODY
)"

echo "Repository: $REPO"
echo "Mode: $([[ "$APPLY" -eq 1 ]] && echo APPLY || echo DRY-RUN)"
echo "Existing issues loaded: $(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1], encoding="utf-8"))))' "$EXISTING_FILE")"
echo

create_issue_once "<!-- champ-roadmap-id: w-wv-merge-pr-592 -->" \
  "Task: Review and merge W-WV webview shrink PR #592" "$BODY_MERGE" "enhancement"

create_issue_once "<!-- champ-roadmap-id: w-wv-mainjs-shell-bootstrap -->" \
  "W-WV W.1: Extract main.js layout/composer shell bootstrap" "$BODY_SHELL" "enhancement"

create_issue_once "<!-- champ-roadmap-id: w-wv-postmessage-secrets -->" \
  "W-WV W.3: postMessage secrets regression tests" "$BODY_W3" "enhancement"

create_issue_once "<!-- champ-roadmap-id: w-verify-mainjs-budget-1500 -->" \
  "W-VERIFY V.2: Enforce main.js 1500-line CI budget" "$BODY_V2" "enhancement"

create_issue_once "<!-- champ-roadmap-id: w-verify-manual-qa -->" \
  "W-VERIFY V.1: Manual QA sign-off (production UX)" "$BODY_V1" "enhancement"

create_issue_once "<!-- champ-roadmap-id: w-wv-mainjs-retirement -->" \
  "Epic: Retire legacy main.js after Preact owns chat shell (#337)" "$BODY_337" "enhancement"

echo
if (( APPLY )); then
  echo "Done. Re-run without --apply to verify (expect SKIP for each)."
else
  echo "Dry run complete. Re-run with --apply to create any missing issues."
fi