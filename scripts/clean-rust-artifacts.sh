#!/usr/bin/env bash
# Clean up intermediate Rust build artifacts under cli-rs/target/ while
# preserving final release binaries (e.g., cli-rs/target/release/champ).
#
# Usage:
#   scripts/clean-rust-artifacts.sh            # remove incremental/deps/build/tmp artifacts
#   scripts/clean-rust-artifacts.sh --all      # full remove of cli-rs/target/
#   scripts/clean-rust-artifacts.sh --dry-run  # preview paths that would be removed
#
# Set CHAMP_SKIP_RUST_CLEAN=1 to skip cleanup (e.g., during tight local TDD).

set -euo pipefail

if [[ "${CHAMP_SKIP_RUST_CLEAN:-0}" == "1" ]]; then
  echo "[clean-rust] CHAMP_SKIP_RUST_CLEAN=1 — skipping Rust artifact cleanup."
  exit 0
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_DIR="${ROOT_DIR}/cli-rs/target"

if [[ ! -d "${TARGET_DIR}" ]]; then
  exit 0
fi

DRY_RUN=0
CLEAN_ALL=0
for arg in "$@"; do
  case "${arg}" in
    --dry-run) DRY_RUN=1 ;;
    --all) CLEAN_ALL=1 ;;
    *)
      echo "[clean-rust] unknown option: ${arg}" >&2
      exit 2
      ;;
  esac
done

remove_path() {
  local p="$1"
  if [[ -e "${p}" || -L "${p}" ]]; then
    if [[ "${DRY_RUN}" -eq 1 ]]; then
      echo "[clean-rust] would remove ${p#"${ROOT_DIR}/"}"
    else
      rm -rf "${p}"
    fi
  fi
}

if [[ "${CLEAN_ALL}" -eq 1 ]]; then
  remove_path "${TARGET_DIR}"
  [[ "${DRY_RUN}" -eq 0 ]] && echo "[clean-rust] Removed cli-rs/target/."
  exit 0
fi

BEFORE="$(du -sh "${TARGET_DIR}" 2>/dev/null | cut -f1 || echo "?")"

# Remove entire debug target directory (and intermediate release dirs); keep final release binary if present.
for rel in \
  debug \
  release/incremental \
  release/deps \
  release/build \
  release/.fingerprint \
  tmp
do
  remove_path "${TARGET_DIR}/${rel}"
done

# Remove rust-analyzer flycheck directories if present.
shopt -s nullglob
for dir in "${TARGET_DIR}"/flycheck*; do
  remove_path "${dir}"
done
shopt -u nullglob

if [[ "${DRY_RUN}" -eq 0 ]]; then
  AFTER="$(du -sh "${TARGET_DIR}" 2>/dev/null | cut -f1 || echo "0")"
  echo "[clean-rust] Cleaned intermediate Rust artifacts (${BEFORE} -> ${AFTER})."
fi
