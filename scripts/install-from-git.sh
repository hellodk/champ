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

need_cmd node
need_cmd git

node_major="$(node -p 'process.versions.node.split(".")[0]')"
if [ "$node_major" -lt 20 ]; then
  echo "champ install-from-git: node >= 20 is required (found $(node -v))" >&2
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

echo "champ install-from-git: installing dependencies" >&2
"${PNPM_CMD[@]}" install --frozen-lockfile --ignore-scripts

echo "champ install-from-git: building CLI" >&2
node esbuild.mjs --production

VER="$(node -p "require('./package.json').version")"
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