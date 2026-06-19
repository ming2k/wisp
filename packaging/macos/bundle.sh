#!/usr/bin/env bash
# Bundle a release-built `wisp` binary into a self-contained macOS .app.
#
# Usage: packaging/macos/bundle.sh [output-dir]
#
# Prerequisites:
#   - `cargo build --release` has produced target/release/wisp
#   - Vulkan Loader SDK is bundled (or expected at runtime via MoltenVK)
#   - Run on macOS (uses `plutil` and standard `cp`/`mkdir`).
#
# This script does not sign or notarize the bundle — see the release checklist
# (CHANGELOG / release notes) for those steps.

set -euo pipefail

OUTPUT_DIR="${1:-dist}"
APP_NAME="wisp"
APP_DIR="${OUTPUT_DIR}/${APP_NAME}.app"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "wisp bundle: this script targets macOS" >&2
  exit 1
fi

BIN_PATH="target/release/${APP_NAME}"
if [[ ! -x "${BIN_PATH}" ]]; then
  echo "wisp bundle: ${BIN_PATH} not found — run 'cargo build --release' first" >&2
  exit 1
fi

echo "wisp bundle: building ${APP_DIR}"

mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"
cp "${BIN_PATH}" "${APP_DIR}/Contents/MacOS/${APP_NAME}"
cp packaging/macos/Info.plist "${APP_DIR}/Contents/Info.plist"
cp packaging/linux/com.hihusky.wisp.svg "${APP_DIR}/Contents/Resources/${APP_NAME}.svg"

# Validate the plist (catches typos before the OS rejects it).
plutil -lint "${APP_DIR}/Contents/Info.plist" >/dev/null

echo "wisp bundle: ${APP_DIR} ready"
