#!/usr/bin/env bash
# Install champ CLI from signed GitHub release assets.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/hellodk/champ/master/scripts/install.sh | bash
# Download the installer from the latest GitHub Release asset instead:
#   curl -fsSL https://github.com/hellodk/champ/releases/latest/download/install.sh | bash
# Install from a local tarball built via scripts/install-from-git.sh:
#   CHAMP_INSTALL_TARBALL=./champ-<version>.tgz ./scripts/install.sh
# Rust-only install (no Node tarball):
#   CHAMP_INSTALL_RUST_BIN=/path/to/champ CHAMP_VERSION=2.13.0 ./scripts/install.sh
set -euo pipefail

PREFIX="${CHAMP_PREFIX:-$HOME/.local}"
REPO="${CHAMP_INSTALL_REPO:-hellodk/champ}"
VERSION="${CHAMP_VERSION:-}"
LOCAL_TARBALL="${CHAMP_INSTALL_TARBALL:-}"
API_BASE="${CHAMP_GITHUB_API:-https://api.github.com}"
RELEASE_BASE="${CHAMP_GITHUB_RELEASES:-https://github.com}"
RUST_BIN="${CHAMP_INSTALL_RUST_BIN:-}"

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "champ install: required command not found: $1" >&2
    exit 1
  fi
}

parse_champ_version() {
  local raw="$1"
  if [[ "$raw" =~ v?([0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?) ]]; then
    printf '%s' "${BASH_REMATCH[1]}"
  fi
}

install_rust_cli() {
  local src="$1"
  if [ ! -f "$src" ]; then
    echo "champ install: rust CLI not found at $src" >&2
    return 1
  fi
  install -m 0755 "$src" "$CHAMP_BIN"
}

champ_detect_target() {
  local os arch
  os="$(uname -s 2>/dev/null || true)"
  arch="$(uname -m 2>/dev/null || true)"
  case "$os-$arch" in
    Linux-x86_64) printf '%s' "x86_64-unknown-linux-gnu" ;;
    Linux-aarch64 | Linux-arm64) printf '%s' "aarch64-unknown-linux-gnu" ;;
    Darwin-x86_64) printf '%s' "x86_64-apple-darwin" ;;
    Darwin-arm64) printf '%s' "aarch64-apple-darwin" ;;
    *) return 1 ;;
  esac
}

install_rust_from_github_release() {
  local triple asset tmpdir unpack ver_raw
  triple="$(champ_detect_target)" || {
    echo "champ install: unsupported platform for Rust release binary ($(uname -s)-$(uname -m))" >&2
    return 1
  }
  need_cmd curl
  if [ -z "$VERSION" ]; then
    if command -v gh >/dev/null 2>&1; then
      VERSION="$(gh release view --repo "$REPO" --json tagName -q .tagName 2>/dev/null || true)"
    fi
  fi
  if [ -z "$VERSION" ]; then
    local latest_json
    latest_json="$(mktemp)"
    trap 'rm -f "$latest_json"' RETURN
    curl -fsSL --proto '=https' --tlsv1.2 "$API_BASE/repos/$REPO/releases/latest" -o "$latest_json"
    VERSION="$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$latest_json" | head -n1)"
    rm -f "$latest_json"
    trap - RETURN
  fi
  if [ -z "$VERSION" ]; then
    echo "champ install: could not resolve release version" >&2
    return 1
  fi
  resolve_version
  asset="champ-${VER}-${triple}.tar.gz"
  BASE_URL="$RELEASE_BASE/$REPO/releases/download/$TAG"
  tmpdir="$(mktemp -d)"
  trap 'rm -rf "$tmpdir"' RETURN
  echo "champ install: downloading Rust CLI $TAG ($triple) from $REPO" >&2
  if ! curl -fsSL --proto '=https' --tlsv1.2 "$BASE_URL/$asset" -o "$tmpdir/$asset"; then
    return 1
  fi
  if curl -fsSL --proto '=https' --tlsv1.2 "$BASE_URL/${asset}.sha256" -o "$tmpdir/${asset}.sha256" 2>/dev/null; then
    if command -v sha256sum >/dev/null 2>&1; then
      (cd "$tmpdir" && sha256sum -c "${asset}.sha256") || return 1
    else
      (cd "$tmpdir" && shasum -a 256 -c "${asset}.sha256") || return 1
    fi
  fi
  tar -xzf "$tmpdir/$asset" -C "$tmpdir"
  if [ ! -f "$tmpdir/champ" ]; then
    echo "champ install: archive missing champ binary" >&2
    return 1
  fi
  install_rust_cli "$tmpdir/champ"
  ver_raw="$("$CHAMP_BIN" --version 2>/dev/null || true)"
  if [ -n "$VER" ]; then
    local reported
    reported="$(parse_champ_version "$ver_raw")"
    if [ -n "$reported" ] && [ "$reported" != "$VER" ]; then
      echo "champ install: rust CLI version mismatch (expected $VER, got ${ver_raw:-<empty>})" >&2
      return 1
    fi
  fi
  rm -rf "$tmpdir"
  trap - RETURN
  return 0
}

