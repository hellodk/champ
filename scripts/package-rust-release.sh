#!/usr/bin/env bash
# Package the Rust `champ` binary as champ-<version>-<target-triple>.tar.gz (repo root).
set -euo pipefail

VER="${1:?usage: package-rust-release.sh <version> [target-triple]}"
TARGET="${2:-$(rustc -vV | sed -n 's/^host: //p')}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT/cli-rs"

HOST="$(rustc -vV | sed -n 's/^host: //p')"
export CHAMP_VERSION="$VER"
if [ "$TARGET" = "$HOST" ]; then
  cargo build --release --features tui
  BIN="target/release/champ"
else
  rustup target add "$TARGET" >/dev/null 2>&1 || rustup target add "$TARGET"
  cargo build --release --features tui --target "$TARGET"
  BIN="target/${TARGET}/release/champ"
fi

if [ ! -f "$BIN" ] && [ ! -f "${BIN}.exe" ]; then
  echo "package-rust-release: binary missing at $BIN" >&2
  exit 1
fi

BUILT_BIN="$BIN"
if [ -f "${BIN}.exe" ]; then
  BUILT_BIN="${BIN}.exe"
fi
if [ "$TARGET" = "$HOST" ]; then
  ACTUAL_VER="$("$BUILT_BIN" --version | tr -d '\r')"
  if [ "$ACTUAL_VER" != "champ ${VER}" ]; then
    echo "package-rust-release: expected binary version 'champ ${VER}', got '${ACTUAL_VER}'" >&2
    exit 1
  fi
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
if [ -f "${BIN}.exe" ]; then
  cp "${BIN}.exe" "$TMP/champ.exe"
  OUT_NAME="champ.exe"
else
  cp "$BIN" "$TMP/champ"
  chmod 0755 "$TMP/champ"
  OUT_NAME="champ"
fi

OUT="$ROOT/champ-${VER}-${TARGET}.tar.gz"
tar -czf "$OUT" -C "$TMP" "$OUT_NAME"
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$ROOT" && sha256sum "$(basename "$OUT")") > "${OUT}.sha256"
else
  (cd "$ROOT" && shasum -a 256 "$(basename "$OUT")") > "${OUT}.sha256"
fi
echo "package-rust-release: wrote $OUT" >&2