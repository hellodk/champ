#!/usr/bin/env bash
# W-VERIFY V.1 — optional live product QA helper (docs/plans/W-VERIFY_V1_CHECKLIST.md).
# Runs automated gates first; prints the manual session script for Ratatui.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT/cli-rs"

echo "== W-VERIFY V.1 live session helper =="
echo "Rust-only install expected (no champ-ts on PATH)."
echo ""

if command -v champ-ts >/dev/null 2>&1; then
  echo "warn: champ-ts found on PATH — use CHAMP_INSTALL_TS=0 install for V.1 fidelity" >&2
fi

if ! command -v champ >/dev/null 2>&1; then
  echo "error: native \`champ\` not on PATH (install via scripts/install.sh)" >&2
  exit 2
fi

echo ">> Automated matrix (same as engineer sign-off)"
cargo test --test tui_shared_fixture all_worker_fixtures_survive_wverify_terminal_matrix --features tui

echo ""
echo ">> champ doctor (critical checks)"
champ doctor || true

echo ""
echo ">> Manual session script (product QA — mark pass/fail in local-plans/)"
cat <<'EOF'
1. champ doctor — all critical checks green
2. champ --tui in temp git repo — send message, observe tool card + completion
3. Trigger supervised tool — approval modal: approve, deny, always
4. Sessions: list → switch → resume prior transcript snippet
5. Models: label readable (no raw provider id in default row)
6. Ctrl+C / abort — clean exit, cursor restored
EOF

echo ""
echo "Sign-off template: docs/plans/W-VERIFY_V1_SIGNOFF.md"