#!/usr/bin/env bash
# Install champ CLI from signed GitHub release assets.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/hellodk/champ/master/scripts/install.sh | bash
# Download the installer from the latest GitHub Release asset instead:
#   curl -fsSL https://github.com/hellodk/champ/releases/latest/download/install.sh | bash
set -euo pipefail

PREFIX="${CHAMP_PREFIX:-$HOME/.local}"
REPO="${CHAMP_INSTALL_REPO:-hellodk/champ}"
VERSION="${CHAMP_VERSION:-}"
API_BASE="${CHAMP_GITHUB_API:-https://api.github.com}"
RELEASE_BASE="${CHAMP_GITHUB_RELEASES:-https://github.com}"

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "champ install: required command not found: $1" >&2
    exit 1
  fi
}

need_cmd node
need_cmd curl

node_major="$(node -p 'process.versions.node.split(".")[0]')"
if [ "$node_major" -lt 20 ]; then
  echo "champ install: node >= 20 is required (found $(node -v))" >&2
  exit 1
fi

http_get() {
  local url="$1" out="$2"
  curl -fsSL --proto '=https' --tlsv1.2 "$url" -o "$out"
}

if [ -z "$VERSION" ]; then
  if command -v gh >/dev/null 2>&1; then
    VERSION="$(gh release view --repo "$REPO" --json tagName -q .tagName 2>/dev/null || true)"
  fi
fi

if [ -z "$VERSION" ]; then
  latest_json="$(mktemp)"
  trap 'rm -f "$latest_json"' EXIT
  http_get "$API_BASE/repos/$REPO/releases/latest" "$latest_json"
  VERSION="$(node -e 'const fs=require("fs"); const j=JSON.parse(fs.readFileSync(process.argv[1],"utf8")); if(!j.tag_name){process.exit(2)} process.stdout.write(j.tag_name)' "$latest_json")"
  rm -f "$latest_json"
  trap - EXIT
fi

case "$VERSION" in
  v*) TAG="$VERSION" ;;
  *) TAG="v$VERSION" ;;
esac
VER="${TAG#v}"
PKG="champ-cli-$VER.tgz"
BASE_URL="$RELEASE_BASE/$REPO/releases/download/$TAG"

TMP="$(mktemp -d)"
cleanup() { rm -rf "$TMP"; }
trap cleanup EXIT

echo "champ install: downloading $TAG from $REPO" >&2
http_get "$BASE_URL/$PKG" "$TMP/$PKG"
http_get "$BASE_URL/$PKG.sha256" "$TMP/$PKG.sha256"
http_get "$BASE_URL/$PKG.sha256.sig" "$TMP/$PKG.sha256.sig"

node <<'NODE' "$TMP/$PKG" "$TMP/$PKG.sha256" "$TMP/$PKG.sha256.sig"
const fs = require("node:fs");
const crypto = require("node:crypto");
const [,, artifactPath, checksumPath, sigPath] = process.argv;
const pub = `-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAwSTe0qhcUM2dFxsFJBcO
xgPnRp5/xBMzbp43D6E37xBj2Kf5/FUCqhBb/9a6EuzPa0UJ+6gfrRB85b2OwbOw
dQ4I4DAeHMz2uQNNAr1tdtqbFuyJ7wTOqM4F0CDK23bcFEJRroWWDPh849GygEKS
kFBawnSqXT7j2aRr1H7rAcr52MAYik2IiN67IpMfCklE92+/VzpoNkog14ByQNzg
3KQvzfWxPPCSkni+xe63IiLObeQCGc53tBFnyfM0qvTJJdcZhdbZetLRIxGh7oAC
Sjq5q6TWRIr13eGRSLhEeyE6tFMNGvog87GnOteYmD5PvEHUIdfN0xK/Egtnfvai
cQIDAQAB
-----END PUBLIC KEY-----`;
const checksum = fs.readFileSync(checksumPath);
const signature = fs.readFileSync(sigPath);
if (!crypto.verify("sha256", checksum, pub, signature)) {
  console.error("champ install: checksum signature is invalid");
  process.exit(1);
}
const first = checksum.toString("utf8").trim().split(/\s+/)[0] || "";
if (!/^[0-9a-f]{64}$/.test(first)) {
  console.error("champ install: malformed checksum file");
  process.exit(1);
}
const actual = crypto.createHash("sha256").update(fs.readFileSync(artifactPath)).digest("hex");
if (actual !== first) {
  console.error(`champ install: artifact digest mismatch (expected ${first}, got ${actual})`);
  process.exit(1);
}
NODE

GLOBAL_DIR="$PREFIX/pnpm-global"
BIN_DIR="$PREFIX/bin"
BACKUP_DIR="$GLOBAL_DIR.rollback"
FAILED_DIR="$GLOBAL_DIR.failed"
HAD_INSTALL=0

mkdir -p "$BIN_DIR"

if command -v pnpm >/dev/null 2>&1; then
  PNPM_CMD=(pnpm)
elif command -v corepack >/dev/null 2>&1; then
  PNPM_CMD=(corepack pnpm)
else
  echo "champ install: pnpm or corepack is required to install the signed tarball" >&2
  exit 1
fi

rollback_install() {
  if [ "$HAD_INSTALL" -eq 1 ]; then
    rm -rf "$FAILED_DIR"
    if [ -e "$GLOBAL_DIR" ]; then
      mv "$GLOBAL_DIR" "$FAILED_DIR"
    fi
    if [ -e "$BACKUP_DIR" ]; then
      mv "$BACKUP_DIR" "$GLOBAL_DIR"
    fi
    rm -rf "$FAILED_DIR"
    echo "champ install: rolled back to previous installation" >&2
  fi
}

rm -rf "$BACKUP_DIR"
if [ -e "$GLOBAL_DIR" ]; then
  HAD_INSTALL=1
  mv "$GLOBAL_DIR" "$BACKUP_DIR"
fi

if ! PATH="$BIN_DIR:$PATH" "${PNPM_CMD[@]}" add -g \
  --global-dir "$GLOBAL_DIR" \
  --global-bin-dir "$BIN_DIR" \
  "$TMP/$PKG"; then
  rollback_install
  exit 1
fi

CHAMP_BIN="$BIN_DIR/champ"
if [ ! -e "$CHAMP_BIN" ]; then
  echo "champ install: expected binary missing at $CHAMP_BIN" >&2
  rollback_install
  exit 1
fi

REPORTED_RAW="$("$CHAMP_BIN" --version 2>/dev/null || true)"
REPORTED_VER="$(node -e 'const m=/\bv?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\b/.exec((process.argv[1]||"").trim()); process.stdout.write(m?m[1]:"")' "$REPORTED_RAW")"
if [ "$REPORTED_VER" != "$VER" ]; then
  echo "champ install: installed version mismatch (expected $VER, got ${REPORTED_RAW:-<empty>})" >&2
  rollback_install
  exit 1
fi

rm -rf "$BACKUP_DIR"

export PATH="$BIN_DIR:$PATH"
hash -r 2>/dev/null || true
echo "champ install: installed to $CHAMP_BIN" >&2
printf '%s\n' "$REPORTED_RAW"
