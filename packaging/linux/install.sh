#!/usr/bin/env bash
# Install wisp system-wide on XDG-compliant Linux distributions.
#
# Usage (as a user with write access to PREFIX):
#   sudo packaging/linux/install.sh            # /usr/local default
#   packaging/linux/install.sh $HOME/.local    # per-user install
#
# Copies the release binary, .desktop entry, and icon into the standard XDG
# locations so the app appears in the application launcher.

set -euo pipefail

PREFIX="${1:-/usr/local}"
BIN_PATH="target/release/wisp"

if [[ ! -x "${BIN_PATH}" ]]; then
  echo "wisp install: ${BIN_PATH} not found — run 'cargo build --release' first" >&2
  exit 1
fi

install -d "${PREFIX}/bin" "${PREFIX}/share/applications" "${PREFIX}/share/icons/hicolor/scalable/apps"
install -m 0755 "${BIN_PATH}" "${PREFIX}/bin/wisp"
install -m 0644 packaging/linux/wisp.desktop "${PREFIX}/share/applications/wisp.desktop"
install -m 0644 packaging/linux/wisp.svg "${PREFIX}/share/icons/hicolor/scalable/apps/wisp.svg"

echo "wisp install: installed to ${PREFIX}"
echo "  binary:    ${PREFIX}/bin/wisp"
echo "  launcher:  ${PREFIX}/share/applications/wisp.desktop"
echo "  icon:      ${PREFIX}/share/icons/hicolor/scalable/apps/wisp.svg"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "${PREFIX}/share/applications" || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -w "${PREFIX}/share/icons/hicolor" ]]; then
  gtk-update-icon-cache -q "${PREFIX}/share/icons/hicolor" || true
fi