resolve_version() {
  case "$VERSION" in
    v*) TAG="$VERSION" ;;
    *) TAG="v$VERSION" ;;
  esac
  VER="${TAG#v}"
}

# Rust-only install (e.g. CHAMP_RUST_ONLY=1 from install-from-git.sh): no Node/tarball.
if [ -n "$RUST_BIN" ] && [ -z "$LOCAL_TARBALL" ]; then
  BIN_DIR="${CHAMP_PREFIX:-$HOME/.local}/bin"
  CHAMP_BIN="$BIN_DIR/champ"
  mkdir -p "$BIN_DIR"
  if ! install_rust_cli "$RUST_BIN"; then
    exit 1
  fi
  REPORTED_RAW="$("$CHAMP_BIN" --version 2>/dev/null || true)"
  if [ -n "$VERSION" ]; then
    resolve_version
    REPORTED_VER="$(parse_champ_version "$REPORTED_RAW")"
    if [ -n "$REPORTED_VER" ] && [ "$REPORTED_VER" != "$VER" ]; then
      echo "champ install: installed version mismatch (expected $VER, got ${REPORTED_RAW:-<empty>})" >&2
      exit 1
    fi
  fi
  export PATH="$BIN_DIR:$PATH"
  hash -r 2>/dev/null || true
  echo "champ install: installed Rust CLI to $CHAMP_BIN" >&2
  printf '%s\n' "$REPORTED_RAW"
  exit 0
fi

CHAMP_INSTALL_TS="${CHAMP_INSTALL_TS:-0}"

# GitHub release: Rust `champ` by default (no Node). Optional TS via CHAMP_INSTALL_TS=1.
if [ -z "$LOCAL_TARBALL" ] && [ -z "$RUST_BIN" ]; then
  BIN_DIR="${CHAMP_PREFIX:-$HOME/.local}/bin"
  CHAMP_BIN="$BIN_DIR/champ"
  mkdir -p "$BIN_DIR"
  if install_rust_from_github_release; then
    export PATH="$BIN_DIR:$PATH"
    hash -r 2>/dev/null || true
    REPORTED_RAW="$("$CHAMP_BIN" --version 2>/dev/null || true)"
    if [ "$CHAMP_INSTALL_TS" != "1" ]; then
      echo "champ install: installed native Rust CLI to $CHAMP_BIN (no Node required)" >&2
      echo "champ install: Ink/LSP stack: re-run with CHAMP_INSTALL_TS=1 for champ-ts" >&2
      printf '%s\n' "$REPORTED_RAW"
      exit 0
    fi
    RUST_BIN="$CHAMP_BIN"
    echo "champ install: Rust CLI at $CHAMP_BIN; installing champ-ts from signed tarball…" >&2
  else
    echo "champ install: Rust release asset unavailable — using signed npm tarball (champ-ts)" >&2
  fi
fi

need_cmd node
if [ -z "$LOCAL_TARBALL" ]; then
  need_cmd curl
fi

node_major="$(node -p 'process.versions.node.split(".")[0]')"
if [ "$node_major" -lt 20 ]; then
  echo "champ install: node >= 20 is required (found $(node -v))" >&2
  exit 1
fi

http_get() {
  local url="$1" out="$2"
  curl -fsSL --proto '=https' --tlsv1.2 "$url" -o "$out"
}

