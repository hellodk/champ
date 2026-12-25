#!/usr/bin/env bash
# G.5 — post-release install smoke (ops runbook).
# Usage: CHAMP_BIN=champ ./scripts/release-install-smoke.sh
# Expects a Rust-only `champ` on PATH (or CHAMP_BIN); does not require Node.
set -euo pipefail

BIN="${CHAMP_BIN:-champ}"
if ! command -v "$BIN" >/dev/null 2>&1; then
  echo "release-install-smoke: $BIN not found" >&2
  exit 1
fi

echo "== version =="
"$BIN" --version

echo "== doctor =="
"$BIN" doctor

tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT
cd "$tmpdir"
git init -q
git config user.email "smoke@test.local"
git config user.name "smoke"
echo "# smoke" > README.md
git add README.md && git commit -q -m "init"

echo "== index --status (native) =="
"$BIN" index --status

echo "release-install-smoke: ok"