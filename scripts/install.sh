#!/usr/bin/env bash
# Install the latest signed champ CLI tarball into ~/.local (no pnpm required).
set -euo pipefail

PREFIX="${CHAMP_PREFIX:-$HOME/.local}"
REPO="${CHAMP_INSTALL_REPO:-hellodk/champ}"
VERSION="${CHAMP_VERSION:-}"

if ! command -v node >/dev/null 2>&1; then
  echo "champ install: node >= 20 is required" >&2
  exit 1
fi

if ! command -v gh >/dev/null 2>&1; then
  echo "champ install: gh CLI is required to download releases" >&2
  exit 1
fi

if [[ -z "$VERSION" ]]; then
  VERSION="$(gh release view --repo "$REPO" --json tagName -q .tagName)"
fi

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

PKG="champ-cli-${VERSION#v}.tgz"
gh release download "$VERSION" --repo "$REPO" --pattern "$PKG" --pattern "$PKG.sha256" --pattern "$PKG.sha256.sig" --dir "$TMP"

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
const digest = checksum.toString("utf8").trim().split(/\s+/)[0];
const actual = crypto.createHash("sha256").update(fs.readFileSync(artifactPath)).digest("hex");
if (actual !== digest) {
  console.error("champ install: artifact digest mismatch");
  process.exit(1);
}
NODE

mkdir -p "$PREFIX/bin" "$PREFIX/pnpm-global"
PATH="$PREFIX/bin:$PATH" corepack pnpm add -g \
  --global-dir "$PREFIX/pnpm-global" \
  --global-bin-dir "$PREFIX/bin" \
  "$TMP/$PKG"

echo "Installed champ to $PREFIX/bin"
"$PREFIX/bin/champ" --version