if [ -n "$LOCAL_TARBALL" ]; then
  if [ ! -f "$LOCAL_TARBALL" ]; then
    echo "champ install: local tarball not found: $LOCAL_TARBALL" >&2
    exit 1
  fi
  LOCAL_TARBALL="$(cd "$(dirname "$LOCAL_TARBALL")" && pwd)/$(basename "$LOCAL_TARBALL")"
  if [ -z "$VERSION" ]; then
    VERSION="$(node -e '
const fs = require("node:fs");
const path = require("node:path");
const { execSync } = require("node:child_process");
const file = process.argv[1];
const base = path.basename(file);
const m = /champ(?:-cli)?-(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\.tgz$/.exec(base);
if (m) {
  process.stdout.write(m[1]);
  process.exit(0);
}
const json = execSync(`tar -xOf ${JSON.stringify(file)} package/package.json`, {
  encoding: "utf8",
});
process.stdout.write(JSON.parse(json).version);
' "$LOCAL_TARBALL")"
  fi
  resolve_version
  ARTIFACT_PATH="$LOCAL_TARBALL"
  echo "champ install: installing local build $VER (no release signature check)" >&2
else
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

  resolve_version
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

  ARTIFACT_PATH="$TMP/$PKG"
fi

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
  "$ARTIFACT_PATH"; then
  rollback_install
  exit 1
fi

TS_BIN="$BIN_DIR/champ-ts"
NPM_BIN="$BIN_DIR/champ"
if [ -e "$TS_BIN" ]; then
  :
elif [ -e "$NPM_BIN" ]; then
  mv -f "$NPM_BIN" "$TS_BIN"
  echo "champ install: npm global CLI installed as $TS_BIN (TypeScript; Rust `champ` is primary)" >&2
else
  echo "champ install: expected champ-ts binary missing after install" >&2
  rollback_install
  exit 1
fi

REPORTED_RAW="$("$TS_BIN" --version 2>/dev/null || true)"
REPORTED_VER="$(node -e 'const m=/\bv?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\b/.exec((process.argv[1]||"").trim()); process.stdout.write(m?m[1]:"")' "$REPORTED_RAW")"
if [ "$REPORTED_VER" != "$VER" ]; then
  echo "champ install: champ-ts version mismatch (expected $VER, got ${REPORTED_RAW:-<empty>})" >&2
  rollback_install
  exit 1
fi

CHAMP_BIN="$BIN_DIR/champ"
if [ -n "$RUST_BIN" ] && [ -f "$RUST_BIN" ]; then
  if ! install_rust_cli "$RUST_BIN"; then
    rollback_install
    exit 1
  fi
  REPORTED_RAW="$("$CHAMP_BIN" --version 2>/dev/null || true)"
  REPORTED_VER="$(parse_champ_version "$REPORTED_RAW")"
  if [ -n "$REPORTED_VER" ] && [ "$REPORTED_VER" != "$VER" ]; then
    echo "champ install: rust CLI version mismatch (expected $VER, got ${REPORTED_RAW:-<empty>})" >&2
    rollback_install
    exit 1
  fi
  echo "champ install: native Rust command at $CHAMP_BIN; Ink/LSP at $TS_BIN" >&2
else
  echo "champ install: champ-ts installed (deprecated npm global). Prefer curl install.sh for Rust \`champ\`." >&2
  CHAMP_BIN="$TS_BIN"
  REPORTED_RAW="$("$TS_BIN" --version 2>/dev/null || true)"
fi

rm -rf "$BACKUP_DIR"

node <<'NODE' "$PREFIX" "$CHAMP_BIN"
const fs = require("node:fs");
const path = require("node:path");

const [prefix, installedBin] = process.argv.slice(2);
const targetDir = path.dirname(path.resolve(installedBin));
const targetReal = (() => {
  try {
    return fs.realpathSync(installedBin);
  } catch {
    return path.resolve(installedBin);
  }
})();

const sameDir = (a, b) => {
  if (a === b) return true;
  try {
    return fs.realpathSync(a) === fs.realpathSync(b);
  } catch {
    return false;
  }
};

const pkgName = (dir) => {
  try {
    return JSON.parse(fs.readFileSync(path.join(dir, "package.json"), "utf8")).name;
  } catch {
    return null;
  }
};

const isSafeModule = (dir) =>
  fs.existsSync(dir) && !fs.existsSync(path.join(dir, ".git")) && pkgName(dir) === "champ";

const isChampBin = (binPath, hasMod) => {
  if (!fs.existsSync(binPath) || sameDir(path.dirname(binPath), targetDir)) return false;
  let resolved = path.resolve(binPath);
  try {
    resolved = fs.realpathSync(binPath);
  } catch {
    // use lexical path
  }
  if (resolved === targetReal) return false;
  if (hasMod) return true;
  try {
    const st = fs.lstatSync(binPath);
    if (st.isSymbolicLink()) {
      const link = fs.readlinkSync(binPath);
      return /(?:node_modules\/champ|pnpm-global|dist\/cli\.js|\/bin\/champ)/i.test(link) ||
        /node_modules\/champ/i.test(resolved);
    }
    if (st.isFile() && st.size > 0 && st.size <= 8192) {
      const text = fs.readFileSync(binPath, "utf8");
      return /(?:node_modules\/+champ|pnpm-global|dist\/+cli\.js|\bexec\s+[^\r\n]*\/champ\b)/i.test(text);
    }
  } catch {
    return false;
  }
  return false;
};

const auto = [];
const manual = [];
const seen = new Set();
const addUnique = (arr, p) => {
  const r = path.resolve(p);
  if (seen.has(r)) return;
  seen.add(r);
  arr.push(r);
};

for (const mod of [
  path.join(prefix, "lib", "node_modules", "champ"),
  path.join(prefix, "node_modules", "champ"),
]) {
  if (isSafeModule(mod)) addUnique(auto, mod);
}

const seenDirs = new Set();
for (const entry of (process.env.PATH || "").split(path.delimiter)) {
  const dir = entry.trim();
  if (!dir) continue;
  const resolvedDir = path.resolve(dir);
  if (seenDirs.has(resolvedDir) || sameDir(resolvedDir, targetDir)) continue;
  seenDirs.add(resolvedDir);

  const binPath = path.join(resolvedDir, "champ");
  const entryPrefix =
    path.basename(resolvedDir) === "bin" ? path.dirname(resolvedDir) : resolvedDir;
  const mods = [];
  if (!sameDir(entryPrefix, prefix)) {
    for (const candidate of [
      path.join(entryPrefix, "lib", "node_modules", "champ"),
      path.join(entryPrefix, "node_modules", "champ"),
      path.join(entryPrefix, "pnpm-global", "5", "node_modules", "champ"),
    ]) {
      if (isSafeModule(candidate)) mods.push(candidate);
    }
  }
  if (fs.existsSync(binPath)) {
    if (isChampBin(binPath, mods.length > 0)) addUnique(auto, binPath);
    else addUnique(manual, binPath);
  }
  for (const mod of mods) addUnique(auto, mod);
}

const removed = [];
for (const item of auto) {
  try {
    fs.rmSync(item, { recursive: true, force: true });
    removed.push(item);
  } catch {
    manual.push(item);
  }
}

if (removed.length > 0) {
  console.error("champ install: removed previous installation item(s):");
  for (const item of removed) console.error(`  - ${item}`);
}

let shadow = null;
for (const entry of (process.env.PATH || "").split(path.delimiter)) {
  const dir = entry.trim();
  if (!dir) continue;
  const resolvedDir = path.resolve(dir);
  if (sameDir(resolvedDir, targetDir)) break;
  const candidate = path.join(resolvedDir, "champ");
  if (fs.existsSync(candidate)) {
    shadow = candidate;
    break;
  }
}

const quote = (s) => (/^[A-Za-z0-9_./:=+-]+$/.test(s) ? s : `'${s.replace(/'/g, "'\\''")}'`);
const uniqManual = [...new Set(shadow && !manual.includes(path.resolve(shadow)) ? [path.resolve(shadow), ...manual] : manual)];
if (shadow) {
  console.error(`champ install: warning: ${shadow} appears earlier on PATH than ${installedBin}.`);
}
if (uniqManual.length > 0) {
  console.error("champ install: remove the previous installation item(s) manually:");
  console.error(`  rm -rf ${uniqManual.map(quote).join(" ")}`);
}
if (shadow) {
  console.error(`champ install: or put ${targetDir} ahead of it on PATH:`);
  console.error(`  export PATH="${targetDir}:$PATH"`);
}
NODE

export PATH="$BIN_DIR:$PATH"
hash -r 2>/dev/null || true
echo "champ install: installed to $CHAMP_BIN" >&2
printf '%s\n' "$REPORTED_RAW"
