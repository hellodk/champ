#!/usr/bin/env bash
# Stage native `champ` binaries under bin/ for VSIX packaging (E.1 / MR-2).
#
# Usage:
#   scripts/stage-vsix-champ-binaries.sh [version]
#     Extract champ-<version>-<target>.tar.gz files from repo root into bin/champ-<target>.
#   CHAMP_STAGE_VSIX_FROM_CARGO=1 scripts/stage-vsix-champ-binaries.sh
#     Copy a locally built release binary (CI / dev smoke) for the host triple.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="${1:-$(jq -r .version "$ROOT/package.json")}"
mkdir -p "$ROOT/bin"

host_triple() {
  rustc -vV 2>/dev/null | sed -n 's/^host: //p' || true
}

stage_from_cargo() {
  local target
  target="$(host_triple)"
  if [ -z "$target" ]; then
    echo "stage-vsix-champ-binaries: rustc required for CHAMP_STAGE_VSIX_FROM_CARGO" >&2
    exit 1
  fi
  local bin="$ROOT/cli-rs/target/release/champ"
  if [ ! -f "$bin" ]; then
    echo "stage-vsix-champ-binaries: build cli-rs first (cargo build --release --features tui)" >&2
    exit 1
  fi
  local dest="$ROOT/bin/champ-${target}"
  cp "$bin" "$dest"
  chmod 0755 "$dest"
  echo "stage-vsix-champ-binaries: staged $dest from cargo release build" >&2
}

stage_from_tarballs() {
  shopt -s nullglob
  local tarballs=( "$ROOT/champ-${VERSION}-"*.tar.gz )
  shopt -u nullglob
  if [ "${#tarballs[@]}" -eq 0 ]; then
    echo "stage-vsix-champ-binaries: no champ-${VERSION}-*.tar.gz in $ROOT" >&2
    return 1
  fi
  for tarball in "${tarballs[@]}"; do
    local base target tmp dest
    base="$(basename "$tarball" .tar.gz)"
    target="${base#champ-${VERSION}-}"
    tmp="$(mktemp -d)"
    tar -xzf "$tarball" -C "$tmp"
    if [ -f "$tmp/champ.exe" ]; then
      dest="$ROOT/bin/champ-${target}.exe"
      cp "$tmp/champ.exe" "$dest"
      chmod 0755 "$dest"
    else
      dest="$ROOT/bin/champ-${target}"
      cp "$tmp/champ" "$dest"
      chmod 0755 "$dest"
    fi
    rm -rf "$tmp"
    echo "stage-vsix-champ-binaries: staged $dest" >&2
  done
}

rm -f "$ROOT"/bin/champ-* "$ROOT"/bin/champ.exe 2>/dev/null || true

if [ "${CHAMP_STAGE_VSIX_FROM_CARGO:-}" = "1" ]; then
  stage_from_cargo
elif ! stage_from_tarballs; then
  if [ "${CHAMP_STAGE_VSIX_OPTIONAL:-}" = "1" ]; then
    echo "stage-vsix-champ-binaries: skip (optional, no tarballs)" >&2
    exit 0
  fi
  echo "stage-vsix-champ-binaries: no inputs; set CHAMP_STAGE_VSIX_FROM_CARGO=1 or download rust artifacts" >&2
  exit 1
fi