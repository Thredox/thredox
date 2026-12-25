#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
PLUGINS_ROOT="${REPO_ROOT}/plugins-examples"
MANIFEST_PATH="${PLUGINS_ROOT}/Cargo.toml"
DIST_DIR="${PLUGINS_ROOT}/dist"
RELEASE_DIR="${PLUGINS_ROOT}/target/wasm32-unknown-unknown/release"

if ! rustup target list --installed | grep -q "^wasm32-unknown-unknown$"; then
  echo "Installing wasm32-unknown-unknown target..."
  rustup target add wasm32-unknown-unknown
fi

echo "Building Thredox WASM plugins (release, wasm32-unknown-unknown)..."
cargo build --manifest-path "${MANIFEST_PATH}" --target wasm32-unknown-unknown --release

mkdir -p "${DIST_DIR}"

declare -A PLUGINS=(
  ["thredox_hub.wasm"]="thredox-hub.wasm"
  ["thredox_maintenance.wasm"]="thredox-maintenance.wasm"
  ["thredox_announcer.wasm"]="thredox-announcer.wasm"
  ["thredox_limbo_example.wasm"]="thredox-limbo-example.wasm"
)

echo ""
echo "Built WASM plugins in ${DIST_DIR}:"
for src_name in "${!PLUGINS[@]}"; do
  dst_name="${PLUGINS[$src_name]}"
  cp "${RELEASE_DIR}/${src_name}" "${DIST_DIR}/${dst_name}"
  size_bytes=$(wc -c < "${DIST_DIR}/${dst_name}" | tr -d ' ')
  size_kb=$(awk "BEGIN { printf \"%.2f\", ${size_bytes}/1024 }")
  printf "  - %-28s %8s KB (%s bytes)\n" "${dst_name}" "${size_kb}" "${size_bytes}"
done
