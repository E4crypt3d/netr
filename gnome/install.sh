#!/usr/bin/env bash
# Install/refresh the Netr GNOME extension for the current user.
set -euo pipefail

UUID="netr@e4crypt3d.github.io"
SRC="$(cd "$(dirname "$0")" && pwd)/netr@e4crypt3d.github.io"
DEST="${HOME}/.local/share/gnome-shell/extensions/${UUID}"

rm -rf "${DEST}"
mkdir -p "${DEST}/schemas" "${DEST}/lib"
cp "${SRC}/extension.js" "${SRC}/update.js" "${SRC}/metadata.json" "${SRC}/stylesheet.css" "${SRC}/icon.png" "${DEST}/"
cp "${SRC}/lib/"*.js "${DEST}/lib/"
cp "${SRC}/schemas/"*.xml "${DEST}/schemas/"
glib-compile-schemas "${DEST}/schemas"

gnome-extensions enable "${UUID}" || true

cat <<'EOF'

Installed. If this is the first install, log out and back in (Wayland cannot
reload the shell), then run:

  gnome-extensions enable netr@e4crypt3d.github.io

Already installed before? Log out and back in to pick up the changes, or on
X11 press Alt+F2, type "r" and hit Enter.
EOF
