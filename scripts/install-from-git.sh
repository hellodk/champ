#!/usr/bin/env bash
# Install champ CLI by cloning (or using) the git repository and building locally.
# For networks that block piping curl installers or downloading release assets,
# but still allow git clone (HTTPS or SSH).
#
# Usage (recommended):
#   git clone https://github.com/hellodk/champ.git
#   cd champ
#   ./scripts/install-from-git.sh
#
# Environment:
#   CHAMP_PREFIX      Install root (default ~/.local)
#   CHAMP_GIT_URL     Git remote (default https://github.com/hellodk/champ.git)
#   CHAMP_INSTALL_REPO  Used with CHAMP_GIT_URL default when unset (hellodk/champ)
#   CHAMP_REF         Branch or tag to clone or checkout
#   CHAMP_KEEP_CLONE  When set, keep a temporary clone directory instead of deleting it
#   CHAMP_RUST_ONLY   When set to 1, install only the Rust CLI (cargo + git; no Node/pnpm)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "champ install-from-git: required command not found: $1" >&2
    exit 1
  fi
}

is_champ_checkout() {
  node -e '
const fs = require("node:fs");
const path = require("node:path");
const root = process.argv[1];
try {
  const pkg = JSON.parse(fs.readFileSync(path.join(root, "package.json"), "utf8"));
  process.exit(pkg.name === "champ" && fs.existsSync(path.join(root, "esbuild.mjs")) ? 0 : 1);
} catch {
  process.exit(1);
}
' "$1"
}

need_cmd git

read_package_version() {
  sed -n 's/^[[:space:]]*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$1/package.json" | head -n1
}

CLONE_DIR=""
cleanup_clone() {
  if [ -n "$CLONE_DIR" ] && [ -z "${CHAMP_KEEP_CLONE:-}" ]; then
    rm -rf "$CLONE_DIR"
  fi
}

REF="${CHAMP_REF:-}"

if is_champ_checkout "$REPO_ROOT"; then
  SRC="$REPO_ROOT"
  echo "champ install-from-git: using checkout at $SRC" >&2
else
  REPO_SLUG="${CHAMP_INSTALL_REPO:-hellodk/champ}"
  GIT_URL="${CHAMP_GIT_URL:-https://github.com/${REPO_SLUG}.git}"
  CLONE_DIR="$(mktemp -d)"
  trap cleanup_clone EXIT
  CLONE_ARGS=(--depth 1)
  if [ -n "$REF" ]; then
    CLONE_ARGS+=(-b "$REF")
  fi
  echo "champ install-from-git: cloning $GIT_URL${REF:+ (ref $REF)}" >&2
  git clone "${CLONE_ARGS[@]}" "$GIT_URL" "$CLONE_DIR/champ"
  SRC="$CLONE_DIR/champ"
fi

if [ -n "$REF" ] && [ -d "$SRC/.git" ]; then
  if ! git -C "$SRC" rev-parse --verify "$REF^{commit}" >/dev/null 2>&1; then
    echo "champ install-from-git: fetching $REF" >&2
    git -C "$SRC" fetch --depth 1 origin "$REF"
  fi
  echo "champ install-from-git: checking out $REF" >&2
  git -C "$SRC" checkout "$REF"
fi

cd "$SRC"

VER="$(read_package_version "$SRC")"
if [ -z "$VER" ]; then
  echo "champ install-from-git: could not read version from package.json" >&2
  exit 1
fi
CHAMP_INSTALL_RUST_BIN=""
if [ -f "$SRC/cli-rs/Cargo.toml" ]; then
  need_cmd cargo
  echo "champ install-from-git: building Rust CLI (cli-rs)" >&2
  (cd "$SRC/cli-rs" && cargo build --release)
  CHAMP_INSTALL_RUST_BIN="$SRC/cli-rs/target/release/champ"
  export CHAMP_INSTALL_RUST_BIN
fi

if [ "${CHAMP_RUST_ONLY:-}" = "1" ]; then
  if [ -z "$CHAMP_INSTALL_RUST_BIN" ]; then
    echo "champ install-from-git: CHAMP_RUST_ONLY requires cli-rs/Cargo.toml in the checkout" >&2
    exit 1
  fi
  export CHAMP_VERSION="$VER"
  echo "champ install-from-git: installed Rust-only CLI (no Node) — see docs/INSTALL.md" >&2
  exec bash "$SRC/scripts/install.sh"
fi

need_cmd node
node_major="$(node -p 'process.versions.node.split(".")[0]')"
if [ "$node_major" -lt 20 ]; then
  echo "champ install-from-git: node >= 20 is required for champ-ts (found $(node -v))" >&2
  exit 1
fi

if command -v pnpm >/dev/null 2>&1; then
  PNPM_CMD=(pnpm)
elif command -v corepack >/dev/null 2>&1; then
  PNPM_CMD=(corepack pnpm)
else
  echo "champ install-from-git: pnpm or corepack is required" >&2
  exit 1
fi

echo "champ install-from-git: installing dependencies" >&2
"${PNPM_CMD[@]}" install --frozen-lockfile --ignore-scripts

echo "champ install-from-git: building CLI" >&2
node esbuild.mjs --production

TARBALL="$SRC/champ-$VER.tgz"
rm -f "$TARBALL"
"${PNPM_CMD[@]}" pack --pack-destination "$SRC" >/dev/null
if [ ! -f "$TARBALL" ]; then
  echo "champ install-from-git: expected $TARBALL after pnpm pack" >&2
  exit 1
fi

export CHAMP_INSTALL_TARBALL="$TARBALL"
export CHAMP_VERSION="$VER"
exec bash "$SRC/scripts/install.sh"